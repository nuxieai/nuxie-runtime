//! Nuxie-owned spring easing, in two forms.
//!
//! Rive's keyframe interpolators are a cubic ease, a cubic value curve and an
//! elastic ring whose swing halves every tenth of the segment whatever it is
//! asked; none is a damped spring. `SpringInterpolator` (type 60004) is a
//! keyframe interpolator beside them: a key's `interpolatorId` names it as it
//! names an ElasticInterpolator, and anything else that takes an interpolator
//! takes it too. One record holds either form:
//!
//! - **The duration form**, `bounce` (60029): one number from -1 to 1, 0 for
//!   no overshoot. The spring fills its segment exactly: whatever the
//!   segment's length, it starts at the key and lands on the next key's value
//!   at the segment's end. The segment is the whole time the spring takes.
//! - **The physics form**, `stiffness` (60030), `damping` (60031) and `mass`
//!   (60032): a damped harmonic oscillator that plays in real time from its
//!   key. Its length comes from the numbers ([`rest_time`]); when the gap to
//!   the next key is longer it rests on the next key's value and holds there.
//!   A stiffness above 0 makes a record this form.
//!
//! Both are worked in 64-bit floats from 32-bit inputs.
//!
//! # The oscillator
//!
//! Both forms are the unit step response of the standard damped harmonic
//! oscillator `m x'' + c x' + k (x − 1) = 0` with `x(0) = 0` and `x'(0) = 0`
//! (any control text's second-order step response, e.g. Ogata, *Modern
//! Control Engineering*, 5th ed., §5-3). With `ω₀ = √(k/m)` and
//! `ζ = c / (2√(km))`, the distance still to go, `y(t) = 1 − x(t)`, is:
//!
//! - `ζ < 1`: `y = e^(−ζω₀t) (cos ω_d t + (ζω₀/ω_d) sin ω_d t)`, `ω_d = ω₀√(1 − ζ²)`
//! - `ζ = 1`: `y = e^(−ω₀t) (1 + ω₀t)`
//! - `ζ > 1`: `y = (b e^(−at) − a e^(−bt)) / (b − a)`, `a, b = ω₀(ζ ∓ √(ζ² − 1))`,
//!   worked as `e^(−at) (1 − a·expm1(−(b − a)t) / (b − a))` so it stays exact
//!   near `ζ = 1`.
//!
//! # Rest
//!
//! A spring is at rest from its rest time `t_r`, after which `|y|` never
//! exceeds [`REST_TOLERANCE`] (a thousandth of the way); from then on its
//! value is exactly 1.
//!
//! - `ζ ≥ 1`: `y` falls without passing 0, so `t_r` is the one time where
//!   `y = tolerance`. At `ζ = 1` that is `u_r / ω₀`, where `u_r` solves
//!   `(1 + u) e^(−u) = tolerance`; above it, Newton's method finds it from an
//!   envelope time (as below, with the slow rate `a` for `ζω₀` and
//!   `K = b/(b − a)`), which is never earlier.
//! - `ζ < 1`: `t_r` is the settling time read from the envelopes of the
//!   oscillation, as the textbook reads it (Ogata §5-3), so it is closed form
//!   and never early: `|y| ≤ K e^(−ζω₀t)` with `K = 1/√(1 − ζ²)`, and, as
//!   `|sin θ| ≤ θ`, `|y| ≤ (1 + ζω₀t) e^(−ζω₀t)`, which keeps `t_r`
//!   continuous where `K` grows without bound near `ζ = 1`. So
//!   `t_r = min(u_r, ln(K / tolerance)) / (ζω₀)`.
//!
//! With no damping (`ζ = 0`) the spring never rests and `t_r` is infinite.
//!
//! # The duration form's bounce
//!
//! A bounce `b` gives a damping ratio of `ζ = 1 − b` for `b ≥ 0`, and
//! `ζ = 1 / (1 + b)` below 0 (overdamped). The segment is the whole time the
//! spring takes, not a period it settles after: at `ω₀ = 1` the
//! oscillator's rest time `t_r` is stretched over the segment, and the value
//! is divided by its own at the end, so it lands on the next key exactly:
//! `x(f · t_r) / x(t_r)` at the share `f` of the segment gone. The division
//! changes the curve by at most the rest tolerance.
use crate::source::{
    animation::keyframe_interpolator::KeyFrameInterpolator,
    core::{
        Core, CoreObject, CoreType, PropertySetterCompletion,
        binary_reader::BinaryReader,
        field_types::{core_callback_type::CallbackData, core_double_type::CoreDoubleType},
    },
    core_context::CoreContext,
    generated::{
        animation::keyframe_interpolator_base::KeyFrameInterpolatorBase,
        core_registry::{CoreCapabilities, CoreField, CoreRegistryObject},
    },
    importers::import_stack::ImportStack,
    status_code::StatusCode,
};
use std::any::Any;

/// The `bounce` property: the duration form's one number.
pub const BOUNCE_PROPERTY_KEY: u16 = 60029;
/// The `stiffness` property: above 0, the record is the physics form.
pub const STIFFNESS_PROPERTY_KEY: u16 = 60030;
/// The `damping` property of the physics form.
pub const DAMPING_PROPERTY_KEY: u16 = 60031;
/// The `mass` property of the physics form.
pub const MASS_PROPERTY_KEY: u16 = 60032;

/// The bounce a record that writes none has: no overshoot.
pub const DEFAULT_BOUNCE: f32 = 0.0;
/// The stiffness a record that writes none has: the duration form.
pub const DEFAULT_STIFFNESS: f32 = 0.0;
/// The physics form's damping when none is written.
pub const DEFAULT_DAMPING: f32 = 10.0;
/// The physics form's mass when none is written.
pub const DEFAULT_MASS: f32 = 1.0;

/// The share of the way a spring may still be from its end once at rest.
pub const REST_TOLERANCE: f64 = 1e-3;

