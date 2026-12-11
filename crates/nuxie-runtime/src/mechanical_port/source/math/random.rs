use std::cell::RefCell;
use std::collections::VecDeque;
#[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
use std::sync::{LazyLock, Mutex, MutexGuard};

pub struct RandomProvider;

#[derive(Default)]
struct TestingRandomState {
    calls: i32,
    results: VecDeque<f32>,
}

// Emscripten's generator state; native draws use the platform generator.
#[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
#[derive(Default)]
struct RandomState {
    wasm_seed: u64,
}

#[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
static RANDOM_STATE: LazyLock<Mutex<RandomState>> =
    LazyLock::new(|| Mutex::new(RandomState::default()));

thread_local! {
    // The pinned TESTING FIFO is a test adaptation; keeping it per thread
    // means a test's queued draws are consumed only by the runtime work that
    // test runs, never by a test running concurrently on another thread.
    static TESTING: RefCell<Option<TestingRandomState>> = const { RefCell::new(None) };
}

/// Set the process-wide deterministic flag owned by pinned `File`.
///
/// The Rust host exposes this through its runtime-services adapter, while
/// owners without a services reference (notably scroll physics) read the same
/// process-wide value as upstream `File::deterministicMode`.
#[cfg(feature = "legacy-runtime")]
pub fn set_runtime_deterministic_mode(enabled: bool) {
    crate::mechanical_port::source::file::File::set_deterministic_mode(enabled);
}

#[cfg(not(feature = "legacy-runtime"))]
pub fn set_runtime_deterministic_mode(_enabled: bool) {}

#[cfg(feature = "legacy-runtime")]
pub(crate) fn runtime_deterministic_mode() -> bool {
    crate::mechanical_port::source::file::File::deterministic_mode()
}

#[cfg(not(feature = "legacy-runtime"))]
pub(crate) fn runtime_deterministic_mode() -> bool {
    false
}

impl RandomProvider {
    /// Enter the pinned `TESTING` FIFO mode and append a deterministic draw.
    pub fn add_random_value(value: f32) {
        TESTING.with_borrow_mut(|testing| {
            testing
                .get_or_insert_with(TestingRandomState::default)
                .results
                .push_back(value);
        });
    }

    /// Match pinned `clearRandoms`: remain in test mode with an empty FIFO.
    pub fn clear_randoms() {
        TESTING.set(Some(TestingRandomState::default()));
    }

    /// Leave the downstream runtime test adaptation and resume platform draws.
    pub fn clear_testing_mode() {
        TESTING.set(None);
    }

    /// Seed the same process-global generator used by `generate_random_float`.
    pub fn seed(seed: u32) {
        #[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
        {
            // Emscripten's musl `srand` stores the wrapping 32-bit `seed - 1`.
            random_state().wasm_seed = u64::from(seed.wrapping_sub(1));
        }

        #[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
        native_seed(seed);
    }

    pub fn layer_seed(deterministic: bool) -> u32 {
        if deterministic {
            1
        } else {
            nondeterministic_seed()
        }
    }

    pub fn generate_random_float() -> f32 {
        let testing = TESTING.with_borrow_mut(|testing| {
            testing.as_mut().map(|testing| {
                testing.calls += 1;
                testing.results.pop_front().unwrap_or(0.0)
            })
        });
        if let Some(value) = testing {
            return value;
        }
        #[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
        {
            let mut state = random_state();
            state.wasm_seed = 6_364_136_223_846_793_005_u64
                .wrapping_mul(state.wasm_seed)
                .wrapping_add(1);
            (state.wasm_seed >> 33) as u32 as f32 / 2_147_483_647.0
        }

        #[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
        native_draw()
    }

    pub fn total_calls() -> i32 {
        TESTING.with_borrow(|testing| testing.as_ref().map_or(0, |testing| testing.calls))
    }
}

#[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
fn random_state() -> MutexGuard<'static, RandomState> {
    RANDOM_STATE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[cfg(all(
    not(all(target_arch = "wasm32", target_os = "unknown")),
    target_os = "android"
))]
unsafe extern "C" {
    fn srand(seed: libc::c_uint);
    fn rand() -> libc::c_int;
}

#[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
fn native_seed(seed: u32) {
    #[cfg(not(target_os = "android"))]
    // SAFETY: this calls the same process-global C runtime function as pinned C++.
    unsafe {
        libc::srand(seed)
    };
    #[cfg(target_os = "android")]
    // SAFETY: bionic exports `srand` with this standard C signature.
    unsafe {
        srand(seed)
    };
}