/// `u_r`: the `u` where `(1 + u) e^(−u)` falls to [`REST_TOLERANCE`], the
/// critically damped rest time in units of `1/ω₀`.
const CRITICAL_REST: f64 = 9.233_413_476_451_586;

/// The damping ratios a bounce is held within: a bounce of 1 never rests and
/// one of −1 never moves, so neither can fill a segment.
const LEAST_DAMPING_RATIO: f64 = 1e-3;
const MOST_DAMPING_RATIO: f64 = 1e3;

/// A spring's two forms, as one record holds them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Spring {
    /// Fills its segment and lands on the next key (`bounce`).
    Duration { bounce: f32 },
    /// Plays in real time from its key and rests (`stiffness`, `damping`,
    /// `mass`).
    Physics {
        stiffness: f32,
        damping: f32,
        mass: f32,
    },
}

/// The damped oscillator from 0 to 1, from its natural frequency ω₀ and
/// damping ratio ζ.
#[derive(Clone, Copy, Debug)]
struct Oscillator {
    omega: f64,
    zeta: f64,
}

enum Damping {
    /// ζ < 1, with ω_d.
    Under(f64),
    Critical,
    /// ζ > 1, with the slow rate a and the gap b − a.
    Over(f64, f64),
}

impl Oscillator {
    /// From the physics form's settings, each held as [`physics`] holds it.
    fn physics(stiffness: f32, damping: f32, mass: f32) -> Self {
        let (k, c, m) = physics(stiffness, damping, mass);
        Self {
            omega: (k / m).sqrt(),
            zeta: c / (2.0 * (k * m).sqrt()),
        }
    }

    /// At ω₀ = 1, from a bounce.
    fn bounce(bounce: f32) -> Self {
        Self {
            omega: 1.0,
            zeta: damping_ratio(bounce),
        }
    }

    fn damping(&self) -> Damping {
        let (w, z) = (self.omega, self.zeta);
        let below = 1.0 - z * z;
        if z < 1.0 && below > 0.0 {
            Damping::Under(w * below.sqrt())
        } else if z > 1.0 && -below > 0.0 {
            let s = (-below).sqrt();
            // a = ω₀(ζ − s), written so it stays exact for a large ζ.
            Damping::Over(w / (z + s), 2.0 * w * s)
        } else {
            Damping::Critical
        }
    }

    /// `y(t)`: the share of the way still to go at `t`.
    fn remaining(&self, t: f64) -> f64 {
        let (w, z) = (self.omega, self.zeta);
        match self.damping() {
            Damping::Under(wd) => {
                (-z * w * t).exp() * ((wd * t).cos() + z * w * (wd * t).sin() / wd)
            }
            Damping::Critical => (-w * t).exp() * (1.0 + w * t),
            Damping::Over(a, gap) => (-a * t).exp() * (1.0 - a * (-gap * t).exp_m1() / gap),
        }
    }

    /// `t_r`, the time from which it is at rest (module docs, Rest).
    fn rest(&self) -> f64 {
        let (w, z) = (self.omega, self.zeta);
        if w.is_infinite() {
            return 0.0;
        }
        if !(w > 0.0 && z > 0.0) || z.is_infinite() {
            return f64::INFINITY;
        }
        match self.damping() {
            Damping::Under(_) => {
                let reach = 1.0 / (1.0 - z * z).sqrt();
                CRITICAL_REST.min((reach / REST_TOLERANCE).ln()) / (z * w)
            }
            Damping::Critical => CRITICAL_REST / w,
            Damping::Over(a, gap) => {
                if !(a > 0.0) {
                    return f64::INFINITY;
                }
                // y <= (1 + at) e^(-at) and y <= (b / (b - a)) e^(-at): from a
                // time no earlier than the crossing, Newton's method on the
                // falling, convex tail closes on it from below.
                let reach = (a + gap) / gap;
                let mut t = CRITICAL_REST.min((reach / REST_TOLERANCE).ln()) / a;
                for _ in 0..64 {
                    let slope = a * (a + gap) / gap * (-a * t).exp() * (-gap * t).exp_m1();
                    if !(slope < 0.0) {
                        break;
                    }
                    let step = (self.remaining(t) - REST_TOLERANCE) / slope;
                    t -= step;
                    if step.abs() <= t * 1e-15 {
                        break;
                    }
                }
                t
            }
        }
    }

    /// `x(t)`: the share of the way gone at `t` seconds, exactly 1 from rest.
    fn progress(&self, t: f64) -> f64 {
        if !(t > 0.0) {
            return 0.0;
        }
        if t >= self.rest() {
            return 1.0;
        }
        1.0 - self.remaining(t)
    }

    /// The rate the envelope falls at: `ζω₀` below critical damping, `ω₀`
    /// at it and the slow rate `a` above it.
    fn decay(&self) -> f64 {
        match self.damping() {
            Damping::Under(_) => self.zeta * self.omega,
            Damping::Critical => self.omega,
            Damping::Over(a, _) => a,
        }
    }

    /// `y(t)` for a spring that starts moving: `x(0) = 0` and `x'(0) = v`,
    /// a share of the way per second. The free response from `y(0) = 1`,
    /// `y'(0) = −v`; with `v = 0` it is [`Self::remaining`].
    fn remaining_from(&self, t: f64, v: f64) -> f64 {
        if v == 0.0 {
            return self.remaining(t);
        }
        let w = self.omega;
        match self.damping() {
            Damping::Under(wd) => {
                let s = self.zeta * w;
                (-s * t).exp() * ((wd * t).cos() + (s - v) * (wd * t).sin() / wd)
            }
            Damping::Critical => (-w * t).exp() * (1.0 + (w - v) * t),
            // y = C₁e^(−at) + C₂e^(−bt) with C₁ + C₂ = 1 and aC₁ + bC₂ = v.
            Damping::Over(a, gap) => (-a * t).exp() * (1.0 + (v - a) * (-gap * t).exp_m1() / gap),
        }
    }

    /// The rest time of a spring that starts at speed `v`: from it on `|y|`
    /// never exceeds [`REST_TOLERANCE`]. With `v = 0` it is [`Self::rest`].
    /// Otherwise it is read from two envelopes, as [`Self::rest`] reads them,
    /// so it is never early: with σ the [`Self::decay`] rate and
    /// `c = |σ − v|`, `|y| ≤ (1 + ct) e^(−σt)` in every case (as
    /// `|sin θ| ≤ θ` and `|expm1(−x)| ≤ x`), and `|y| ≤ R e^(−σt)` with
    /// `R = √(1 + (c/ω_d)²)` below critical damping and `R = |C₁| + |C₂|`
    /// above it.
    fn rest_from(&self, v: f64) -> f64 {
        if v == 0.0 {
            return self.rest();
        }
        let (w, z) = (self.omega, self.zeta);
        if w.is_infinite() {
            return 0.0;
        }
        if !(w > 0.0 && z > 0.0) || z.is_infinite() || !v.is_finite() {
            return f64::INFINITY;
        }
        let sigma = self.decay();
        if !(sigma > 0.0) {
            return f64::INFINITY;
        }
        let c = (sigma - v).abs();
        let reach = match self.damping() {
            Damping::Under(wd) => (1.0 + (c / wd).powi(2)).sqrt(),
            Damping::Critical => f64::INFINITY,
            Damping::Over(a, gap) => {
                let c2 = (v - a) / gap;
                (1.0 - c2).abs() + c2.abs()
            }
        };
        let envelope = if reach.is_finite() {
            (reach / REST_TOLERANCE).ln().max(0.0) / sigma
        } else {
            f64::INFINITY
        };
        // (1 + ku) e^(−u) in units u = σt, with k = c/σ: it falls from its
        // peak at u = max(0, 1 − 1/k), so bisect on the falling side.
        let k = c / sigma;
        let bound = |u: f64| (1.0 + k * u) * (-u).exp();
        let mut low = if k > 1.0 { 1.0 - 1.0 / k } else { 0.0 };
        let mut high = low + 1.0;
        while bound(high) > REST_TOLERANCE {
            low = high;
            high *= 2.0;
        }
        for _ in 0..100 {
            let middle = 0.5 * (low + high);
            if bound(middle) > REST_TOLERANCE {
                low = middle;
            } else {
                high = middle;
            }
        }
        envelope.min(high / sigma)
    }
}

/// The damping ratio a bounce stands for: `1 − bounce` from 0 to 1 and
/// `1 / (1 + bounce)` below 0, held within 0.001 to 1000.
/// A bounce past -1 or 1 is held there; not a number reads as [`DEFAULT_BOUNCE`].
pub fn damping_ratio(bounce: f32) -> f64 {
    let b = if bounce.is_nan() {
        DEFAULT_BOUNCE
    } else {
        bounce.clamp(-1.0, 1.0)
    } as f64;
    let zeta = if b >= 0.0 { 1.0 - b } else { 1.0 / (1.0 + b) };
    if zeta.is_nan() {
        return MOST_DAMPING_RATIO;
    }
    zeta.clamp(LEAST_DAMPING_RATIO, MOST_DAMPING_RATIO)
}

/// The physics form's settings as the curve reads them: a stiffness that is
/// not a positive finite number reads as 100, a mass
/// that is not as [`DEFAULT_MASS`], a damping that is not finite as
/// [`DEFAULT_DAMPING`], and a negative damping as 0.
fn physics(stiffness: f32, damping: f32, mass: f32) -> (f64, f64, f64) {
    let positive = |value: f32, default: f64| {
        if value.is_finite() && value > 0.0 {
            value as f64
        } else {
            default
        }
    };
    let damping = if damping.is_finite() {
        damping.max(0.0) as f64
    } else {
        DEFAULT_DAMPING as f64
    };
    (
        positive(stiffness, 100.0),
        damping,
        positive(mass, DEFAULT_MASS as f64),
    )
}

/// A factor clamped to 0 to 1, not a number reading as 0.
fn share(factor: f32) -> f64 {
    if factor.is_nan() {
        0.0
    } else {
        factor.clamp(0.0, 1.0) as f64
    }
}

/// The duration form: the share of the way from a key's value to the next at
/// `factor`, the share of the segment gone. Starts exactly at 0 and ends
/// exactly at 1 whatever the bounce; at a bounce of 0 or below it never
/// passes 1.
pub fn duration_ease(bounce: f32, factor: f32) -> f32 {
    let f = share(factor);
    if f >= 1.0 {
        return 1.0;
    }
    if f <= 0.0 {
        return 0.0;
    }
    let spring = Oscillator::bounce(bounce);
    let rest = spring.rest();
    let end = 1.0 - spring.remaining(rest);
    ((1.0 - spring.remaining(f * rest)) / end) as f32
}

/// The physics form's rest time in seconds: from this time on its value is
/// the next key's, and a gap shorter than it ends the spring before it rests.
/// Infinite when it never rests (no damping). The compiler refuses a key
/// whose gap is shorter than this, naming it.
pub fn rest_time(stiffness: f32, damping: f32, mass: f32) -> f64 {
    Oscillator::physics(stiffness, damping, mass).rest()
}

/// The physics form's share of the way `seconds` after its key: the
/// oscillator's value, and exactly 1 from [`rest_time`] on.
pub fn physics_progress(stiffness: f32, damping: f32, mass: f32, seconds: f32) -> f32 {
    if seconds.is_nan() {
        return 0.0;
    }
    Oscillator::physics(stiffness, damping, mass).progress(seconds as f64) as f32
}