#[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
fn native_draw() -> f32 {
    #[cfg(not(target_os = "android"))]
    // SAFETY: `rand` takes no arguments and returns a C `int`.
    unsafe {
        libc::rand() as f32 / platform_rand_max()
    }
    #[cfg(target_os = "android")]
    // SAFETY: bionic exports `rand` with this standard C signature.
    unsafe {
        rand() as f32 / platform_rand_max()
    }
}

#[cfg(all(
    not(all(target_arch = "wasm32", target_os = "unknown")),
    not(any(target_os = "android", target_os = "wasi"))
))]
fn platform_rand_max() -> f32 {
    libc::RAND_MAX as f32
}

#[cfg(all(
    not(all(target_arch = "wasm32", target_os = "unknown")),
    any(target_os = "android", target_os = "wasi")
))]
fn platform_rand_max() -> f32 {
    2_147_483_647.0
}

#[cfg(all(
    target_arch = "wasm32",
    target_os = "unknown",
    feature = "js-host-seed"
))]
fn nondeterministic_seed() -> u32 {
    use wasm_bindgen::{JsCast, JsValue};

    let global = js_sys::global();
    let performance = js_sys::Reflect::get(&global, &JsValue::from_str("performance"))
        .unwrap_or_else(|error| wasm_bindgen::throw_val(error));
    let now = js_sys::Reflect::get(&performance, &JsValue::from_str("now"))
        .unwrap_or_else(|error| wasm_bindgen::throw_val(error))
        .dyn_into::<js_sys::Function>()
        .unwrap_or_else(|error| wasm_bindgen::throw_val(error));
    let milliseconds = now
        .call0(&performance)
        .unwrap_or_else(|error| wasm_bindgen::throw_val(error))
        .as_f64()
        .unwrap_or_else(|| wasm_bindgen::throw_str("performance.now() did not return a number"));
    (milliseconds * 1_000.0 * 1_000.0).round() as u64 as u32
}

#[cfg(all(
    target_arch = "wasm32",
    target_os = "unknown",
    not(feature = "js-host-seed")
))]
fn nondeterministic_seed() -> u32 {
    1
}

#[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
fn nondeterministic_seed() -> u32 {
    high_resolution_nanoseconds().map_or(1, |value| value as u32)
}

#[cfg(any(unix, target_os = "wasi"))]
fn high_resolution_nanoseconds() -> Option<i128> {
    let mut value = std::mem::MaybeUninit::<libc::timespec>::uninit();
    #[cfg(target_vendor = "apple")]
    let clock_id = libc::CLOCK_MONOTONIC_RAW;
    #[cfg(all(not(target_vendor = "apple"), target_os = "linux"))]
    let clock_id = libc::CLOCK_REALTIME;
    #[cfg(all(not(target_vendor = "apple"), not(target_os = "linux")))]
    let clock_id = libc::CLOCK_MONOTONIC;

    // SAFETY: `value` points to writable `timespec` storage.
    let status = unsafe { libc::clock_gettime(clock_id, value.as_mut_ptr()) };
    if status != 0 {
        return None;
    }
    // SAFETY: successful `clock_gettime` initialized both fields.
    let value = unsafe { value.assume_init() };
    Some(i128::from(value.tv_sec) * 1_000_000_000 + i128::from(value.tv_nsec))
}

#[cfg(windows)]
fn high_resolution_nanoseconds() -> Option<i128> {
    use windows_sys::Win32::System::Performance::{
        QueryPerformanceCounter, QueryPerformanceFrequency,
    };

    let mut frequency = 0;
    // SAFETY: `frequency` is writable storage for the Windows API.
    let status = unsafe { QueryPerformanceFrequency(&mut frequency) };
    if status == 0 || frequency <= 0 {
        return None;
    }
    let mut counter = 0;
    // SAFETY: `counter` is writable storage for the Windows API.
    let status = unsafe { QueryPerformanceCounter(&mut counter) };
    if status == 0 {
        return None;
    }
    let seconds = counter / frequency;
    let fractions = counter % frequency;
    Some(
        i128::from(seconds) * 1_000_000_000
            + i128::from(fractions) * 1_000_000_000 / i128::from(frequency),
    )
}

#[cfg(not(any(unix, windows, target_os = "wasi")))]
fn high_resolution_nanoseconds() -> Option<i128> {
    None
}