/// The physics form over a segment `span` seconds long: its value
/// `factor · span` seconds after its key, holding the next key's value once
/// at rest, and exactly 1 at the segment's end (a shorter gap than the rest
/// time moves straight to the next key there). Where no span is known (not
/// a positive finite number), the segment is taken as the rest time; a
/// spring that never rests then eases linearly.
pub fn physics_ease(stiffness: f32, damping: f32, mass: f32, factor: f32, span: f32) -> f32 {
    let f = share(factor);
    if f >= 1.0 {
        return 1.0;
    }
    if f <= 0.0 {
        return 0.0;
    }
    let spring = Oscillator::physics(stiffness, damping, mass);
    let span = if span.is_finite() && span > 0.0 {
        span as f64
    } else {
        let rest = spring.rest();
        if !rest.is_finite() {
            return f as f32;
        }
        rest
    };
    spring.progress(f * span) as f32
}

/// The physics form started at a speed: its share of the way `seconds`
/// after it starts, when it starts at 0 moving at `speed` shares of the way
/// per second, and exactly 1 from [`rest_time_from`] on. A transition
/// given a new end while it runs starts so, keeping its speed. With a
/// `speed` of 0 it is [`physics_progress`].
pub fn physics_progress_from(
    stiffness: f32,
    damping: f32,
    mass: f32,
    speed: f32,
    seconds: f32,
) -> f32 {
    let v = speed as f64;
    if v == 0.0 || !v.is_finite() {
        return physics_progress(stiffness, damping, mass, seconds);
    }
    if !(seconds > 0.0) {
        return 0.0;
    }
    let spring = Oscillator::physics(stiffness, damping, mass);
    let t = seconds as f64;
    if t >= spring.rest_from(v) {
        return 1.0;
    }
    (1.0 - spring.remaining_from(t, v)) as f32
}

/// The rest time in seconds of the physics form started at `speed` shares
/// of the way per second, as [`physics_progress_from`] reads it: never
/// earlier than the time from which it stays within [`REST_TOLERANCE`] of
/// the way's end. With a `speed` of 0 it is [`rest_time`]; infinite when it
/// never rests.
pub fn rest_time_from(stiffness: f32, damping: f32, mass: f32, speed: f32) -> f64 {
    let v = speed as f64;
    if !v.is_finite() {
        return rest_time(stiffness, damping, mass);
    }
    Oscillator::physics(stiffness, damping, mass).rest_from(v)
}

pub struct SpringInterpolator {
    interpolator: KeyFrameInterpolator,
    bounce: f32,
    stiffness: f32,
    damping: f32,
    mass: f32,
}

impl Default for SpringInterpolator {
    fn default() -> Self {
        Self {
            interpolator: KeyFrameInterpolator::default(),
            bounce: DEFAULT_BOUNCE,
            stiffness: DEFAULT_STIFFNESS,
            damping: DEFAULT_DAMPING,
            mass: DEFAULT_MASS,
        }
    }
}

impl SpringInterpolator {
    pub const TYPE_KEY: u16 = 60004;

    fn subtype(key: u16) -> bool {
        key == Self::TYPE_KEY || KeyFrameInterpolatorBase::is_type_of(key)
    }

    pub fn bounce(&self) -> f32 {
        self.bounce
    }

    pub fn stiffness(&self) -> f32 {
        self.stiffness
    }

    pub fn damping(&self) -> f32 {
        self.damping
    }

    pub fn mass(&self) -> f32 {
        self.mass
    }

    /// The form the record's fields make: the physics form when its
    /// stiffness is above 0 (and a number), the duration form otherwise.
    pub fn spring(&self) -> Spring {
        if self.stiffness > 0.0 {
            Spring::Physics {
                stiffness: self.stiffness,
                damping: self.damping,
                mass: self.mass,
            }
        } else {
            Spring::Duration {
                bounce: self.bounce,
            }
        }
    }

    fn field_mut(&mut self, property_key: u16) -> Option<&mut f32> {
        match property_key {
            BOUNCE_PROPERTY_KEY => Some(&mut self.bounce),
            STIFFNESS_PROPERTY_KEY => Some(&mut self.stiffness),
            DAMPING_PROPERTY_KEY => Some(&mut self.damping),
            MASS_PROPERTY_KEY => Some(&mut self.mass),
            _ => None,
        }
    }

    fn field(&self, property_key: u16) -> Option<f32> {
        match property_key {
            BOUNCE_PROPERTY_KEY => Some(self.bounce),
            STIFFNESS_PROPERTY_KEY => Some(self.stiffness),
            DAMPING_PROPERTY_KEY => Some(self.damping),
            MASS_PROPERTY_KEY => Some(self.mass),
            _ => None,
        }
    }

    /// Sets the property `property_key`; returns whether the value changed,
    /// `false` for a key that is not this record's.
    pub fn set(&mut self, property_key: u16, value: f32) -> bool {
        let Some(field) = self.field_mut(property_key) else {
            return false;
        };
        let changed = field.to_bits() != value.to_bits();
        *field = value;
        changed
    }

    pub fn set_bounce(&mut self, bounce: f32) -> bool {
        self.set(BOUNCE_PROPERTY_KEY, bounce)
    }

    pub fn set_stiffness(&mut self, stiffness: f32) -> bool {
        self.set(STIFFNESS_PROPERTY_KEY, stiffness)
    }

    pub fn set_damping(&mut self, damping: f32) -> bool {
        self.set(DAMPING_PROPERTY_KEY, damping)
    }

    pub fn set_mass(&mut self, mass: f32) -> bool {
        self.set(MASS_PROPERTY_KEY, mass)
    }

    /// The share of the way at `factor` where the segment's length is not
    /// known: the duration form fills it, and the physics form takes it as
    /// its rest time.
    pub fn transform(&self, factor: f32) -> f32 {
        self.transform_over(factor, f32::NAN)
    }

    /// The share of the way at `factor` of a segment `span` seconds long.
    pub fn transform_over(&self, factor: f32, span: f32) -> f32 {
        match self.spring() {
            Spring::Duration { bounce } => duration_ease(bounce, factor),
            Spring::Physics {
                stiffness,
                damping,
                mass,
            } => physics_ease(stiffness, damping, mass, factor, span),
        }
    }

    pub fn transform_value(&self, from: f32, to: f32, factor: f32) -> f32 {
        from + (to - from) * self.transform(factor)
    }

    /// The registry's by-key double setter for this record's properties.
    pub(crate) fn set_double_property(
        object: &mut dyn Any,
        property_key: i32,
        value: f32,
        completion: &mut PropertySetterCompletion,
    ) -> bool {
        let Some(key) = Self::own_key(property_key) else {
            return false;
        };
        if let Some(curve) = object.downcast_mut::<Self>()
            && curve.set(key, value)
        {
            completion.record(CoreObject::core(curve), key);
        }
        true
    }

    fn own_key(property_key: i32) -> Option<u16> {
        u16::try_from(property_key).ok().filter(|key| {
            matches!(
                *key,
                BOUNCE_PROPERTY_KEY
                    | STIFFNESS_PROPERTY_KEY
                    | DAMPING_PROPERTY_KEY
                    | MASS_PROPERTY_KEY
            )
        })
    }

    /// This record's property, by key, as the registry's getters read it.
    pub(crate) fn property(object: &dyn Any, property_key: i32) -> Option<f32> {
        let key = Self::own_key(property_key)?;
        Some(
            object
                .downcast_ref::<Self>()
                .and_then(|curve| curve.field(key))
                .unwrap_or(0.0),
        )
    }

    /// The field type of this record's property `property_key`.
    pub(crate) fn field_id(property_key: i32) -> Option<i32> {
        Self::own_key(property_key).map(|_| CoreDoubleType::ID)
    }
}

impl CoreType for SpringInterpolator {
    const TYPE_KEY: u16 = SpringInterpolator::TYPE_KEY;
}

impl CoreObject for SpringInterpolator {
    fn core(&self) -> &Core {
        &self.interpolator.base.base
    }
    fn core_mut(&mut self) -> &mut Core {
        &mut self.interpolator.base.base
    }
    fn core_type(&self) -> u16 {
        Self::TYPE_KEY
    }
    fn is_type_of(&self, key: u16) -> bool {
        Self::subtype(key)
    }
    fn type_predicate(&self) -> fn(u16) -> bool {
        Self::subtype
    }
    fn clone_boxed(&self) -> Option<Box<dyn CoreObject>> {
        Some(Box::new(Self {
            bounce: self.bounce,
            stiffness: self.stiffness,
            damping: self.damping,
            mass: self.mass,
            ..Self::default()
        }))
    }
    fn deserialize(&mut self, key: u16, reader: &mut BinaryReader<'_>) -> bool {
        match self.field_mut(key) {
            Some(field) => {
                *field = CoreDoubleType::deserialize(reader);
                true
            }
            None => false,
        }
    }
}

impl CoreRegistryObject for SpringInterpolator {
    fn as_registry_any(&self) -> &dyn Any {
        self
    }
    fn as_registry_any_mut(&mut self) -> &mut dyn Any {
        self
    }
    fn is_type_of(&self, key: u16) -> bool {
        Self::subtype(key)
    }
    fn set_uint_with_completion(&mut self, _: CoreField, _: u32, _: &mut PropertySetterCompletion) {
    }
    fn set_string_with_completion(
        &mut self,
        _: CoreField,
        _: String,
        _: &mut PropertySetterCompletion,
    ) {
    }
    fn set_color_with_completion(
        &mut self,
        _: CoreField,
        _: i32,
        _: &mut PropertySetterCompletion,
    ) {
    }
    fn set_bool_with_completion(
        &mut self,
        _: CoreField,
        _: bool,
        _: &mut PropertySetterCompletion,
    ) {
    }
    fn set_double_with_completion(
        &mut self,
        _: CoreField,
        _: f32,
        _: &mut PropertySetterCompletion,
    ) {
    }
    fn set_int_with_completion(&mut self, _: CoreField, _: i32, _: &mut PropertySetterCompletion) {}
    fn set_callback_with_completion(
        &mut self,
        _: CoreField,
        _: CallbackData<'_>,
        _: &mut PropertySetterCompletion,
    ) {
    }
    fn get_uint(&mut self, _: CoreField) -> u32 {
        0
    }
    fn get_string(&mut self, _: CoreField) -> String {
        String::new()
    }
    fn get_color(&mut self, _: CoreField) -> i32 {
        0
    }
    fn get_bool(&mut self, _: CoreField) -> bool {
        false
    }
    fn get_double(&mut self, _: CoreField) -> f32 {
        0.0
    }
    fn get_int(&mut self, _: CoreField) -> i32 {
        0
    }
}

impl CoreCapabilities for SpringInterpolator {
    fn lifecycle_on_added_dirty(&mut self, _: &mut dyn CoreContext) -> Option<StatusCode> {
        Some(StatusCode::Ok)
    }
    fn lifecycle_import(&mut self, stack: &mut ImportStack) -> Option<StatusCode> {
        Some(KeyFrameInterpolator::import(self, stack))
    }
    fn keyframe_interpolator_initialize(&mut self) -> bool {
        true
    }
    fn keyframe_interpolator_transform_value(
        &mut self,
        from: f32,
        to: f32,
        factor: f32,
    ) -> Option<f32> {
        Some(self.transform_value(from, to, factor))
    }
    fn keyframe_interpolator_transform(&mut self, factor: f32) -> Option<f32> {
        Some(self.transform(factor))
    }
    fn keyframe_interpolator_transform_over(&mut self, factor: f32, span: f32) -> Option<f32> {
        // Only the physics form reads the segment's length.
        matches!(self.spring(), Spring::Physics { .. }).then(|| self.transform_over(factor, span))
    }
    fn keyframe_interpolator_is_scripted(&self) -> Option<bool> {
        Some(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The textbook step response, written out apart from the module's own
    /// (the overdamped case in its two-exponential form).
    fn oscillator(k: f64, c: f64, m: f64, t: f64) -> f64 {
        let w = (k / m).sqrt();
        let z = c / (2.0 * (k * m).sqrt());
        if z < 1.0 {
            let wd = w * (1.0 - z * z).sqrt();
            1.0 - (-z * w * t).exp() * ((wd * t).cos() + (z * w / wd) * (wd * t).sin())
        } else if z == 1.0 {
            1.0 - (-w * t).exp() * (1.0 + w * t)
        } else {
            let s = (z * z - 1.0).sqrt();
            let (a, b) = (w * (z - s), w * (z + s));
            1.0 - (b * (-a * t).exp() - a * (-b * t).exp()) / (b - a)
        }
    }

    #[test]
    fn the_critical_rest_constant_meets_the_tolerance() {
        let u = CRITICAL_REST;
        assert!(((1.0 + u) * (-u).exp() - REST_TOLERANCE).abs() < 1e-15);
    }

    #[test]
    fn the_duration_form_at_no_bounce_lands_without_passing_its_key() {
        assert_eq!(duration_ease(0.0, 0.0), 0.0);
        assert_eq!(duration_ease(0.0, 1.0), 1.0);
        let mut last = 0.0_f32;
        for i in 1..1000 {
            let value = duration_ease(0.0, i as f32 / 1000.0);
            assert!(value >= last, "falls at {i}");
            assert!(value < 1.0, "reaches its key early at {i}: {value}");
            last = value;
        }
        // It closes on the key: no visible step at the segment's end.
        assert!(1.0 - duration_ease(0.0, 0.999) < 1e-4);
        // ζ = 1 at ω₀ = 1 is 1 − e^(−u)(1 + u) over u_r, divided at the end.
        let u = 0.3 * CRITICAL_REST;
        let expected = (1.0 - (-u).exp() * (1.0 + u)) / (1.0 - REST_TOLERANCE);
        assert!((f64::from(duration_ease(0.0, 0.3)) - expected).abs() < 1e-6);
    }

    #[test]
    fn the_duration_form_with_a_bounce_overshoots_and_still_lands() {
        for bounce in [0.2_f32, 0.5, 0.8] {
            let peak = (1..1000)
                .map(|i| duration_ease(bounce, i as f32 / 1000.0))
                .fold(0.0_f32, f32::max);
            assert!(peak > 1.0, "bounce {bounce} peaks at {peak}");
            assert_eq!(duration_ease(bounce, 1.0), 1.0);
            assert!((1.0 - duration_ease(bounce, 0.9999)).abs() < 2e-3);
        }
        // More bounce, more overshoot.
        let peak = |bounce| {
            (1..1000)
                .map(|i| duration_ease(bounce, i as f32 / 1000.0))
                .fold(0.0_f32, f32::max)
        };
        assert!(peak(0.5) > peak(0.2));
        // A negative bounce is overdamped: it never passes its key either.
        assert!(peak(-0.5) < 1.0);
        assert_eq!(duration_ease(-0.5, 1.0), 1.0);
    }

    #[test]
    fn the_duration_form_matches_its_formula_and_holds_its_inputs() {
        for bounce in [-0.5_f32, 0.0, 0.3, 0.7] {
            let z = damping_ratio(bounce);
            let spring = Oscillator {
                omega: 1.0,
                zeta: z,
            };
            let rest = spring.rest();
            for f in [0.05_f64, 0.25, 0.5, 0.75, 0.95] {
                let expected =
                    oscillator(1.0, 2.0 * z, 1.0, f * rest) / oscillator(1.0, 2.0 * z, 1.0, rest);
                let got = f64::from(duration_ease(bounce, f as f32));
                assert!(
                    (got - expected).abs() < 1e-6,
                    "{bounce} at {f}: {got} {expected}"
                );
            }
        }
        assert_eq!(damping_ratio(0.0), 1.0);
        assert_eq!(damping_ratio(0.25), 0.75);
        assert_eq!(damping_ratio(-0.5), 2.0);
        assert_eq!(damping_ratio(f32::NAN), 1.0);
        assert_eq!(damping_ratio(1.0), LEAST_DAMPING_RATIO);
        assert_eq!(damping_ratio(7.0), LEAST_DAMPING_RATIO);
        assert_eq!(damping_ratio(-1.0), MOST_DAMPING_RATIO);
        assert_eq!(damping_ratio(-7.0), MOST_DAMPING_RATIO);
        for bounce in [1.0, -1.0, 7.0, f32::NAN] {
            assert_eq!(duration_ease(bounce, 1.0), 1.0);
            assert!(duration_ease(bounce, 0.5).is_finite());
        }
        assert_eq!(duration_ease(0.4, f32::NAN), 0.0);
        assert_eq!(duration_ease(0.4, -1.0), 0.0);
        assert_eq!(duration_ease(0.4, 2.0), 1.0);
    }

    #[test]
    fn the_physics_form_is_the_oscillator_in_real_time() {
        // Under, at and over critical damping.
        for (k, c, m) in [
            (100.0_f32, 10.0_f32, 1.0_f32),
            (100.0, 20.0, 1.0),
            (170.0, 26.0, 1.0),
            (300.0, 20.0, 2.0),
            (100.0, 60.0, 1.0),
        ] {
            let rest = rest_time(k, c, m);
            for t in [0.01_f32, 0.05, 0.1, 0.2, 0.35, 0.5] {
                if f64::from(t) >= rest {
                    continue;
                }
                let expected = oscillator(k.into(), c.into(), m.into(), t.into());
                let got = f64::from(physics_progress(k, c, m, t));
                assert!(
                    (got - expected).abs() < 1e-6,
                    "({k}, {c}, {m}) at {t}: {got} {expected}"
                );
                // Over a gap longer than its rest, the factor is real time.
                let gap = rest as f32 + 0.5;
                let eased = physics_ease(k, c, m, t / gap, gap);
                assert!((f64::from(eased) - expected).abs() < 1e-5);
            }
            // It rests and holds the next key's value through the rest of
            // the gap, and lands on it at the gap's end.
            let gap = rest as f32 * 2.0;
            assert_eq!(physics_ease(k, c, m, 0.75, gap), 1.0);
            assert_eq!(physics_ease(k, c, m, 1.0, gap), 1.0);
            assert_eq!(physics_progress(k, c, m, rest as f32 * 1.01), 1.0);
        }
        // An underdamped spring passes its key on the way.
        let peak = (1..200)
            .map(|i| physics_progress(100.0, 10.0, 1.0, i as f32 / 200.0))
            .fold(0.0_f32, f32::max);
        assert!(peak > 1.1, "{peak}");
        assert_eq!(physics_progress(100.0, 10.0, 1.0, 0.0), 0.0);
        assert_eq!(physics_progress(100.0, 10.0, 1.0, f32::NAN), 0.0);
    }

    #[test]
    fn the_rest_time_is_where_the_spring_settles() {
        // ω₀ = 10, ζ = 0.5: min(u_r, ln(1/(0.001·√0.75))) / 5.
        let expected = (1.0 / (REST_TOLERANCE * 0.75_f64.sqrt())).ln() / 5.0;
        assert!((rest_time(100.0, 10.0, 1.0) - expected).abs() < 1e-12);
        assert!((rest_time(100.0, 10.0, 1.0) - 1.410_319).abs() < 1e-6);
        // ω₀ = 10, ζ = 1: u_r / 10.
        assert!((rest_time(100.0, 20.0, 1.0) - CRITICAL_REST / 10.0).abs() < 1e-12);
        // Mass slows it as stiffness quickens it: ω₀ = √(k/m).
        assert!((rest_time(400.0, 80.0, 4.0) - rest_time(100.0, 20.0, 1.0)).abs() < 1e-12);
        // No damping never rests.
        assert_eq!(rest_time(100.0, 0.0, 1.0), f64::INFINITY);
        assert_eq!(rest_time(100.0, -3.0, 1.0), f64::INFINITY);
        // Continuous across critical damping.
        let near = |c: f32| rest_time(100.0, c, 1.0);
        assert!((near(19.999) - near(20.0)).abs() < 1e-3);
        assert!((near(20.001) - near(20.0)).abs() < 1e-3);
        // Overdamped, it is exactly where the distance left falls to the
        // tolerance.
        for (k, c, m) in [
            (100.0_f32, 20.1_f32, 1.0_f32),
            (100.0, 60.0, 1.0),
            (50.0, 400.0, 3.0),
        ] {
            let rest = rest_time(k, c, m);
            let left = 1.0 - oscillator(k.into(), c.into(), m.into(), rest);
            assert!(
                (left - REST_TOLERANCE).abs() < 1e-12,
                "({k}, {c}, {m}): {left}"
            );
        }
        // From rest on, the oscillator never strays past the tolerance.
        for (k, c, m) in [
            (100.0_f32, 10.0_f32, 1.0_f32),
            (100.0, 2.0, 1.0),
            (100.0, 19.9, 1.0),
            (100.0, 20.0, 1.0),
            (100.0, 20.1, 1.0),
            (100.0, 60.0, 1.0),
            (50.0, 400.0, 3.0),
        ] {
            let rest = rest_time(k, c, m);
            let worst = (0..20_000)
                .map(|i| rest * (1.0 + f64::from(i) / 2000.0))
                .map(|t| (1.0 - oscillator(k.into(), c.into(), m.into(), t)).abs())
                .fold(0.0_f64, f64::max);
            assert!(
                worst <= REST_TOLERANCE * (1.0 + 1e-9),
                "({k}, {c}, {m}) strays {worst}"
            );
        }
        // Settings it holds read as their defaults.
        assert_eq!(
            rest_time(f32::NAN, f32::NAN, f32::NAN),
            rest_time(100.0, 10.0, 1.0)
        );
        assert_eq!(rest_time(-1.0, 10.0, 0.0), rest_time(100.0, 10.0, 1.0));
    }

    #[test]
    fn with_no_span_the_physics_form_runs_over_its_rest_time() {
        let rest = rest_time(100.0, 10.0, 1.0) as f32;
        for f in [0.1_f32, 0.4, 0.8] {
            let expected =
                physics_progress(100.0, 10.0, 1.0, (f64::from(f) * f64::from(rest)) as f32);
            assert!((physics_ease(100.0, 10.0, 1.0, f, f32::NAN) - expected).abs() < 1e-6);
        }
        // A spring that never rests then eases linearly.
        assert_eq!(physics_ease(100.0, 0.0, 1.0, 0.4, f32::NAN), 0.4);
        // A gap shorter than the rest time plays the oscillator to its end
        // and moves to the next key there.
        assert_eq!(physics_ease(100.0, 10.0, 1.0, 1.0, 0.1), 1.0);
        let t = 0.05_f32;
        assert!(
            (f64::from(physics_ease(100.0, 10.0, 1.0, 0.5, 0.1))
                - oscillator(100.0, 10.0, 1.0, t.into()))
            .abs()
                < 1e-6
        );
    }

    #[test]
    fn record_reads_its_fields_and_picks_its_form() {
        let mut curve = SpringInterpolator::default();
        assert_eq!(curve.spring(), Spring::Duration { bounce: 0.0 });
        let bounce = 0.4_f32.to_le_bytes();
        assert!(curve.deserialize(BOUNCE_PROPERTY_KEY, &mut BinaryReader::new(&bounce)));
        assert!(!curve.deserialize(60027, &mut BinaryReader::new(&[0])));
        assert!(!curve.deserialize(60028, &mut BinaryReader::new(&bounce)));
        assert_eq!(curve.spring(), Spring::Duration { bounce: 0.4 });
        assert!(CoreObject::is_type_of(
            &curve,
            KeyFrameInterpolatorBase::TYPE_KEY
        ));
        assert_eq!(
            curve.keyframe_interpolator_transform_value(10.0, 30.0, 0.5),
            Some(10.0 + 20.0 * duration_ease(0.4, 0.5))
        );
        // The duration form does not read the segment's length.
        assert_eq!(curve.keyframe_interpolator_transform_over(0.5, 2.0), None);

        for (key, value) in [
            (STIFFNESS_PROPERTY_KEY, 170.0_f32),
            (DAMPING_PROPERTY_KEY, 26.0),
            (MASS_PROPERTY_KEY, 2.0),
        ] {
            let bytes = value.to_le_bytes();
            assert!(curve.deserialize(key, &mut BinaryReader::new(&bytes)));
        }
        assert_eq!(
            curve.spring(),
            Spring::Physics {
                stiffness: 170.0,
                damping: 26.0,
                mass: 2.0
            }
        );
        assert_eq!(
            curve.keyframe_interpolator_transform_over(0.25, 2.0),
            Some(physics_progress(170.0, 26.0, 2.0, 0.5))
        );
        let copy = curve.clone_boxed().unwrap();
        let copy = copy
            .as_registry_any()
            .downcast_ref::<SpringInterpolator>()
            .unwrap();
        assert_eq!(copy.spring(), curve.spring());
        assert_eq!(copy.bounce(), 0.4);
        assert_eq!(curve.keyframe_interpolator_is_scripted(), Some(false));
    }

    #[test]
    fn registry_setters_reach_every_field() {
        let mut curve = SpringInterpolator::default();
        let mut completion = PropertySetterCompletion::default();
        for (key, value) in [
            (BOUNCE_PROPERTY_KEY, 0.3_f32),
            (STIFFNESS_PROPERTY_KEY, 200.0),
            (DAMPING_PROPERTY_KEY, 12.0),
            (MASS_PROPERTY_KEY, 3.0),
        ] {
            assert!(SpringInterpolator::set_double_property(
                &mut curve,
                key.into(),
                value,
                &mut completion
            ));
            assert_eq!(
                SpringInterpolator::property(&curve, key.into()),
                Some(value)
            );
            assert_eq!(
                SpringInterpolator::field_id(key.into()),
                Some(CoreDoubleType::ID)
            );
        }
        for retired in [60027, 60028] {
            assert_eq!(SpringInterpolator::field_id(retired), None);
            assert!(!SpringInterpolator::set_double_property(
                &mut curve,
                retired,
                1.0,
                &mut completion
            ));
        }
    }
}

/// The physics form started at a speed (a transition given a new end while
/// it runs).
#[cfg(test)]
mod speed_tests {
    use super::*;

    /// Under, at and over critical damping.
    const SPRINGS: [(f32, f32, f32); 3] =
        [(200.0, 10.0, 1.0), (100.0, 20.0, 1.0), (100.0, 50.0, 1.0)];

    /// `m x'' + c x' + k (x − 1) = 0` from `x(0) = 0`, `x'(0) = v`, worked
    /// by fourth-order Runge-Kutta in steps of 10 µs, apart from the closed
    /// forms.
    fn integrated(k: f64, c: f64, m: f64, v: f64, seconds: f64) -> f64 {
        let acceleration = |x: f64, s: f64| (k * (1.0 - x) - c * s) / m;
        let (mut x, mut s) = (0.0, v);
        let h = 1e-5;
        for _ in 0..(seconds / h).round() as usize {
            let (k1x, k1s) = (s, acceleration(x, s));
            let (k2x, k2s) = (
                s + h / 2.0 * k1s,
                acceleration(x + h / 2.0 * k1x, s + h / 2.0 * k1s),
            );
            let (k3x, k3s) = (
                s + h / 2.0 * k2s,
                acceleration(x + h / 2.0 * k2x, s + h / 2.0 * k2s),
            );
            let (k4x, k4s) = (s + h * k3s, acceleration(x + h * k3x, s + h * k3s));
            x += h / 6.0 * (k1x + 2.0 * k2x + 2.0 * k3x + k4x);
            s += h / 6.0 * (k1s + 2.0 * k2s + 2.0 * k3s + k4s);
        }
        x
    }

    #[test]
    fn a_spring_started_at_a_speed_follows_the_oscillator() {
        for (k, c, m) in SPRINGS {
            for v in [-7.0_f32, 4.0, 25.0] {
                for t in [0.02_f32, 0.1, 0.3] {
                    let got = physics_progress_from(k, c, m, v, t) as f64;
                    let want = integrated(k as f64, c as f64, m as f64, v as f64, t as f64);
                    assert!(
                        (got - want).abs() < 1e-5,
                        "k {k} c {c} m {m} v {v} at {t}: {got} against {want}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_spring_started_at_a_speed_rests_and_stays_at_rest() {
        for (k, c, m) in SPRINGS {
            for v in [-7.0_f32, 4.0, 25.0] {
                let rest = rest_time_from(k, c, m, v);
                assert!(rest.is_finite() && rest > 0.0, "k {k} c {c} v {v}: {rest}");
                let spring = Oscillator::physics(k, c, m);
                for i in 0..=4000 {
                    let t = rest * (1.0 + i as f64 / 1000.0);
                    let y = spring.remaining_from(t, v as f64);
                    assert!(
                        y.abs() <= REST_TOLERANCE,
                        "k {k} c {c} v {v}: {y} at {t}, rest {rest}"
                    );
                }
                assert_eq!(physics_progress_from(k, c, m, v, rest as f32 + 1e-3), 1.0);
            }
        }
    }

    #[test]
    fn a_spring_started_at_rest_is_the_physics_form() {
        for (k, c, m) in SPRINGS {
            assert_eq!(rest_time_from(k, c, m, 0.0), rest_time(k, c, m));
            for t in [0.05_f32, 0.2, 0.6] {
                assert_eq!(
                    physics_progress_from(k, c, m, 0.0, t),
                    physics_progress(k, c, m, t)
                );
            }
        }
        // No damping never rests.
        assert_eq!(rest_time_from(100.0, 0.0, 1.0, 3.0), f64::INFINITY);
    }
}
