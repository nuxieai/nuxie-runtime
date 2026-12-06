# PORTING.md — The C++→Rust Idiom Codex

> Maintenance note: `PARITY_WORKFLOW.md` and its referenced literal translation
> plan are the sole current process authority. The owner-family closure
> workflow, ledger/checklist gates, old Rust paths, and representation examples
> below describe earlier implementations and must not be restored mechanically.
> Preserve the bounded adaptation contracts and semantic cautions, but derive
> each translation from the pinned upstream pair and its current Rust owner.
> Passing goldens alone does not prove source equivalence.

This is the translation manual for porting the Rive C++ runtime (the pinned
checkout at `RIVE_RUNTIME_DIR`, conventionally `~/dev/oss/rive-runtime`) into
this Rust workspace. It is the authoritative distillation of the patterns
worked out during the original C++→Rust port (the working logs live in git
history: `docs/v2-status.md`, `docs/v2-log-archive.md`, `docs/porting-map-v2.md`).

**Who this is for.** (a) Agents porting approved upstream changes during an
Upstream Sync cycle (`docs/upstream-sync-map.md`), and (b) new contributors. It teaches the
*idioms* — how a C++ construct becomes a Rust one here — so you translate the
same way the existing code did, and so your invalidation, float math, and error
handling stay byte-compatible with the C++ oracle.

**The prime directive.** Correctness is judged by `make golden-compare`: a Rust
run must produce a render-call stream identical to the C++ runtime's. Every rule
below exists to keep that stream exact. When in doubt, do what the C++ source
does at the same site — *including its evaluation order and its guards* — not
what is idiomatic Rust.

**Ground rules that shape every idiom:**

- Port *code, not benchmark symptoms*: select one dependency-complete C++ owner
  family, read that whole family before editing, and keep one direct Rust file
  per meaningful C++ file. A family is not publishable while any import,
  ownership, ordering, cloning, lifecycle, floating-point, or dispatch row is
  still uncertain. `// TODO(golden):` may mark an internal work-in-progress,
  but never substitutes for closure evidence for the family.
- `nuxie-binary` decodes files and exposes their import model, including converter
  metadata and output types. It keeps no converter evaluator; converter execution
  belongs to `nuxie-runtime/src/mechanical_port/source/data_bind/converters/`.
- `nuxie-schema` and `nuxie-binary` change only through an Upstream Sync
  cycle, which may regenerate schema artifacts and update the binary decoder when the
  upstream object model changes; those edits require the sync-map inventory,
  generated-artifact checks, and both normal and forced-scripted goldens.
- Never add skip/cache logic, widen a tolerance, or restructure float math for
  performance unless it mirrors an audited C++ gate. The golden harness only
  samples corpus timelines; invented invalidation breaks the timelines it does
  not sample.

---

## Execution method

Use [PARITY_WORKFLOW.md](PARITY_WORKFLOW.md): complete mechanical translation,
source-equivalence review, Rust-integration review, then existing validation.
There is no owner-family ledger, test-first gate, or promotion process.

## Native font fallback boundary

`nux_font_set_fallback_proc` exposes the existing process hook. The SDK
selects the platform font and returns a borrowed C handle; shaped runs retain
the native font independently. Ordinary byte and stable-file fonts preserve
their existing shaping, metrics, color layers and outline behavior.

`nux_font_new_with_outline` adds the host equivalent of upstream's first
`CoreTextHBFont::getPath` attempt at `daf55385:font_hb_apple.mm:468-492`.
It asks a plain C callback for a normalized path only when the ordinary
outline is empty. The iOS SDK owns CoreText, the selected native font and
size2048/y-inversion conversion. Callback context retention, the bounded
command sink and C handle validation are our host safety machinery.

The second CoreText-shaped attempt remains absent. The source-first list of
native answers and the emoji source trace are recorded in
[upstream-sync-map.md](upstream-sync-map.md#known-apple-font-boundary-gap).
For the selected iOS26.5 emjc Apple emoji, that trace predicts the same blank
row upstream. It is not a direct upstream simulator rendering verdict.
UNIV-4921 adds `HbFont::with_host_pictures` and the optional, size-gated
`NuxFontOutlineCallbacks::get_picture` after `release`. This is our
**host-glyph-pictures** addition, not emjc decoding or CoreText shaping parity.
It takes copied PNG bytes, pixel dimensions and normalized em bearings/extents;
C `top` is positive above the baseline and maps to negative Rust `bearing_y`.
Native COLR/readable PNG takes precedence. Rust picture sources declare
`HostPictureScope::Glyph` or `HostPictureScope::Cluster` when installed. Glyph
scope requests every nonzero glyph without native color, keyed by glyph id;
cluster code points are context only, and the first context seen supplies the
cached answer. Each cluster component can draw, so glyph-drawing hosts return
None for spaces or hidden glyphs without ink. Cluster scope requests only the
first glyph in logical shaping order, keyed by (glyph id, complete cluster
text); a picture suppresses the same font's remaining glyphs in that cluster.
Glyph 0 is never requested in either scope. The C callback is always glyph
scope. Present and absent answers share a 4096-entry FIFO cache independently
for each font variant; evicted entries may be requested again. Both scopes
count as color capability for VS16 fallback. Callback context
may be called on any thread concurrently, must not reenter or unwind, and
outlives all retained fonts/variants. The C sink limits PNGs to 4 MiB and each
encoded/reported side to 1024 pixels, validates matching dimensions and finite
metrics, and refuses repeated sink calls. Pictures compose with host outlines;
picture sources survive options, while the existing outline variant policy
above remains upstream behavior.

The **text-input-color-glyphs** addition records color glyphs separately from
both field outline paths and draws native/host layers after outline paints.
Clipping matches each route's outline text: direct RawTextInput clips both,
while imported text and selected-text drawable routes apply no extra field
overflow clip. Foreground follows upstream Text's first solid Fill, else black;
color glyph command opacity is always 1.0, like upstream Text. Direct write-only
RenderPaint callers use black. Selection keeps color. Cursor/selection geometry,
line metrics, hit testing and non-color glyph paths retain upstream behavior.
The **raw-text-host-pictures** addition uses Text's retained image decoder only
for host pictures; native RawText layer traversal remains pinned behavior.

The sbix/CBDT placement fix follows HarfBuzz's selected strike, origins, extents
and rounding and is a parity correction. Keep it separate from these additions.
The iOS, Android and Preview hosts still need to supply their platform pictures
or compatible emoji font. Current device qualification belongs to
[UNIV-3375](https://universe.basis.dev/issue/UNIV-3375).

The pre-existing scoped `with_host_fallback_proc` remains for editor hosts
that supply font bytes. The native SDK default uses the process hook.

The **shape-fallback-sink** addition (UNIV-5593) tells a host which text
needed the fallback chain. `text_engine::with_shape_fallback_sink` installs a
thread-local sink for the duration of a closure; each Text or TextInput that
shapes inside it reports its `CoreHandle` and whether that shaping asked the
fallback hook, whatever the hook answered: in its shape, or while its lines
were laid out (an ellipsis its own font lacks). Text is reported when its
shape is replaced, when lines that asked the hook are laid out again, and when
its answer changes; unchanged text reports nothing. No sink, no cost. Reshaping after the host's faces change is
upstream's `fallback_fonts_changed` generation (`8e1862e2`), not this hook.

## 1. Ownership & Type Mappings

### 1.1 `rcp<T>` / reference counting → `CoreArena` ownership

C++ heap objects are `rcp<Core>` with per-object reference counting. Rust keeps
each imported occurrence in a `CoreArena` slot and refers to it through a
`CoreHandle`. A handle contains a weak arena reference, slot index, and
generation; it cannot keep an object cycle alive, and a handle to a retired slot
stays stale even if the slot is reused.

```rust
// crates/nuxie-runtime/src/mechanical_port/source/core.rs
pub struct CoreHandle {
    arena: Weak<RefCell<CoreArenaInner>>,
    index: usize,
    generation: u64,
}
```

Each slot owns one source-shaped `CoreObject`. Runtime artboard instances retain
the arena strongly while cross-object relationships retain handles. This is the
live native object model; the old `GraphFile` projection is validation debt and
must not be used when porting runtime behavior.

**Rule:** when C++ retains an `rcp<T>` or `T*`, resolve whether the source owner
retains the occurrence. Store imported occurrences in the arena, keep a
`CoreHandle` for cross-object identity, and preserve source nullability with
`Option<CoreHandle>` where the generated/source owner permits null.

### 1.2 Raw pointer relationships → `CoreHandle`

C++ `Component* parent()`, child vectors, constraints, dependents, and authored
object references become handles to occurrences in the same arena. Serialized
object ids remain `u32` fields on generated bases during decode, then importers
resolve them through `CoreContext::resolve_handle` into live `CoreHandle`
relationships.

```rust
// crates/nuxie-runtime/src/mechanical_port/source/component.rs
self.parent = context.resolve(self.base.parent_id());
```

A null pointer becomes `Option<CoreHandle>` and an empty pointer vector becomes
an empty handle vector. Port traversals by calling the corresponding
source-shaped owner method and borrowing the resolved handle with `with` or
`with_mut`; do not reconstruct a parallel graph projection or treat serialized
ids as runtime occurrence identities (see 3.1).

### 1.3 Virtual dispatch → enum+match *or* trait

Two distinct C++ patterns map to two distinct Rust ones. **Choose by whether the
set of implementations is closed and file-defined, or open and pluggable.**

**Closed set of file-defined variants → `enum` + `match`.** Keyframe
interpolators, converters, constraints, and object-type storage are all closed
sets known at build time.

```rust
// crates/nuxie-runtime/src/animation.rs:16
pub(crate) enum RuntimeInterpolator {
    CubicEase { x1: f32, y1: f32, x2: f32, y2: f32 },
    CubicValue { .. },
    Elastic { amplitude: f32, period: f32, easing_value: u64 },
}
// dispatch at animation.rs:109 — replaces KeyFrameInterpolator::transform() vtable
```

**Open / externally-implemented interface → `trait`.** The renderer backend, the
factory, and the scripting VM are pluggable (FFI backend, host VM), so they stay
traits mirroring the C++ abstract base classes.

```rust
// crates/nuxie-render-api/src/lib.rs:310 — mirrors abstract rive::Renderer
pub trait Renderer {
    fn save(&mut self);
    fn restore(&mut self);
    fn draw_path(&mut self, path: &dyn RenderPath, paint: &dyn RenderPaint);
    ...
}
```

Also `Factory` (`nuxie-render-api/src/lib.rs:338`) and
`ScriptingVm`/`ScriptInstance`/`ScriptHost` (`nuxie-runtime/src/scripting.rs`).

### 1.4 `std::vector` clear-and-refill → retained `Vec` by dense slot

C++ draw loops keep a `std::vector` across frames, `clear()`ing to reuse
capacity. The Rust port does the same, and additionally indexes retained caches
by dense `local_id`, invalidating by graph identity rather than reallocating:

```rust
// crates/nuxie-runtime/src/draw.rs:5912
struct RuntimePathGeometryCommandSlots {
    graph_global_id: Option<u32>,
    by_local: Vec<Option<RuntimeCachedPathGeometryCommands>>,
}
// slot_mut: clear() when graph changes, else resize_with to grow; never per-frame realloc
```

There are ~11 `clear()`-reuse sites in `draw.rs`. Retained render paths follow
the same shape (`runtime_cached_retained_render_path`, `draw.rs:9759`): rebuild
in place when the cache key changes, reuse otherwise. **Do not** allocate a fresh
`Vec`/`RenderPath` per frame — that is the M7 churn the retention campaign
removed.

### 1.5 C++ inheritance → generated `InstanceObjectStorage` + schema-key model

Rive's C++ object model is a deep generated class hierarchy
(`NodeBase : ContainerComponent : ...`) with `virtual coreType()`, per-property
`xChanged()` hooks, and a `CoreRegistry` key→field deserialization switch. The
Rust port **flattens** this. `crates/nuxie-runtime/build.rs` generates (included
at `objects.rs:9`):

- An `enum InstanceObjectStorage` with one variant per object type, replacing the
  vtable/typeKey RTTI. `type_key` dispatch is a generated `match`.
- Per-type `*Object` structs whose properties are `Option<T>` fields keyed by the
  numeric schema property key. Getters/setters are generated `match property_key`
  arms.

The change-notification hook (`xChanged()`) becomes a shared generic helper that
early-returns when the value is unchanged — this is load-bearing (see 3.6):

```rust
// crates/nuxie-runtime/src/objects.rs:51
pub(crate) fn set_optional_field<T: PartialEq>(field: &mut Option<T>, value: T) -> bool {
    if field.as_ref().is_some_and(|current| current == &value) {
        return false;                 // unchanged: no write, no change hook
    }
    *field = Some(value);
    true                              // caller fires the change hook on `true`
}
```

`InstanceObjectArena::set_property_value` (`objects.rs:245`) validates the field
kind against the schema, handles bitmask-passthrough packing, then routes to the
generated per-type setter. Schema metadata (`Property { key, runtime_type,
stores_field, bitmask_passthrough, ... }`) lives in `crates/nuxie-schema`.

---

## 2. The Dirt / Epoch Architecture

This is the subsystem most easily broken by well-meaning Rust idioms, and the one
where a wrong change passes golden tests today and corrupts an unsampled frame
tomorrow. Read this section before touching any invalidation.

### 2.1 `ComponentDirt` bits

A bit-exact port of C++ `include/rive/component_dirt.hpp` — a hand-rolled `u16`
newtype (not `bitflags`), with the *same bit positions and the same aliases*:

```rust
// crates/nuxie-runtime/src/components.rs:18
pub struct ComponentDirt(pub u16);
impl ComponentDirt {
    pub const PATH: Self = Self(1 << 4);
    pub const TEXT_SHAPE: Self = Self(1 << 4);   // aliased on purpose (C++ does this)
    pub const SKIN: Self = Self(1 << 4);         // aliased
    pub const VERTICES: Self = Self(1 << 5);
    pub const WORLD_TRANSFORM: Self = Self(1 << 7);
    pub const PAINT: Self = Self(1 << 9);
    ...
    pub const FILTHY: Self = Self(0xFFFE);
}
```

Preserve the aliases and the `0xFFFE` value exactly — they are part of the
protocol. Dirt is stored per-component (`components.rs:448`, initialized
`FILTHY`) and once at artboard level.

### 2.2 The retained revision counters

Dirt drives *intra-frame update ordering*. Epochs are the *cross-frame retained-
cache invalidation keys* — `u64` fields on `ArtboardInstance`
(`artboard.rs:117`), all initialized to `1`, all bumped with `wrapping_add(1)`
(`artboard.rs:1162`).

| Revision | Bumped by | Read by (what it lets you skip) |
|---|---|---|
| `cache_epoch` | `mark_changed()` — nearly every property write | Paint-prep skip (`draw.rs:829`), `can_skip_prepared_frame` (`draw.rs:5790`), paint-config currency `is_current` (`draw.rs:5691`) |
| `prepared_epoch` | owner-local callbacks call `mark_prepared_changed()`; layout/path/DrawOrder/Clipping/render-opacity publication may cascade into it | Derived renderer/query cache observation only; it never sorts Drawables, rebuilds clipping proxies, or substitutes for an owner callback |
| `path_epoch` | `mark_path_changed()` (also bumps prepared) | Shape-paint / path-geometry command caches (`draw.rs:3430`, `7004`) |
| `layout_revision` | `mark_layout_changed()` or the direct LayoutComponent/Yoga callback (also bumps prepared only where renderer observation changes) | Retained Taffy layout solve and bounds |

A sixth, **derived** epoch — `nested_epoch` — is *not* stored: it is an FNV-1a
hash over nested-artboard draw commands and their children's `cache_epoch`,
computed on demand (`runtime_nested_paint_preparation_epoch`, `draw.rs:946`).

`prepared_epoch` is a roll-up renderer-observation counter; `cache_epoch` is
the coarse "anything changed" counter. Neither owns component work. Every retained sub-cache is a
`if cached.key != key { rebuild }` gate keyed on the matching epoch.

Draw ordering and clipping deliberately have no epoch authority. Generated
DrawRules/DrawTarget/Clipping callbacks publish root `DRAW_ORDER` or
`CLIPPING` dirt; the Artboard update consumes those bits exactly once and
mutates the retained Drawable links/proxies. `prepared_epoch` may invalidate a
late renderer cache after that owner-local mutation, but cannot request or
replace the mutation.

### 2.3 Dirt vs. epoch — when to use which

- Use **dirt** to schedule work *inside* `advance`/`update`: `add_dirt`
  (`artboard.rs:1295`) sets bits and cascades to `dependent_locals`;
  `update_components` clears `COMPONENTS` and walks dependents.
- Use an **epoch** to let `prepare`/`draw` *skip rebuilding a cross-frame cache*.
- `add_dirt` publishes work to the concrete owner and separately updates only
  the derived renderer observations affected by that work. **This separation
  is the fence.**

### 2.4 THE FENCE RULES

**A dirt bit does not blindly bump every epoch.** The crux is
`component_dirt_affects_path_epoch` (`artboard.rs:2678`), anchored to a named C++
function:

```rust
// C++ src/shapes/path.cpp::Path::update rebuilds geometry for path/nslicer dirt,
// and only for world-transform dirt when a deformer is present. Plain transform
// animation is applied at draw time and must NOT churn retained path storage.
!(dirt & (PATH | VERTICES | LAYOUT_STYLE | N_SLICER)).is_empty()
```

So `WORLD_TRANSFORM`/`TRANSFORM` dirt bumps only `prepared_epoch`, never
`path_epoch` — animated transforms move the shape without invalidating cached
geometry. A dedicated test enforces it
(`world_transform_dirt_invalidates_prepared_frame_without_rebuilding_paths`,
`artboard.rs:3219`).

The write-side gates are deliberately narrow and cite the C++ gate they mirror:

- `property_may_affect_prepared_frame` (`artboard.rs:2709`) — a deny-list of
  animation/state-machine/data-bind/keyframe types that return `false`.
  Special cases remain for `NestedArtboard` and `SolidColor`; unknown types
  default `true`. Shape/paint callback ownership is not encoded in this gate:
  concrete generated callbacks publish their dirt through `crate::shapes`.
- `property_affects_layout` (`artboard.rs:1228`) — per-type layout whitelist.

The invariant, stated as a rule:

> **Never bump an epoch that the audited C++ gate for that property would not
> touch. If a sibling setter bumps and yours does not — or vice versa — one of
> them is wrong.**

Generated property setters all route through this fence
(`set_bool_property`/`after_double_property_set`/`set_uint_property`,
`artboard.rs:605–738`): `mark_changed()` for `cache_epoch`, then the *gated*
`mark_prepared_changed_for_property`, `mark_layout_changed_for_property`, and a
whitelisted `mark_path_changed`. `view_model.rs` setters never bump epochs
directly — they resolve a data-bind path and delegate into these artboard
setters, so all invalidation flows through the single fence.

### 2.5 Cautionary case studies — the five drift bugs

The final adversarial audit of the original port found five bugs. **All
five are the same mistake:** an epoch/invalidation that diverges from the audited
C++ gate — the exact failure this section exists to prevent. Study them; do not
reintroduce their shape.

1. **Shallow collapse propagation** (item 21). A commit trusted each component's
   *local* collapsed flag but Rust collapse propagation was not full-subtree on
   two paths, unlike C++ `ContainerComponent::collapse`. Statically-inactive solo
   branches drew on a fresh instance. Goldens missed it because corpus solos are
   SM-driven (full-tree path) or shallow. *Lesson: a fast local check is only
   valid if the propagation feeding it is as deep as C++'s.*
2. **Missing `mark_mutated()` on three view-model setters** (item 22).
   `set_number_by_property_index`, `set_enum_…`, `set_artboard_…` mutated without
   the invalidation every sibling setter fires — the write never reached the
   bound artboard. *Lesson: if every sibling bumps and one does not, it is an
   accidental omission, not an optimization.*
3. **World-space gradients go stale under keyed transform animation** (item 23).
   `set_transform_property_with_key` never called `mark_changed` — the one gap in
   otherwise-complete `cache_epoch` coverage. World-space paints bake
   `shape_world` into shader endpoints; the shader kept pre-move endpoints.
4. **Stateful interpolator bindings never apply at `advance(0)`** (item 24). The
   SM apply phases skipped initialized stateful bindings when `elapsed == 0`, but
   C++ runs `updateDataBinds` unconditionally (only the *time step* is a no-op at
   0). *Lesson: `elapsed == 0` skips the advancer step, not the apply.*
5. **Fill rule replays an import-time snapshot** (item 25). Draw commands baked
   `fill_rule` at graph-build time; a runtime `Fill.fillRule` write bumped every
   epoch correctly and still rendered the load-time rule. C++ reads the live
   property every draw. *Lesson: no epoch bookkeeping can save a value you
   snapshotted at import instead of reading live at draw.*

The recurring pattern — "every sibling bumps this epoch, this one forgot" —
appears three times (bugs 2, 3, and the item-21 asymmetry). When you add a
setter, grep its siblings and match them exactly.

---

## 3. Cross-Language Semantic Traps

Release is `panic = "unwind"` (`Cargo.toml:56`) because luaur implements Luau's
protected-error boundary with `panic_any` / `catch_unwind`; using abort would
turn ordinary authored `pcall` errors into process termination. That exception
does **not** make panics an acceptable runtime control-flow mechanism: a panic
that escapes the protected scripting boundary can still terminate an embedder
at an FFI boundary. The importer accepts many degenerate-but-valid files; the
runtime must not assume more than the importer guaranteed.

### 3.1 Null-tolerant pointer flow → guarded `Option`, never `unwrap`

C++ threads `nullptr` through pointer flows and checks late. Port those to
`Option` and *keep the guard where C++ has it* — never `unwrap()`/`expect()` on
anything reachable from an imported file or a hostile C-ABI value. A full
semantic sweep during the original port confirmed the codebase is unusually
defensive here: the binary reader is fully `.get()`-based, and every suspect
`len()-N` / modulo site sits behind a faithful C++ guard port. Preserve that when
you add code.

### 3.2 Float comparison → `total_cmp`, never `partial_cmp().unwrap()`

There is **zero** `partial_cmp().unwrap()` in the tree, and sorts use
`f32::total_cmp` for a total, deterministic order across all bit patterns:

```rust
// crates/nuxie-runtime/src/draw.rs:13554
stops.sort_by(f32::total_cmp);          // gradient / nslicer stop sort
```

C++ sorts gradient stops with `operator<` (a partial order; NaN/±0 unspecified).
`total_cmp` trades exact-C++-order-on-degenerate-input for reproducibility. This
is deliberate.

### 3.3 Saturating casts vs C++ UB

`static_cast<int>` of an out-of-range/NaN/inf float is UB in C++; Rust's `as i32`
**saturates** (clamps, NaN→0). The project treats this as a *safer deliberate
divergence*. The only constructible true divergence found:

```rust
// crates/nuxie-runtime/src/animation.rs:801 — PingPong direction
let direction = (seconds / duration) as i32 % 2;   // duration==0 → inf as i32 saturates
```

Recorded policy: document the float→int
saturating-cast policy and add NaN/inf fixtures so the divergence surfaces
deliberately. When you port a float→int cast, know that Rust will not reproduce
C++ UB — usually a feature, occasionally a divergence to guard (e.g. add a
`duration == 0.0` guard). Byte-clamp sites round-then-saturate on purpose:
`(255.0 * opacity.clamp(0.0, 1.0)).round() as u8` (`draw.rs:11938`).

`AnimationReset` is another constructible site. Pinned C++ reinterprets each
color as signed `int`, serializes it through `float`, and converts the decoded
float back to `int`. Rust must preserve that signed-float round-trip wherever
the result is representable; for the narrow positive range that rounds to
2^31, project decision D2 binds Rust's saturating conversion instead of
attempting to emulate C++ undefined behavior
(`src/animation/animation_reset_factory.cpp:126-168`;
`src/animation/animation_reset.cpp:30-35,54-67`).

### 3.4 Integer overflow policy

Two profiles, one landed and one planned:

- **Production (landed):** `[profile.release] panic = "unwind"`
  (`Cargo.toml:56`) for luaur's protected scripting errors, with
  `overflow-checks` at its default (off) → wrapping in release. Intentional
  wrap for hashing/epochs uses explicit `wrapping_add`; non-scripting runtime
  code must still avoid reachable panics, and FFI entry points must not allow
  unwinds to escape.
- **Tests/fuzz (planned, not yet a committed profile):** a hardened profile with
  `overflow-checks = true`. **TODO:** confirm
  whether this profile has landed before relying on it.

At the parser/hostile-input boundary, use explicit `checked_*` and reject on
overflow (e.g. `bytecode.rs`, `nuxie-binary/src/lib.rs:12689`,
`draw.rs:13136` `point_count.checked_mul(2)`). Do not let a mutated file's length
field wrap into a small allocation.

### 3.5 `debug_assert` must not carry side effects

`debug_assert*` operands are pure reads only — the assert is a documentation /
early-signal guard, never load-bearing logic (it vanishes in release):

```rust
// crates/nuxie-runtime/src/draw.rs:7383
debug_assert_eq!(target.len(), bytes.len());   // pure .len() reads
target.copy_from_slice(bytes);                 // would panic anyway on mismatch
```

*(The rule is expressed structurally, not as a prose sentence; every
`debug_assert*` in the runtime reads pure values only. Keep it that way.)*

### 3.6 The equality early-out generated-setter pattern (why steady frames matter)

Every generated/bindable setter returns `bool` (changed?) and early-returns when
the value is unchanged:

```rust
// crates/nuxie-runtime/src/state_machine/bindables.rs:237
pub(crate) fn set_value(&mut self, value: f32) -> bool {
    if self.value == value { return false; }
    self.value = value;
    true
}
```

This mirrors C++'s generated `if (m_Field == value) return; ...; fieldChanged();`.
The `== value` guard is **load-bearing**: a data bind that re-writes the same
number every frame must produce *no* dirt and *no* recompute, or a static/steady
frame churns caches and (worse) can bump an epoch it shouldn't. When you add a
setter, thread the `-> bool` "did it actually change" signal to the caller
instead of dirtying unconditionally.

---

## 4. Float-Exactness Lore

The golden comparator uses a tight numeric epsilon (`1.3e-4`), so geometry math
must match C++ *rounding*, not just C++ *value*. Two runtimes that compute the
"same" transform two different ways diverge by ulps that fail the diff.

### 4.1 No reassociation, no fast-math

Never reorder a float expression, distribute a multiply, or enable fast-math for
performance. Translate the C++ arithmetic *in the C++ grouping*. The grouping is
part of the contract:

```rust
// crates/nuxie-runtime/src/components.rs:390 — Mat2D::mapPoints
// The grouping matters for cancellation-heavy local path composition.
if b == 0.0 && c == 0.0 { (a.mul_add(x, e), d.mul_add(y, f)) }
else { (a.mul_add(x, c.mul_add(y, e)), d.mul_add(y, b.mul_add(x, f))) }
```

### 4.2 Fused `scaleAndAdd` and the FMA asymmetry

C++ writes `a + b*scale` as separate multiply-then-add, but **clang's default
`-ffp-contract=on` fuses it into a single FMA in the geometry pipeline** (Rust
never contracts automatically). To match C++'s rounding you must reach for
`f32::mul_add` *at exactly the sites clang would fuse* — and *not* elsewhere:

```rust
// crates/nuxie-runtime/src/draw.rs:13840 — geometry path: FUSE (matches contracted C++)
// Mirrors C++ Vec2D::scaleAndAdd after compiler contraction; rounded midpoint
// pruning can depend on the one-ulp split this preserves.
(vector.0.mul_add(scale, point.0), vector.1.mul_add(scale, point.1))
```

```rust
// crates/nuxie-scripting/src/vm.rs:347 — script VM: do NOT fuse
Ok(LuaVector::new(a.x() + b.x() * scale, ...))   // C++ Lua binding runs through
                                                 // the interpreter, uncontracted
```

**The asymmetry:** fuse in the geometry pipeline, do not fuse in the script VM.
The C++ Lua binding (`src/lua/math/lua_vec2d.cpp`) evaluates through the
interpreter with no geometry-path contraction, so the Rust Luau binding must use
plain `+`/`*`.

`Mat2D::invert` and `Mat2D::multiply` have an important contraction asymmetry.
Clang contracts the determinant and inverse translation cross-product
subtractions. Matrix multiplication contracts each two-term dot product, but
adds the left-hand translation separately. Rust therefore uses `mul_add` for
the inverse cross products and the first two terms of each multiply column,
then a separate translation add. Local path composition uses that same
`multiply`; transform-shape heuristics can mask a missing contraction in
`invert`, but do not reflect any C++ branch. Scalar `transform_point` likewise
contracts its two linear products and adds translation separately, while
bulk-path `map_point` nests translation in the skew addend, matching their
distinct C++ call sites. Preserve the final-add operand order too: on arm64 it
controls which payload survives when both inputs are NaNs.

**Perf caveat:** closing the FMA gap globally
(bulk `mul_add`) changes float results and can flip exact files. Treat any new
`mul_add` as a per-site change requiring golden re-verification — never a bulk
pass.

### 4.3 Contour canonicalization vs HarfBuzz conventions

C++ `src/text/font_hb.cpp` records static `glyf` contours at the font's authored
start points. Skrifa's HarfBuzz-style path conversion *rotates* those start
points. To preserve C++ ordering, the port picks the conversion style by whether
the font is variable:

```rust
// crates/nuxie-runtime/src/text.rs:1098
let path_style = if style_font.axes().is_empty() {
    PathStyle::FreeType     // non-variable: preserve authored contour starts (C++ order)
} else {
    PathStyle::HarfBuzz     // variable: HarfBuzz path required
};
```

Residual outline float drift is covered by `tolerant` verification, but **glyph
contour *ordering* stays strict even under tolerant mode** —
ordering is ported behavior, not delegated-engine
drift. Zero-size glyph contours collapse to move/close pairs to match C++
`RawPath` (`text.rs:3851`).

---

## 5. Library Substitution Table

C++ delegates several subsystems to vendored C/C++ libraries; the Rust port uses
Rust-native equivalents. **The engine-swap decision rule:** *spec-defined
behavior may swap engines; implementation-defined behavior may not* — where a
faithful, upstream-conformance-verified port (HarfRust, luaur) counts as the
*same* engine. Each swappable subsystem sits behind a trait so the engine can be
changed without touching runtime code.

Image decoding is now wired for both renderer factories and the scripting
decode queue. Bidi and audio retain their separately tracked status below.

| Subsystem | Crate | Present? | Version | Trait seam |
|---|---|---|---|---|
| Layout | `taffy` (stock, CSS semantics) | **Yes** | =0.15.0 | `layout/layout_tree.rs` (one persistent tree per layout root) |
| Text shaping | `harfrust` + `skrifa`/`read-fonts` | **Yes** | harfrust 0.12, skrifa 0.44 | none (concrete in `text.rs`) |
| Bidi | `unicode-bidi` | No | — | — |
| Image decode | `nuxie-image-codec` (`png`/`jpeg-decoder`/`image-webp` + `moxcms`; ImageIO/CoreGraphics JPEG on macOS) | **Yes** | png 0.18, jpeg-decoder 0.3, image-webp 0.2.4, moxcms 0.8.1 | canonical `decode_image_rgba`; `Factory::decode_image`; `ScriptImageDecoder` (`lua_image_decode.rs`) |
| Audio | `cpal`/`rodio`/`kira` | No (schema enums only) | — | — |
| Scripting | `nuxie-luau-vm` (in-repo safe VM; the vendored luaur VM was deleted 2026-11-13, the luaur compiler crates remain the tooling compiler) | **Yes** (feat `luau`, default) | in-repo | `ScriptingVm`/`ScriptInstance`/`ScriptHost` in `nuxie-runtime/src/scripting.rs` |

**Per-library gotchas actually discovered:**

- **Taffy (layout) — deliberate divergence from upstream Rive.** Layout is
  *not* a parity target (Levi, 2026-10-14). Upstream Rive lays out with its
  own Yoga fork; Nuxie uses stock crates.io Taffy with CSS semantics. Both
  alternatives were rejected: the vendored Yoga-order Taffy fork (+3.5k lines,
  growing faster than Yoga itself) and a port of Rive's Yoga. Do not patch
  Taffy, or add solver-side workarounds, to recover Yoga's numbers.
  - *Authored model → CSS.* `layout/layout_style_applier.rs` maps Rive's
    authored values onto `taffy::Style` explicitly. `rive_default_style()`
    states the retained authored defaults that differ from CSS (column
    direction, `align-content: flex-start`, every node positioned so absolute
    children stay with their parent). Flex shrinking follows the browser.
    Levi decided (2026-10-16,
    [UNIV-4844](https://universe.basis.dev/issue/UNIV-4844)) that Hug and
    Fixed shrink with flex-shrink 1 and that items use the browser's
    automatic minimum: "aim to be more like a browser moving forward". On
    2026-10-17 ([UNIV-5012](https://universe.basis.dev/issue/UNIV-5012)) he
    decided that Fill does what CSS does, that box sizing follows the browser,
    and that files made in Rive are kept only to validate our system (these
    gates) and to import Rive documents as nested components. Hug, Fixed and
    Fill are therefore a load-time translation into CSS
    (`docs/CSS_LAYOUT.md`, section 2), for both LayoutComponent and
    LayoutParticipant. Hug and Fixed use grow 0, shrink 1 and an automatic
    basis on either main axis; Fixed dimensions supply the basis rather than
    disabling shrinking. Fill along the main axis is `flex: <fraction> 1 0%`,
    so siblings share the line by their fractions, whatever their content.
    As in Rive, only a Fill reads the authored flexBasis (the editor writes 0
    points on every style); points or percent replace its 0% basis.
    Flex items keep CSS `min-width: auto` and `min-height: auto`; authored
    minima still win, and Taffy caps the content minimum by specified sizes
    and maxima. This change implements that rule for Rive's leaves as
    follows. A non-reflowing leaf (a shape or drawing group, an image, an
    n-slice or a joystick) answers min-content with its natural size from
    authored geometry, never with a size layout wrote back through
    controlSize, and measures from that size, so repeated solves agree and
    widening restores the natural size, as for an SVG or image in a browser.
    A nested artboard uses its artboard's authored size. A LayoutComponent
    leaf that does not hug but holds such content answers min-content queries
    from it, so a Fixed or Fill box keeps that content's natural size as its
    automatic minimum. A shape that layout resizes (a parametric shape reached
    directly or through Solos) is the box's paint, not its content: it gives
    no automatic minimum, as a CSS background gives none. Every other
    request, and any text it holds, keeps upstream's unmeasured answer.
    Containers,
    including a mounted artboard's root, keep CSS auto
    minima, so a definite child size contributes its basis. Text whose
    overflow is Hidden, Clipped, Ellipsis, Fit or FitFontSize gets a zero
    automatic minimum, as CSS gives a box with hidden overflow. Only a leaf
    with a host that has no answer (text input, scripted layouts, a nested
    artboard without an instance), or a measured LayoutComponent leaf with any
    such child, keeps a zero automatic minimum. The retained tree
    caches each leaf's answer and refreshes it when its host changes,
    including when text changes fitting mode. Grid and stack items keep their
    existing CSS auto minima, and grid track contributions keep their prior
    fallback at any depth below the grid.
    Authored overflow maps to Taffy Visible, Hidden or Scroll. A ScrollConstraint
    is attached to content and its parent is the viewport; its direction makes
    the corresponding viewport axis scrollable. CSS computes the other visible
    axis to auto and clip to hidden. Taffy Scroll represents auto's layout
    behavior, with zero scrollbar width. Rive's draw clip alone maps to Clip,
    which retains the content minimum. A ScrollConstraint added at runtime or
    a changed scroll direction marks the viewport's style dirty, so its
    overflow follows. Rive still owns drawing and dispatch.
    Percentages use Taffy's native 0..1 representation. Direction inherits as
    in CSS. A layout root without an authored size fills its host's offer.
    Rive's sizing modes are CSS sizing keywords: a bounded hug is
    `fit-content`, `hugUnbounded` is `max-content`, Fill along the main axis
    has a 0% basis and across it is `align-self: stretch`, and an absolutely
    positioned hug stays `auto` (shrink-to-fit, or stretch between two
    insets). `justify-self` is a grid property in Rive and is left `auto` for
    flex children.
  - *CSS mode.* A `LayoutCssStyle` record (type 61000) on a LayoutComponent,
    artboard or participant host puts that box in CSS mode, specified in
    `docs/CSS_LAYOUT.md`. A fifth style pass
    (`LayoutStyleApplier::apply_css_style`, after Rive's four) builds the
    node's whole Taffy style from the record, with CSS initial values for the
    fields it leaves out; the layout fields of the box's LayoutComponentStyle
    are ignored, while its corner radii, layout animation settings and grid
    tracks still apply. A CSS box measures all its content as a hugging box
    does, and layout does not resize that content: an image keeps its natural
    size, as an `<img>` does, and a shape its authored geometry, as an `<svg>`
    with a width. Absolute boxes are hoisted to their containing block,
    and their published offset is made relative to their parent again. A
    CSS box clips at its padding box when its computed overflow is not
    visible, and its scroll range is Taffy's scrollable overflow. Its
    background, border, gradient and shadow records draw with CSS
    geometry (elliptical radii, physical corners, outer shadows outside the
    border box only, inset shadows inside the padding box); the feather
    strength equals the CSS blur radius, checked against Chrome pixels.
    A CSS box paints its children in CSS painting order rather than Rive's
    reverse file order, and hits follow that order; a `BoxPaint` record
    sizes the box's own paint without changing its layout.
    Files without the record never enter CSS mode.
  - *Persistent tree.* `layout/layout_tree.rs` keeps one Taffy tree per layout
    root; each LayoutComponent/LayoutParticipant (hosted artboards included)
    owns a stable node. Style appliers write the owner's style and queue its
    node; a solve copies only changed styles, reconciles only changed child
    lists, and lets Taffy's caches carry untouched subtrees. The queue lives
    outside the tree, so a measure callback that runs script mid-solve and
    dirties layout is picked up by the next solve. In debug builds,
    `NUXIE_LAYOUT_VERIFY=<file>` re-solves every root from scratch and appends
    each published layout that disagrees: incremental-state bugs, never CSS
    differences. Host intrinsic dirt also invalidates a child participant's
    measurement cache: a Text participant now follows text and typography
    changes, fixing a stale-width bug in the former ancestor-only walk.
    Text render-style rebuilds also invalidate the participant on PAINT dirt,
    as upstream does: paragraph spacing and Baseline origin can change height.
    A re-measure with unchanged glyph inputs reuses the cached shape, including
    its min-content probe, so ordinary paint frames do not reshape text.
  - *Measurement.* Text, images, scripted layouts and intrinsically sized
    leaves measure through Taffy's leaf measure function. For a definite
    inline offer without a known width and with an auto or sizing-keyword
    width, hosts that supply an intrinsic minimum
    answer with CSS fit-content:
    `min(max-content size, max(min-content size, stretch-fit size))`
    ([CSS Box Sizing 3](https://www.w3.org/TR/css-sizing-3/#fit-content-size)).
    The adapter measures max-content unbounded, derives min-content from
    that measurement's cached Rive shape, and chooses the inline size. When
    fallback-font shaping prevents Rive from retaining that cache, the minimum
    query shapes a temporary copy instead; only that uncached path pays for
    another shape. Block size is measured at exactly that width after resolving
    min/max widths to the content box, including padding, borders and box sizing. This is
    required even for Taffy's ContentSize basis pass; the intrinsic width
    returned to Taffy still ignores those limits for flex-basis arithmetic.
    AutoWidth text and every width-owning text participant, including
    authored AutoHeight and Fixed text, use the cached shape's word minimum.
    Normal and BreakWord use the longest unbreakable run; BreakAll uses cluster
    boundaries and NoWrap text keeps its whole line. A visible authored
    AutoHeight or Fixed text box whose width no participant owns answers with
    its authored width, like a CSS box with a specified width; its height is
    still Rive's measurement at that width. A known-width request keeps
    its existing measurement mode. A MinContent inline request without a known
    width first populates the cached shape, returns its true minimum and measures
    height at that width after resolving box limits. The initial measurement
    preserves the known cross size. Images use the smaller of their natural
    main size and the known cross size transferred through their natural aspect
    ratio, on either axis. Before the cross size is known, the natural size is
    still clamped through the aspect ratio by the opposite axis's minimum and
    maximum. Non-reflowing leaves and drawing groups answer with the natural
    size described above. Flex MinContent axes of hosts without an answer
    contribute zero; below a grid, at any depth, they keep their prior
    fallback. Exact and MaxContent requests keep their modes; max-content is
    still a flexible basis, not a promise that the box cannot shrink. This
    supplies the text, image and natural-size part of
    [UNIV-4893](https://universe.basis.dev/issue/UNIV-4893). The bodies of
    Text::measure and Text::measure_layout are unchanged.
  - *Rive-only Yoga extensions.* Virtualized-grid contributions
    (`YGNodeSetGridVirtualContributions`) are host-side Taffy-only grid items
    that size each unrealized track as its item would. Stock Taffy clamps a
    grid to 10,000 tracks per axis (CSS "overlarge grids"); Rive's Yoga
    accepted any `int32` line, so tracks past 10,000 are not represented.
  - *Gates.* Layout-caused golden, Silver and probe differences are classified
    as layout divergences with a reason per entry; everything else stays
    exact. Golden entries carry `layout-diverges:<reason>` with a pinned
    `divergence_signature` and separate full Rust stream SHA-256 pins for the
    ordinary and scripted lanes; Silver ids sit in `LAYOUT_DIVERGENCES`
    (`tools/silver-corpus/generate_manifest.py`) with a pinned first
    difference. Matrix probe differences live in
    `tests/support/css_layout_matrix.rs`, with the original C++ values, every
    changed scalar, a CSS reason per case and an exact first difference.
    Silver retains its historical 206 exact-ID obligations and numeric floor.
    `REVIEWED_LAYOUT_DIVERGENCES` explicitly records reviewed CSS replacements,
    retaining original C++ first values and a SHA-256 of each full Rust stream.
    A replacement must remain an executable runtime layout divergence, match
    its first difference and match every stream byte before it receives floor
    credit. Actual C++ equality is reported separately. Missing, unlisted,
    duplicate, unsupported or moved replacements fail. Direct Silver assertions
    read the same closed ledger and check the same complete stream. The
    runtime's wave B direct ports (`upstream_wave_b_expected_red.rs`) read it too.
    `stateful_component_image_test` now has a complete Silver image-mutation
    replay and is classified exact. Its wave B direct port uses the same pinned
    comparison and byte-length check; the former standalone divergence
    expectation was stale. The scroll
    streams include all threshold-drag frames. No baseline or epsilon changes.
    Quoted Golden reason strings support commas, so prose needs no punctuation
    workaround. A later change after an unchanged first difference fails too.
    Upstream layout/Yoga changes are product decisions, not mechanical
    translations (see `upstream-sync-map.md`, "Scope decisions").
  `TaffyTree::disable_rounding()` keeps unrounded results.
- **Skrifa (font outlines).** Its HarfBuzz conversion rotates contour start
  points — see 4.3. Missing Arabic fallback shaper for malformed fonts is a
  documented backlog gap (act only if a corpus file hits it). Legacy-kern is
  disabled for advances (`text.rs:916`) and custom line metrics reproduce
  HarfBuzz ascent/descent (`text.rs:927`).
- **Image decoding.** `nuxie-image-codec` is the single owner of PNG, JPEG, and
  WebP RGBA decode, ICC conversion, and alpha premultiplication used by the
  renderer, scripting, validation, and platform admission. The ordinary API
  enforces baseline encoded-size, dimension, and decoded-allocation ceilings;
  caller-owned `ImageAdmissionPolicy` may only tighten them. The separately
  named unbounded entry point exists only for pinned low-level scripting
  compatibility. On macOS, canonical JPEG decode uses ImageIO/CoreGraphics to
  preserve the C++ decoder strategy. `make renderer-decoder-oracle` retains the
  differential proof against the pinned C++ decoder; non-macOS JPEG remains a
  tolerance-based comparison because the portable decoder is not bit-identical.
- **luaur (scripting).** Since Phase 3 (2026-11-13,
  `docs/luau-safe-vm-plan.md`) the only VM is `crates/nuxie-luau-vm`; the
  vendored luaur VM and its binding crate were deleted
  (`docs/evidence/luau-safe-vm-phase3-deletion-2026-11-13.md`), and luaur's
  compiler crates (`luaur-ast`, `luaur-bytecode`, `luaur-compiler`,
  `luaur-common`) stay as the tooling compiler. What follows is the deleted
  VM's history. Pinned exactly `=0.1.8` (validated against upstream Luau
  commit 8f33df9); it is a faithful port, so scripted files target `exact`, not
  tolerant, and the C++ golden runner (built *with* scripting) is a third oracle
  for any drift. **Bytecode validation requirement (landed):**
  `ScriptVm::load_bytecode` (`vm.rs:154`) runs `validate_luau_bytecode` — a full
  structural bounds-check — *before* the unsafe `luau_load`, because the pinned
  luaur deserializer does unbounded pointer reads; a hostile `.riv` bytecode
  payload must be preflighted (this closes audit item 23's UNSOUND finding).
  **Sandbox order (landed):** install all Rive globals first, *then*
  `sandbox(true)` — Luau's `GETIMPORT` resolves globals at load time, so globals
  must exist before any bytecode loads (`vm.rs:112`). The seam traits are owned by
  `nuxie-runtime` and implemented by the optional `nuxie-scripting` crate (inverted
  so the runtime never depends on the VM). `mlua`+`luau` remains the untriggered
  fallback behind the same seam. **TODO:** the "iOS no-JIT" property is implicit
  in the pure-Rust interpreter choice; there is no explicit in-code note for it.

---

## 6. Verification Method

### 6.1 Golden-stream discipline

Correctness is one number: **`exact-segments`** from `make golden-compare` — the
sum of verified (file × sample) segments across `exact` corpus entries. The C++
runtime is the oracle; a Rust run must emit an identical render-call stream
(`save`/`restore`/`transform`/`clipPath`/`drawPath`/`drawImage`/… with full
verbs, points, and paint state). A slice is "done" when the file it targets is
byte/epsilon-identical, not when a behavior is "pinned."

`corpus.toml` carries a per-entry `verification` mode, as strict as the file's
content allows:

- **`exact`** (default) — byte/epsilon-identical. All fully-ported subsystems,
  plus scripting (same VM).
- **`tolerant(ε)`** — positions/pixels within ε. Only files exercising a swapped
  engine: Taffy layout, HarfRust-shaped text numeric drift, or lossy image
  decode. A file with no layout/text/images may not hide behind `tolerant`.
- **`structural`** — same call sequence/counts, values within tolerance; last
  resort, requires a Decision-log entry.

Rive-owned behavior (text layout, wrapping, draw suppression, call order, glyph
contour ordering) is *ported*, so it stays `exact` — it is not delegated-engine
drift.

There is a separate scripted lane: the C++ golden runner is built *with*
scripting (`make scripted-golden-runner` / `make scripted-golden-compare`) so
scripted files get real reference streams, and luaur-shaped drift surfaces as an
attributable stream diff against real Luau.

### 6.2 The escalation ladder (divergence protocol)

When a golden diff fails, localize before you theorize — **budget half a day per
divergence:**

1. First divergent render call (the harness reports it with context).
2. Binary-search the timeline.
3. Disable subtrees/objects to isolate the component.
4. Read the two implementations side by side at that site.
5. Only if still stuck after ~half a day: write **one** targeted `cpp-probe` pin
   for that behavior — then fix it or file it in the backlog with findings and
   take the next task. Never let one divergence consume a session.

The long tail is *discovered*, not enumerated: an unconsidered behavior either
shows up as a diff on a real file (fix it) or never manifests (ignore it).
Differential fuzzing (corpus files at randomized times/inputs/mutations through
both runtimes) finds the weird interleavings automatically.

### 6.3 The tripwire / fence culture

The failure mode is *you* — the first porting attempt spent 94% of its map
pinning data-binding edge cases while nothing rendered. Stop and return to the
work queue if any of these tripwires fire: three commits on one C++ behavior family with no
corpus file changing status; writing a doc that enumerates C++ cases or a test
for behavior no corpus file exercises; a commit message that cannot name a
milestone tag; extending the frozen contract suite; or `exact-segments`
unmoved in ~10 commits. Perfectionism about one behavior is scope failure, not
rigor — shipped-and-diffed beats proven-in-isolation.

---

## Appendix: Quick Reference for Translators

- Owning a new object → arena `Vec` + `local_id`, never `Rc`. (§1.1–1.2)
- Pointer field → `Option<usize>`/`Vec<usize>` index; `nullptr` → `Option`. (§1.2, §3.1)
- Closed variant set → `enum`+`match`; pluggable interface → `trait`. (§1.3)
- Per-frame vector → retained `Vec`, `clear()`+reuse, never realloc. (§1.4)
- New property → generated setter through the fence; grep siblings, match their
  epoch bumps exactly. (§1.5, §2.4, §2.5)
- Invalidation → mirror the named C++ gate; bump only what that gate touches. (§2.4)
- Float math → C++ grouping, no reassociation; `mul_add` only where clang fuses,
  and not in the script VM. (§4)
- Sort floats with `total_cmp`; never `partial_cmp().unwrap()`; never `unwrap`
  on file/ABI-reachable values (release aborts). (§3.1–3.2)
- Verify by golden stream, `exact` unless a swapped engine forces `tolerant`;
  localize divergences in half a day. (§6)

---

## §8 Architecture-Fidelity Rules (added for #B-6, 2026-07-21)

Behavioral gates cannot see design drift: the pre-rebuild data-binding
layer passed every golden and probe gate for months while being built on
polling and copies instead of C++'s retained identity and dependents. These
rules exist so a reviewer can cite the violated rule behind every finding.

- **AF-1 Retained identity.** Where C++ holds a pointer/`rcp` to a shared
  mutable object, Rust retains a shared handle (`Rc<RefCell<..>>` or arena
  id) to ONE object. Copying the value into a record and re-syncing later
  is a violation, regardless of test results.
- **AF-1 retained-cell corollary.** A C++ `ViewModelInstanceValue` is itself
  the retained, reference-counted property cell and dependency source; a
  `DataBind` keeps that same cell as `m_Source` rather than copying its payload
  (`include/rive/viewmodel/viewmodel_instance_value.hpp:34-71,88-97`,
  `src/viewmodel/viewmodel_instance_value.cpp:93-105`,
  `src/data_bind/data_bind.cpp:210-240`). The faithful Rust idiom is
  `RuntimeViewModelCell` shared identity plus
  `RuntimeOwnedViewModelHandle` graph identity
  (`crates/nuxie-runtime/src/view_model_cell.rs:400-450,482-530`,
  `crates/nuxie-runtime/src/view_model.rs:1781-1817,10390-10441`); source
  resolution returns the cell alongside any projected value
  (`crates/nuxie-runtime/src/artboard_data_bind.rs:1110-1150`). A copied scalar
  may be an application payload, but it must never replace the retained source
  cell used by binds, listeners, converters, or nested ViewModel links.
- **AF-2 Push, never reconstruct.** Where C++ registers a dependent or
  property observer, Rust registers a dependent (weak dirt-sink). Polling,
  generation counters, epoch comparisons, observed-value diffing, and
  rescan loops that exist to DISCOVER a change C++ would have been TOLD
  about are violations.
- **AF-2 weak-dirt-sink corollary.** C++ stores dependent pointers, registers
  them explicitly, cascades dirt synchronously, and unregisters them when the
  source is cleared (`include/rive/dependency_helper.hpp:19-60`,
  `src/viewmodel/viewmodel_instance_value.cpp:93-105`,
  `src/data_bind/data_bind.cpp:210-240`). Rust maps that lifetime asymmetry to a
  consumer-owned `RuntimeCellDirtSink`; the cell retains only its downgraded
  `RuntimeCellDependent`, and dead weak entries are discarded during dirt
  delivery (`crates/nuxie-runtime/src/view_model_cell.rs:108-220,482-530`). The
  source must not strongly own the bind/listener/converter, and a mutation must
  push dirt through this sink rather than wait for a generation poll or rescan.
- **AF-3 Poll only where C++ polls.** The inverse also binds: where C++
  itself indexes by time/id with no observer (keyed animation binary
  search, `resolve(objectId())`), a Rust loop/lookup is correct.
  Introducing an observer C++ doesn't have is also drift.
- **AF-4 One dirt model.** Direction/ordering state follows C++'s dirt
  bits + origin flags. Proliferating per-phase boolean latches to encode
  what C++ encodes in one bitset is a violation of representation even
  when the phase ORDER is correct.
- **AF-5 Import-time devirtualization is legitimate.** A field computed
  once at build (type discriminant, subscription flag, precomputed target
  kind) that C++ derives per frame via virtual dispatch or registry lookup
  is an accepted idiom — PROVIDED it is never mutated during the
  advance/update/bind cycle. The mutation-timing gate is the test.
- **AF-6 Deep copy is explicit.** `Clone` preserves C++ copy semantics
  (deep, with `copyViewModelInstance`-style dedupe preserving internal
  sharing topology). Sharing is only ever introduced through an explicit
  handle type.
- **AF-7 Own-by-value for unique ownership.** C++ `unique_ptr` vectors map
  to Rust `Vec<T>` by value. Reaching for `Rc` where C++ has unique
  ownership is drift in the other direction.
- **AF-8 No invented lifecycles.** Bind/unbind/teardown happen at the C++
  call sites. Adding refresh/rebind passes at points where C++ has none
  (facade-wide dirty bits, rebind-before-every-advance) is a violation
  even if idempotent.
- **AF-8 nested-container corollary.** A C++ object that is itself a
  `DataBindContainer` owns the DataBinds targeting it. In particular, a bind
  whose target is a `DataConverter` is subordinate to that converter; it is
  not an occurrence in the enclosing artboard's authored DataBind list
  (`data_bind.cpp:94-100`, `data_bind_container.cpp:86-112`). Rust may
  devirtualize the target kind, but must keep subordinate binds on their own
  source-path queue rather than assigning them an outer occurrence index.
- **AF-9 DataContext lookup is local-then-parent and occupant-typed.** C++
  tests each locally retained instance in order, accepts an instance only when
  its actual `viewModelId` matches the authored path, and recurses to the parent
  only after every local attempt fails
  (`src/data_bind/data_context.cpp:265-297,397-418`; instance lookup follows the
  same rule at `src/data_bind/data_context.cpp:335-363,464-483`). Therefore a
  same-model local instance that lacks an intermediate or final property does
  **not** shadow a complete parent instance: resolution continues. Global slot
  keys control placement/replacement only; the occupant's actual ViewModel
  identity controls lookup (`include/rive/data_bind/data_context.hpp:37-61,
  105-112`). The faithful Rust path is `RuntimeOwnedDataContext::resolve` plus
  `resolved_property_path`/`resolved_property_path_with_manifest`
  (`crates/nuxie-runtime/src/artboard_data_bind.rs:807-964,1035-1079`), with the
  occupant identity check in
  `RuntimeOwnedViewModelContextPathStorage::from_context_source_path`
  (`crates/nuxie-runtime/src/artboard_data_bind.rs:2561-2572`). Candidate-vector
  precedence, slot-key path rewriting, or stopping at a partial same-model
  match is architecture drift even when a sampled value happens to agree.
- **AF-10 Foreign platform nullability is resolved at the binding boundary.**
  When a platform API has no pinned-C++ equivalent, its normative interface
  contract is the authority only for the narrow foreign binding. Nullable
  WebIDL results must recognize every absence representation the platform can
  actually fulfill before converting a present typed value. The translation
  stays at the existing platform adapter, preserves the surrounding success,
  concrete-error, and rejected-promise control flow, and must not invent
  product behavior, a fallback backend, or a second lifecycle. For WebGPU,
  `GPUDevice.popErrorScope()` returns `Promise<GPUError?>`; therefore a
  fulfilled JavaScript `null` is `None`, while a non-null `GpuError` continues
  through the typed error conversion. This is a local platform-binding
  translation, not evidence of a corresponding C++ renderer mechanism.

---

## §9 Renderer-Feed Translation Rules

These rules governed the move from scene-level prepared replay to the pinned
C++ runtime's live traversal, and still bind any work on the renderer feed.
Renderer pixels, ordinary goldens, and scripted goldens referee every merge.

- **RF-1 Traverse retained object topology live.** C++ constructs and relinks
  `Artboard::m_FirstDrawable`/`Drawable::{prev,next}` under draw-order dirt, then
  walks that linked object graph on every `drawInternal`
  (`src/artboard.cpp:429-840,1159-1169,1652-1698`,
  `include/rive/drawable.hpp:27-31,75-78`). Rust stores equivalent object ids or
  handles and follows them per frame. A prepared frame, sorted replay array, or
  retained scene command stream is not an equivalent implementation.
- **RF-2 Retain resources at the C++ owner.** An embedded or uniquely owned C++
  resource stays with its corresponding Rust object: `Shape` owns its
  `PathComposer`, paths own their live geometry, paints own render paint, and
  assets own render images. Do not move those resources into an artboard- or
  facade-level cache. Conversely, non-owning C++ pointers become ids/handles,
  not cloned resources (`include/rive/shapes/shape.hpp:18-26`).
- **RF-3 Preserve live virtual-dispatch boundaries.** Closed C++ drawable
  subclasses may become enum dispatch, but `willDraw`, `draw`, `isHidden`,
  `isClipStart`, `isClipEnd`, and `emptyClipCount` must be evaluated on the live
  object at the same traversal site and in the same order. Import-time type
  devirtualization may choose the match arm; it may not snapshot a mutable
  return value (`include/rive/drawable.hpp:42-68`).
- **RF-4 Port lazy clipping as one ordered state machine.** Preserve the exact
  `emptyClips` update, `willDraw` guard, clip-start push, adjacent clip-end pop,
  pending-clip flush, and drawable draw order from
  `Artboard::drawInternal` (`src/artboard.cpp:1652-1698`). Do not precompute clip
  commands, split the logic across phases, or emit save/clip/restore for a clip
  pair that C++ elides because no drawable occurs between it.
- **RF-5 Read mutable render state at draw time.** Hidden/collapsed state,
  opacity, visibility, fill/path selection, world transform, clip counts, and
  other mutable properties are live reads. Epoch-correct invalidation cannot
  make an import-time or prepared-frame snapshot faithful
  (`src/drawable.cpp:41`, `src/shapes/shape.cpp:123-147,309`).
- **RF-6 Keep save/restore ownership and predicates local.** Artboard save is
  exactly `clip() || m_FrameOrigin`, with one balanced restore. Shape paint save
  intent is exactly `m_needsSaveOperation || m_ShapePaints.size() > 1` and is
  passed to each visible paint draw (`src/artboard.cpp:1620-1640,1699-1702`,
  `src/shapes/shape.cpp:123-147`). Do not infer a broader scene-wide save policy.
- **RF-7 Preserve transform side, multiplication order, and path space.** A
  local `Shape` path composes `transform * worldTransform`; a world path uses
  `transform` directly. Raw-path null transforms and hit-test transforms follow
  their separate C++ branches (`src/shapes/shape.cpp:90-121,171-218`). Reusing
  one normalized transform formula across those sites is drift.
- **RF-8 Translate every skip/continue guard in source order.** Examples include
  hidden/collapsed drawables, zero render opacity, invisible paint, null
  `pickPath`, translucent hit-test paint, and collapsed child paths. Combining
  predicates is allowed only when it preserves short-circuit evaluation and
  every intervening side effect (`src/shapes/shape.cpp:123-147,161-218,309-317`).
- **RF-9 Separate retained object state from traversal scratch.** C++'s
  `m_PathComposer`, `m_Paths`, and shape-paint resources cross frames; the local
  `pendingClipOperations` vector and `emptyClips` counter in `drawInternal` do
  not. Rust may reuse allocation privately, but must not turn per-call scratch
  into a scene representation or give it independent invalidation/ownership.
- **RF-10 Preserve construction-only work as construction-only.** Dependency
  wiring, deformer discovery, path-list membership, and the current non-animated
  blend-mode propagation happen at the corresponding C++ add/build hooks
  (`src/shapes/shape.cpp:20-25,264-307`). Do not refresh them every frame; if an
  upstream property becomes animated, port its new C++ dirt/update site rather
  than inventing a scan.
- **RF-11 Preserve frame-entry side effects.** `Artboard::draw` increments the
  frame id and draws canvases before `drawInternal`; `drawInternal` clears
  `m_didChange` before the opacity early return (`src/artboard.cpp:1606-1618`).
  A facade or renderer adapter must not reorder or omit those effects when it
  switches from prepared replay to live traversal.
- **RF-12 Cut over only when the reachable family is complete.** No scene-cache
  deletion occurs until every drawable kind reachable from the live artboard
  walk has a faithful dispatch arm and the 1,468-row pixel corpus is exact.
  RD-C1/RD-C2 must first remove the temporary command-materialization seam and
  report the second measured checkpoint; RD-C7 owns scene-cache deletion.

### Case study: dual-translation stress test (2026-07-22)

On 2026-07-22, two independent disposable translations of
`src/drawable.cpp`, `src/shapes/shape.cpp`, and
`src/artboard.cpp:1606-1698` were compared: one followed this rulebook
strictly; one approached the same slice as a senior Rust engineer without the
rulebook. Neither translation was retained as implementation. Every
disagreement is resolved below and is binding on RD-C1/RD-C2.

- **RF-13 A cached sorted vector is not the live-list port.** The senior
  translation treated `Arc<Vec<SortedDrawableNode>>` keyed by
  a cached draw-order revision as equivalent to C++'s list. The strict translation kept
  `firstDrawable` plus `prev`/`next` ids on retained drawable objects, including
  synthetic clip/layout proxies. RD uses the strict form: imported graph order
  may seed construction, but the runtime representation being traversed is the
  relinked object list. Its direction is literal: start at `m_FirstDrawable`
  and advance through `prev` (`src/artboard.cpp:1652-1654`); do not infer a
  different direction from the field names.
- **RF-14 Backend-specific storage does not change logical ownership.** The
  senior translation left `RenderPath`/`RenderPaint` in centralized
  `RuntimeRenderPathCache`/`RuntimeRenderPaintCache`; the strict translation
  placed them with the owning PathComposer/ShapePaintPath/ShapePaint. C++
  ownership wins. Rust may use a backend-specific dense sidecar when trait
  objects cannot live in cloneable CPU state, but each slot must be one-to-one
  with, created for, invalidated by, cloned/recreated with, and dropped with its
  owning runtime object. A key-addressed artboard/facade cache with an
  independent lifetime or scene epoch is still a scene cache and is deleted.
- **RF-15 `m_FrameOrigin` is live artboard state, not a draw option.** The
  senior translation proposed deriving it from the current
  `apply_origin_transform` argument; the strict translation retained the C++
  field. Port the field and its setter. It defaults true, is copied with an
  artboard instance, and nested/scripted/component-list callers set it false
  (`include/rive/artboard.hpp:105,554,611-617`,
  `src/nested_artboard.cpp:120`, `src/scripted/scripted_object.cpp:52`,
  `src/artboard_component_list.cpp:1481`). A facade argument may set that live
  state at the corresponding C++ call site; it may not become a second source
  of truth.
- **RF-16 Validate structural cycles once; do not invent per-frame guards.**
  The senior translation added visited sets to parent and proxy walks; the
  strict translation preserved the C++ loops. If Rust can import a parent or
  proxy cycle that the C++ construction contract rejects, close that importer
  or build-time validation gap. Do not allocate a visited set or silently
  return a different result on every draw/hit test unless the pinned C++ site
  has that guard.
- **RF-17 Port object-local invalidation representation exactly.** The senior
  translation replaced `DrawableFlag::WorldBoundsClean` and
  `Shape::m_WorldLength == -1` with epoch-keyed cache entries. The strict
  translation kept the flag and sentinel. Keep the C++ representation and
  invalidation call sites (`include/rive/shapes/shape.hpp:21-24,52-72`,
  `src/shapes/shape.cpp:55-88`). Do not introduce an epoch merely because the
  old scene replay already has one.
- **RF-18 Do not clone topology vectors to satisfy the borrow checker.** One
  disposable translation cloned path/paint id vectors before live loops; the
  other used borrowed topology. C++ iterates retained vectors in place. Rust
  must split graph/object/resource borrows, use stable ids, or use index-based
  loops so drawing does not copy `path_locals`, `paint_locals`, clipping ids, or
  drawable order each frame.
- **RF-19 Preserve renderer stack balance across Rust errors.** C++ draw
  methods in this slice are infallible; a direct translation therefore has no
  exit between `save` and `restore`. If a Rust engine substitution or lazy
  factory call remains fallible, complete it before emitting renderer side
  effects where possible. Otherwise use a scope guard/finally-shaped helper
  that restores on every `Result` path. A `?` that can leave a saved or clipped
  renderer state active is never a faithful port.
- **RF-20 Preserve C++ integer narrowing and later mutation.**
  `Drawable::onAddedDirty` casts the stored `uint32_t` through
  `BlendMode : unsigned char` before validation
  (`include/rive/generated/drawable_base.hpp:35-52`,
  `include/rive/shapes/paint/blend_mode.hpp:5`, `src/drawable.cpp:17-39`). Rust
  must validate the narrowed `u8`. It may retain a typed value only if every
  later generated/property write updates that value; otherwise narrow the live
  property at each C++ read site. Import-time normalization that snapshots a
  mutable property, or later matching the original `u32`, disagrees with C++.
  Import validation may reject early too, but it does not replace the
  `onAddedDirty` hook after `Super::onAddedDirty`; that order is observable to
  programmatically constructed objects.
- **RF-21 Trailing pending clip starts are discarded, not asserted away.** The
  senior translation allowed `debug_assert!(pending.is_empty())` if validation
  promised balance; the strict translation followed C++ and simply dropped
  the local vector at return. The pinned traversal states no balance invariant,
  and deliberately elides clip ranges with no later drawable. Do not add an
  assertion or import rejection solely because pending starts remain after the
  walk (`src/artboard.cpp:1660-1698`).
- **RF-22 Private helper devirtualization is allowed only with exact state.**
  The strict translation mirrored `ComputeBoundsCommandPath`; the senior
  translation proposed operating directly on a temporary `RawPath`. Either
  representation is acceptable because the helper is closed and local, but it
  must preserve the expansion sentinel, per-path rewind, collapsed-only skip,
  command order, and `pathTransform * suppliedTransform` multiplication
  (`src/shapes/shape.cpp:315-392`). It must not reuse a generic filtered-path
  iterator: length, emptiness, HiFi hit testing, paint hit testing, and bounds
  intentionally apply different hidden/collapsed filters.
- **RF-23 Mutable flags never belong in immutable topology.** The senior
  translation's proposed topology record included `authored_hidden`; the strict
  translation read `drawableFlags()` live. Hidden, opaque, blend mode, save
  need, and any other property with a generated setter live in instance/object
  state. Immutable topology may keep only identity and type discrimination.
  Import-time devirtualization does not authorize copying a mutable payload.
- **RF-24 Ordered memberships live on their C++ owner.** The senior translation
  left shape path/paint membership in immutable `ArtboardGraph`; the strict
  translation put the ordered non-owning ids on the retained `RuntimeShape`.
  Use the strict form. Graph nodes may seed `Shape::m_Paths`,
  `ShapePaintContainer` membership, `Drawable::m_ClippingShapes`, and proxy
  objects during construction, but the live object's vectors are the runtime
  source of truth. Append-only construction data may be frozen after build; it
  is still owned and traversed through that object, not rediscovered by a graph
  scan (`src/shapes/shape.cpp:20-25`, `src/drawable.cpp:36-39`).
- **RF-25 Preserve nullable/self/other pointer flow.** The strict translation
  made a proxy target required; the senior translation exposed
  `Option<local_id>`. Construction may make a specific proxy target non-null,
  but the generic `Drawable::hittableComponent` contract still has three
  outcomes: self and null both fall through to base component hit testing;
  another drawable delegates with both booleans unchanged
  (`src/drawable.cpp:58-77`). Do not collapse null into a panic, and do not make
  it skip the base call.
- **RF-26 Scratch allocation reuse has no semantic owner.** One translation
  allocated `pendingClipOperations` per call; the other cleared a vector stored
  in the old render-path cache. Reusing the allocation is allowed, but move it
  to a draw-context/artboard scratch slot that is cleared at entry and carries
  no cache key, epoch, or cross-frame content. The scene cache does not survive
  merely because it owns a useful `Vec` allocation.

### C++ runtime drawing ownership closure

The 2026-07-23 member-level stress test repeated the translation exercise for
`ShapePaintPath`, `ShapePaint`, and `Shape`, including headers, synthetic
runtime objects, and the complete construct/update/draw/clone/drop lifecycle.
The file-level rules above were necessary but not sufficient: a whole file
could look ported while one member still had a facade owner or draw-time update.
The following rules are binding for the C++ runtime drawing port. The renderer
backend below `Renderer`/`RenderFactory` is outside this work.

- **RF-27 Close ownership member by member, not file by file.** Every
  state-bearing C++ member and non-owning relationship gets one Rust owner and
  one recorded construct/update/draw/clone/drop lifecycle. Embedded values stay
  embedded in the corresponding runtime owner; raw non-owning pointers become
  stable typed ids whose ordered vector remains on that owner. Imported graph
  records may seed construction but are not the live object. A command-shaped
  snapshot that contains selected path, paint state, visibility, transform, or
  other fields copied from several C++ objects is not a port of any one of
  those objects (`include/rive/shapes/shape.hpp:18-28`,
  `include/rive/shapes/shape_paint_container.hpp:17-28`,
  `include/rive/shapes/paint/shape_paint.hpp:20-27`).
- **RF-28 Factory-late allocation may delay only the backend object.** C++ can
  reach `Artboard::factory()` during initialization; Rust sometimes first
  receives `RenderFactory` at a later host boundary. That difference may leave
  one empty backend slot on the correct runtime owner. It may not delay CPU
  memberships, dependency wiring, dirt propagation, path composition, effect
  evaluation, visibility, transform settlement, or paint-state updates. On
  first factory access, materialize the owner-local backend object and apply
  already-settled state once. After that, draw may perform only the same lazy
  check C++ performs, such as `ShapePaintPath::renderPath`
  (`src/shapes/paint/shape_paint.cpp:50-58`,
  `src/shapes/paint/shape_paint_path.cpp:58-75`).
- **RF-29 Derived drawing work belongs to the C++ dependency/update node.**
  Runtime-only C++ Components such as `PathComposer` remain explicit nodes in
  the Rust dependency order even when they have no authored Core object.
  Their update methods compose paths, run effects, propagate opacity, and
  mutate owned renderer resources under the same dirt and in the same order.
  A `draw` method must not call `ensure_*`, reconstruct paint/effect state,
  query a graph to refresh inherited values, or compensate for an omitted
  synthetic update node (`src/shapes/path_composer.cpp:19-117`,
  `src/shapes/paint/shape_paint.cpp:30-47`,
  `src/shapes/shape.cpp:54-62,137-159`). Build the synthetic node's reverse
  dependency topology once and retain it with the owning occurrence; do not
  rediscover dependents during update or draw. Preserve C++ `onDirty`
  translation as part of the node contract: upstream world-transform,
  slicer, or source-path dirt becomes the exact `Path`/`NSlicer` dirt that
  `PathComposer` consumes, and a settled composer then propagates that dirt
  to its retained dependents in dependency order. Storing an inert upstream
  bit or compensating with a draw-time graph walk is not equivalent
  (`src/shapes/path.cpp:328-350`, `src/shapes/shape.cpp:99-108`,
  `src/shapes/clipping_shape.cpp:140-173`).
- **RF-30 A physical sidecar must have the logical owner's identity and
  lifetime.** Non-cloneable backend trait objects may live in a typed physical
  table rather than inline in a cloneable Rust struct, but the slot is created
  for one exact runtime occurrence, reached through that owner, recreated empty
  on clone/remount, and dropped with it. It has no global-object-id ownership,
  scene key, epoch, facade lifetime, or configured-bit repair vector.
  `ShapePaintPath::m_renderPath`, `ShapePaint::m_RenderPaint`, and
  `ImageAsset::m_RenderImage` are the reference ownership shapes
  (`include/rive/shapes/shape_paint_path.hpp:78-84`,
  `include/rive/shapes/paint/shape_paint.hpp:24-27`,
  `include/rive/assets/image_asset.hpp:16-31`).
- **RF-31 Replace one complete owner lifecycle and delete its old path in the
  same batch.** A batch is construct, membership/dependencies, update/dirt,
  draw, clone, and drop for one coupled owner family. It does not land while
  the old scene-cache/replay owner still serves that family, even if another
  family temporarily keeps the cache type alive. Public compatibility handles
  may forward to occurrence-owned state during migration; they may not own a
  second resource graph. This makes partial cutovers mechanically rejectable
  rather than relying on a later cleanup promise.
- **RF-32 Split legitimate query state from scene replay.** Geometry, bounds,
  hit testing, semantic text, intrinsic image dimensions, and layout queries
  are real non-render consumers and survive. They do not justify embedding
  `RuntimeRenderPathCache`, a prepared frame, command stream, or renderer epoch.
  Object-local C++ query caches, including `Shape::m_WorldBounds` plus its
  clean flag and `Shape::m_WorldLength == -1`, stay on the corresponding
  runtime object; query-only scratch/state may remain opaque and instance-owned
  (`include/rive/shapes/shape.hpp:21-24,64-95`).
- **RF-33 File correspondence closes only after member correspondence.** A
  C++ file remains `pending` while any in-scope ownership-ledger row for one of
  its members is `pending` or `compensation`. Promotion to `faithful` requires
  zero open member rows, zero legacy ratchet hits for that family, and the
  orchestrator-verified gate run. A file-level note can summarize the proof;
  it cannot override it.
- **RF-34 Inherited and mutable object state has one live source.** A Shape
  reads its inherited world transform, opacity, save need, and generated
  properties from the live runtime component/drawable object at the C++ site.
  ShapePaint visibility, blend, fill rule, mutator state, and stroke values
  likewise remain on their actual runtime objects. Do not copy them into a
  paint owner/snapshot, combine an import-time boolean with a live value, or
  refresh them through a cache during draw. This resolves the stress-test
  disagreement over placing `world_transform` directly on `RuntimeShape`:
  C++ inheritance owns it, so the strict translation wins
  (`src/shapes/shape.cpp:137-159`,
  `src/shapes/paint/shape_paint.cpp:60-72`).
- **RF-35 Preserve effect paths per effect and PathProvider identity.** C++
  `StrokeEffect` owns an EffectPath for each non-owning `PathProvider` key;
  concrete EffectPaths own their own `ShapePaintPath`. Rust retains the same
  pair identity and partial invalidation order. One final effect-path snapshot
  on ShapePaint loses ownership, prevents exact clone/drop behavior, and can
  only rebuild the whole chain, so it is rejected
  (`include/rive/shapes/paint/stroke_effect.hpp:13-56`,
  `src/shapes/paint/shape_paint.cpp:30-47,193-211`).

## §10 Runtime Frame-Loop Translation Rules

The FL-1 stress test independently translated the same pinned
`Component`, `LinearAnimationInstance`, and `StateMachine` sources using (a)
the existing rulebook literally and (b) an unconstrained senior-Rust design.
The following rules resolve every disagreement from C++ ownership and
lifecycle. They apply to the complete runtime frame loop through the existing
`Renderer` / `RenderFactory` boundary.

- **FLR-1 Separate authored definitions from runtime occurrences.** A C++
  occurrence that retains `const T*` to an artboard-owned definition becomes a
  stable typed definition handle, not a cloned descriptor. The definition owns
  its authored children once; occurrences borrow it for their lifetime.
  Physical immutable sharing such as `Arc` is allowed only when there is still
  one logical definition owner and C++ clone behavior is unchanged. In
  particular, `LinearAnimationInstance::m_animation` is retained identity, and
  a `StateMachine` uniquely owns its layer/input/listener/data-bind vectors
  while runtime state-machine instances reference the completed definition
  (`include/rive/animation/linear_animation_instance.hpp:38-39,140-182`;
  `include/rive/animation/state_machine.hpp:19-29`).
  C++'s process-global empty `LinearAnimation` fallback is immutable and has no
  cross-Artboard observable identity. Rust's full animation definition type
  can retain single-threaded scripting handles and therefore cannot inhabit a
  safe process-global `Sync` static. Retain one `Arc`-owned empty definition
  per Artboard arena, share it across every unresolved AnimationState and
  BlendAnimation occurrence (and across Artboard snapshots), and preserve the
  generated C++ defaults exactly. This is owner-scoped storage adaptation, not
  permission to synthesize a fresh empty definition per occurrence or to drop
  an unresolved authored BlendAnimation
  (`src/animation/animation_state_instance.cpp:7-23`;
  `src/animation/blend_animation.cpp:9-38`;
  `include/rive/animation/blend_animation.hpp:9-18`).
- **FLR-2 A non-owning owner back-pointer may become explicit owner
  mediation, never hidden ownership.** A raw C++ pointer to the containing
  Artboard may be represented either by a stable typed id or by requiring the
  owning arena at every operation. The implicit form is valid only when the
  value cannot escape the owner and every callback, dirt notification, and
  teardown use still occurs at the C++ site. Do not introduce
  `Rc<RefCell<Artboard>>`, an unsafe self-reference, or a rediscovery lookup to
  avoid passing the owner. `Component::m_Artboard` and
  `Scene::m_artboardInstance` are the reference shapes
  (`include/rive/component.hpp:23-40`; `src/component.cpp:19-29`;
  `include/rive/scene.hpp:24-32,74-76`).
- **FLR-3 Model construction-only unset storage; do not manufacture zero.**
  When C++ leaves a scalar uninitialized and later construction writes it,
  Rust uses `Option`, typestate, or a separate builder representation until
  the write is proven. It may become a plain scalar only after that phase.
  `Component::m_GraphOrder` is unset until `Artboard::sortDependencies`
  assigns every component (`include/rive/component.hpp:26,54`;
  `src/artboard.cpp:846-855`). If an uninitialized value is observably
  readable before any guaranteed write, as `LinearAnimationInstance::m_didLoop`
  is before its first `advance`, neither arbitrary `false` nor emulated
  indeterminate storage is a faithful translation. Record a gap and stop for
  the project safety/API decision
  (`include/rive/animation/linear_animation_instance.hpp:97-100,150`;
  `src/animation/linear_animation_instance.cpp:17-30,193-198,356`).
  The project made that specific decision on 2026-07-25: safe Rust keeps the
  existing boolean API and initializes `LinearAnimationInstance::did_loop` to
  `false` before first advance. Record that one pre-advance value as an FLR-3
  binding adaptation, not as C++ behavior; every advance path remains a
  literal C++ translation. Do not generalize this decision to other unset
  fields, emulate indeterminate memory, or introduce a breaking `Option<bool>`
  API merely to model the C++ defect.
- **FLR-4 Publish accumulated dirt before any callback and recurse last.**
  Preserve the duplicate-bit early return, install the complete accumulated
  dirt value, invoke the object's `onDirty`, notify the dependency root, and
  only then recurse to dependents. Collapse is a distinct path: toggle only
  the collapsed bit, run the two callbacks, then notify registered
  collapsables. A broad invalidation helper may not reorder or combine these
  sequences (`src/component.cpp:32-54,76-95`).
- **FLR-5 Preserve nullable serialized slots and their indices.**
  `StateMachineImporter::readNullObject` appends a null input; Rust must
  represent that slot through import/validation rather than compacting the
  vector or shifting later input indices. Indexed lookup returns absent for
  either a null slot or an out-of-range index, and name lookup skips null
  slots. Before lifecycle traversal, validation must either resolve every
  required slot or return a structured import error; production code must not
  replace C++'s null dereference with `expect`/`unwrap`
  (`src/importers/state_machine_importer.cpp:35-40`;
  `src/animation/state_machine.cpp:16-68,102-121`).
- **FLR-6 Preserve unique collection ownership and insertion order.**
  `vector<unique_ptr<T>>` becomes one logical by-value owner in retained
  insertion order. Do not replace first-match lookup with a hash map, clone a
  collection per occurrence, or infer ownership from convenient immutable
  sharing. `StateMachine` owns layers, inputs, listeners, and data binds;
  scripted-object pointers are ordered non-owning references and may contain
  duplicates (`include/rive/animation/state_machine.hpp:19-45`;
  `src/animation/state_machine.cpp:82-165`).
- **FLR-7 Audit the complete C++ copy initializer and generated copy call.**
  Rust `Clone` copies exactly the bases and members named by C++, and
  default-constructs every omitted base/member. A
  `LinearAnimationInstance` copy keeps Scene association and playback scalars
  but starts with an empty `NestedEventNotifier`, scripted-interpolator cache,
  cloned-bind list, and keyframe-holder map. `StateMachineBase::clone` creates
  an empty `StateMachine` and copies only generated/base fields (currently the
  Animation name); it does not clone child collections. Never derive `Clone`
  across either aggregate
  (`src/animation/linear_animation_instance.cpp:32-44`;
  `src/generated/animation/state_machine_base.cpp:6-10`;
  `include/rive/generated/animation/animation_base.hpp:46-50`).
- **FLR-8 Teardown that mutates another owner is owner-mediated and ordered
  explicitly.** When a C++ destructor first unregisters children from an
  Artboard or another arena, the Rust owner invokes an explicit
  `dispose/remove` operation before dropping the value. Do not rely on an
  unsafe external pointer inside `Drop`. Then release fields in C++ order,
  using safe `Option::take`, `clear`, or nested owner types where ordinary Rust
  field order differs. A `LinearAnimationInstance` removes cloned artboard
  data binds before scripted clones and releases holders only after the
  state-machine owner removed targeting binds. A `StateMachine` destroys
  scripted-reference storage, data binds, listeners, inputs, then layers
  (`src/animation/linear_animation_instance.cpp:46-79`;
  `include/rive/animation/state_machine.hpp:19-24`;
  `src/animation/state_machine.cpp:12-14`).
- **FLR-9 Keep mutable generated enum storage in its serialized integer
  representation when C++ does.** `LinearAnimationInstance::m_loopValue` is an
  `int`, its setter accepts arbitrary integers, and only `loop()` casts at the
  read site. Rust therefore retains the raw integer/sentinel and performs the
  same cast when read; `Option<Loop>` is not equivalent
  (`include/rive/animation/linear_animation_instance.hpp:128-132,150-151`;
  `src/animation/linear_animation_instance.cpp:413-435`).
- **FLR-10 Literal source arithmetic and missing guards are semantic.** Port
  expression grouping, units, comparisons, and boundary predicates exactly,
  even when the expression looks dimensionally surprising. The pinned
  `LinearAnimationInstance::time(float)` multiplies `workStart` by `fps`
  before subtracting it from `value`. The advance loop has no Rust-invented
  `fps == 0` or `range != 0` early return. Such guards require an explicit,
  documented hostile-input adaptation; they cannot remain in a row claimed
  faithful (`src/animation/linear_animation_instance.cpp:187-358,360-381`).
- **FLR-11 Give non-Core runtime pointers typed owner-local occurrence ids.**
  Non-owning pointers to collapsable DataBinds, cloned bind registrations,
  nested listeners, keyframes, or bindable holders use separate typed id
  domains backed by the logical owner. Preserve insertion order, nullability,
  and pointer-key identity. Clone/remount allocates fresh occurrence identity
  and remaps every retained edge; copying a payload or reusing a source
  occurrence id is not equivalent
  (`include/rive/component.hpp:28,44`;
  `include/rive/animation/linear_animation_instance.hpp:153-182`;
  `include/rive/nested_animation.hpp:20-65`).
- **FLR-12 Lifecycle collection visitation is an explicit contract.**
  `StateMachine::onAddedDirty` and `onAddedClean` visit inputs, then layers,
  then listeners, returning the first non-Ok result. They do not visit data
  binds or scripted objects. Keep the separate loops and early returns; a
  generic combined iterator or parallel initialization changes observable
  failure and registration order
  (`src/animation/state_machine.cpp:16-68`).
- **FLR-13 Unique registration performs initial synchronization once.**
  `Component::addCollapsable` has set semantics but calls `collapse` exactly
  when the pointer is first inserted. Later collapse changes notify the
  retained registrations in insertion order. A set, deduplicated rebuild, or
  unconditional re-sync is not equivalent (`src/component.cpp:108-127`).
- **FLR-14 Preserve callback payload and timing even when parameters are
  unused.** `LinearAnimationInstance::reportEvent` deliberately ignores
  `secondsDelay`, forms an immediate one-event batch, and notifies retained
  listeners in order. Do not honor the unused delay or route it through a
  generalized event scheduler (`src/animation/linear_animation_instance.cpp:
  442-446`; `include/rive/nested_animation.hpp:50-60`).
- **FLR-15 Validation establishes typed runtime invariants without moving
  lifecycle work.** C++ may validate a pointer/type in one phase and later
  dereference it without a guard. Rust should preserve the validation site and
  represent the post-validation value as a typed id/reference. If the phases
  are not statically separated, repeat a fallible lookup and return a
  structured error; never panic on imported data. Do not move parenting,
  registration, or callbacks into validation merely to make the type
  convenient (`src/component.cpp:13-30`; §3.1).
- **FLR-16 Preserve source-file correspondence as part of ownership.** Each
  meaningful pinned C++ implementation file maps to a similarly named Rust
  file that owns the same class or narrowly coupled responsibility. A large
  parent module may declare modules, expose shared types, coordinate complete
  owner families, and re-export stable public APIs; it may not accumulate the
  bodies of unrelated C++ classes. When a port touches an owner currently
  buried in `artboard.rs`, `animation.rs`, `draw.rs`, or `state_machine.rs`,
  move that owner into its corresponding file before or alongside the semantic
  translation. Prefer a separate behavior-preserving move commit when it makes
  review clearer. Update both mechanical correspondence ledgers with the exact
  Rust path. Tiny generated helpers or code that the pinned C++ source itself
  keeps inseparable may remain shared, but the mapping must explain the
  exception in plain language. This rule is incremental: do not launch a
  whole-runtime file shuffle or delay the dependency-ready owner family.
- **FLR-17 Move shared-definition scratch to the occurrence, preserving its
  exact shape and read/write order.** Pinned C++ sometimes stores temporary
  evaluation state on an authored definition even though multiple runtime
  instances can share it. Safe Rust may move that scratch to the owning
  occurrence to remove the data race, but it must retain the exact serialized
  width, authored index order, reset/write sites, and second-pass read order;
  it may not allocate a replacement candidate collection on every call or
  change selection semantics. `StateTransition::evaluatedRandomWeight` is
  therefore one reusable `Vec<u32>` on `StateMachineLayerInstance`, indexed
  exactly like the retained transition vector
  (`src/animation/state_machine_instance.cpp:412-468`;
  `include/rive/animation/state_transition.hpp:38-43`).
- **FLR-18 Serialize process-global C runtime state instead of localizing it.**
  When pinned C++ deliberately uses one process-global C facility, safe Rust
  retains that global identity and call order behind synchronization; it does
  not create one generator per occurrence. `RandomProvider` remains one
  process-global `rand`/`srand` provider. On C-runtime targets
  `math/random/native.rs` calls platform `rand`/`srand` directly and seeds it
  from the platform standard library's actual `high_resolution_clock`
  source: Apple libc++ uses `CLOCK_MONOTONIC_RAW`; pinned Rive's default
  Linux clang build uses libstdc++, where `high_resolution_clock` aliases
  `system_clock`, so Linux uses `CLOCK_REALTIME`; Android/WASI and other
  Unix libc++ targets use `CLOCK_MONOTONIC`; and Windows mirrors libc++'s
  `QueryPerformanceCounter` integer conversion. Rust `SystemTime` and manual
  Unix-epoch arithmetic are forbidden because they silently select a
  different implementation on Apple. Supported operating systems guarantee
  those clocks; if the platform API nevertheless fails,
  Rust uses deterministic seed `1` instead of unwinding through an
  embedder/FFI boundary. `panic!`, `unwrap`, and `expect` are forbidden in the
  native adapter. The browser Rust
  target is `wasm32-unknown-unknown` and has no libc `rand` exports, while the
  pinned C++ build selects Emscripten 3.1.61. Therefore
  `math/random/wasm.rs` reproduces that pinned toolchain's process-global musl
  generator exactly (`seed = s - 1` at C `unsigned` width before widening,
  wrapping multiplier `6364136223846793005`, result `seed >> 33`, and
  `RAND_MAX = 0x7fffffff`) rather than substituting a JavaScript or Rust
  generator. Its ordinary seed mirrors Emscripten's
  `high_resolution_clock` path: `performance.now()` milliseconds multiplied
  by `1000` twice in the same left-associated order, rounded to nanoseconds,
  and narrowed to C++ `unsigned int`. The process-global
  deterministic-mode switch selects seed `1`; ordinary mode narrows a current
  nanosecond clock to C++'s `unsigned int` width. A mutex removes C++'s data
  races while retaining one serialized production stream and the same
  per-layer reseed boundary. C++ oracle processes are isolated, whereas Rust
  integration cases share one parallel test process, so the counted TESTING
  FIFO is a scoped, serialized, installing-thread harness adaptation: each
  differential retains the exact FIFO/call-count/exhausted-zero behavior, and
  dropping its guard cannot poison a later or concurrent test
  (`include/rive/math/random.hpp:13-51`; `src/math/random.cpp:8-15`;
  `src/animation/state_machine_instance.cpp:150-167,376,412-468`;
  `build/build_rive.sh:277-287`;
  [Emscripten 3.1.61 `rand.c`](https://github.com/emscripten-core/emscripten/blob/3.1.61/system/lib/libc/musl/src/prng/rand.c);
  [Emscripten 3.1.61 clock shim](https://github.com/emscripten-core/emscripten/blob/3.1.61/src/library_wasi.js#L145-L165)).
- **FLR-19 Determinize only order that C++ leaves unspecified.** When a C++
  lifecycle pass visits an `unordered_map`, Rust may use a stable order, but
  that order is an adaptation rather than authored-order behavior. Preserve
  the exact key identity, membership, one visit per key, and every phase
  barrier around the pass; never write a behavioral differential whose result
  depends on the C++ map's relative key order. State-machine ScriptedObjects
  are cloned from the authored vector, then stored by source-pointer identity.
  The live-context pass reaches every retained wrapper before the init pass
  starts, while relative order within each unordered-map pass is unspecified.
  Rust uses the authored-first unique definition order for deterministic
  visitation and keeps the context-install and init passes separate
  (`include/rive/animation/state_machine_instance.hpp:399-402`;
  `src/animation/state_machine_instance.cpp:2072-2082,2886-2913`).
The following preserved decision identifiers are defined locally now that the
superseded parity register is gone: **D3** is the approved Taffy/layout-engine
adaptation, **D16** is the pluggable Rust profiler-capture backend, **D17** is
the Symphonia/native-audio decoded-PCM and resampling adaptation, and **D18**
is the concrete Lua GPU platform adapter. Their exact ceilings are defined
below; the identifiers remain stable citations and do not imply a live ledger.

- **FLR-20 Declare support ceilings as decisions; never call them faithful.**
  A direct Rust owner can close a file-correspondence row even when the product
  intentionally stops below the complete pinned C++ surface, but only as
  `divergent-by-decision`. Approved named support ceilings are
  **layout-engine**, bound to D3, and **decoded-pcm-resampler**, bound to D17.
  A new ceiling requires an explicit,
  user-approved D-row before any manifest row may use
  `divergent-by-decision`.
  The supported portion must still live in its direct filename owner and cite
  the exact pinned and Rust anchors. A corpus absence (C1), latent backlog label
  (F13), or a passing golden alone is not a decision and cannot promote a row.
  Adding any ceiling behavior later reopens the corresponding D-row and
  requires ordinary owner-family closure under §0 steps 1–5 and FLR-16.
- **FLR-21 Profiler capture backend is an approved implementation ceiling.**
  The **profiler-capture-backend** ceiling is bound to D16 and the approved
  P1-m decomposition-question-4 decision. The pinned
  `src/profiler/profiler.cpp` MicroProfile wrapper is replaced by an open,
  pluggable pure-Rust `ProfileCapture` trait; Nuxie does not link MicroProfile
  or add C++ FFI. This ceiling is limited to the capture backend. The
  `RiveProfile` record layouts, stable string ids, capture lifecycle and frame
  delay/history behavior, version-2 BinaryWriter stream, and transition and
  listener hook semantics remain faithful port obligations under the direct
  `src/profiler/rive_profile.cpp` owner.
- **FLR-22 Audio decode/resampling is an approved implementation ceiling.**
  The **decoded-pcm-resampler** ceiling is bound to D17 and Levi's approved
  P2-f decomposition-question-5 decision (2026-08-01). Symphonia replaces
  miniaudio only for encoded WAV/MP3/FLAC decode, channel conversion, and
  resampling; Vorbis remains recognized but unwired. PCM bytes and individual
  samples are not equality-pinned, and resampled frame counts may differ by at
  most two frames. Frame-clock scheduling/clipping, lifecycle/completion,
  volume, levels, manual PCM pull, and per-artboard stop remain exact.

**Script-advance error lifecycle is ported, not a support ceiling.** Pinned C++
`ScriptedObject::scriptAdvance` converts a failed
`rive_lua_pcall_with_context` to `false`; `ScriptedDrawable` (also the
`ScriptedLayout` base) and `ScriptedPathEffect` clear their active bit before
the call and therefore stay parked (`src/scripted/scripted_object.cpp:178-203`;
`src/scripted/scripted_drawable.cpp:376-399`;
`src/scripted/scripted_path_effect.cpp:111-133`). Rust must preserve that owner
lifecycle for typed `ScriptError` too: surface the error as an additive host
signal, but do not automatically rearm, queue, or retry the owner. A later
authored wake may reactivate the exact slot through the ordinary C++-shaped
path.


## Named adaptation ceilings

- **lua-gpu-platform-adapter** (D18): Lua GPU objects execute through the
  selected concrete platform adapter via immutable submission snapshots;
  explicit `finish()` is required at script return; at most 16 external texture
  identities are retained. Browser uses wgpu/WebGPU. Apple continues to use
  wgpu until the native Metal adapter passes `METAL_PORTING.md` and UNIV-2092
  cuts over; after that cutover Apple uses native Metal and carries no wgpu
  dependency. Browser WebGPU validates exact immutable WGSL asynchronously
  before mounting Lua because its error scopes are promise-backed. Native Metal
  executes authenticated target-2 MSL with target-10 BindingMap reflection as
  specified by the Metal guide. Each later synchronous `Context::shader`
  lookup must still allocate a fresh occurrence and physical shader module,
  matching pinned C++ ownership. Never drop GPU-prefixed names, share the
  physical module across lookups, repair a native failure with a different
  shader target, or substitute CPU rendering. UNIV-1643/UNIV-2085 are the
  approved Apple replacement decision; browser scope is unchanged.

## Named item-bound host adaptations

These policies preserve a pinned C++ owner contract across a Rust host seam.
The behavioral inventory binds each discovered Rust item on the named surface
to the policy, its baseline owner, allowed call direction, forbidden effects,
and concrete evidence.

- **A1 retained-render-command-serialization:** retained render commands may be
  serialized for transport, but their payload and order remain authoritative.
- **A2 host-focus-bridge:** platform focus delivery may cross a host boundary;
  it must preserve focus notification and ordering semantics.
- **A3 external-data-converter-host:** host converter plumbing may adapt value
  transport without changing conversion order or data-bind dirt publication.
- **A4 authenticated-script-envelope:** import-time envelope authentication may
  devirtualize validation under AF-5; it may not change the script payload.
- **A5 script-host-command-bridge:** command transport is host-owned, while
  command order and payload remain pinned behavior.
- **A6 script-runtime-crate-boundary:** optional VM ownership may be inverted
  under AF-1, without changing script lifecycle or bypassing resource limits.
- **A7 validated-luau-bytecode:** bytecode is structurally validated before the
  unsafe loader, without changing its ownership contract.
- **A8 terminal-script-resource-limits:** terminal VM limit failures cannot be
  retried or allowed to continue traversal.

The editor missing-paint guard is a port correction, not an adaptation:
`editor` mirrors `WITH_RIVE_EDITOR` at pinned upstream
`de3e86090892b68072e7d4505e8d979386fc9a30`,
`src/shapes/paint/stroke.cpp:89-101`, returning before renderer invalidation
and superclass dirt changes. Default runtime builds retain the assertion.
This feature covers only that stroke invalidation guard, not the other upstream
`WITH_RIVE_EDITOR` sites; no shipped build enables it.

### Known gap: AutoHeight measured width in an exact slot

At `de3e86090892b68072e7d4505e8d979386fc9a30`, `src/text/text.cpp:1598-1601`
returns the stored width for AutoHeight. The C++ width probe records width 1
with an exact offer of 354 (heights 267.521576 without a width owner and
47.5215874 for fill/fixed participants). Rust main instead returns 354 at
`crates/nuxie-runtime/src/mechanical_port/source/text/text.rs:2210-2212`,
introduced by `9738049372`. The tests pin the observed C++ heights only.
This is a known parity gap, not an approved host adaptation or a decision to
keep the difference. Its disposition belongs to the audit in
[UNIV-3932](https://universe.basis.dev/issue/UNIV-3932) and compiler work in
[UNIV-3979](https://universe.basis.dev/issue/UNIV-3979). This branch does not
change `Text::measure`.

## Named renderer additions

These add drawing where pinned upstream draws nothing. Every input upstream
draws keeps its upstream path and pixels.

- **feathered-fill-any-rule** (R1,
  [UNIV-5018](https://universe.basis.dev/issue/UNIV-5018)): upstream
  `RiveRenderer::drawPath` (`renderer/src/rive_renderer.cpp`, "Don't draw
  feathered fills that aren't clockwise") returns for a feathered fill whose
  fill rule is not clockwise unless the frame sets `clockwiseFillOverride`.
  Clockwise-atomic frames set it; raster-ordering frames (every iOS device and
  the Apple-silicon macOS default) and MSAA frames do not, so one fill drew in
  one mode and vanished in the other. Nuxie draws such a fill as a
  clockwise-override frame does:
  `make_path_draw_from_source_with_clockwise_override` gives `PathDraw::Make`
  that override for the one draw, which selects the clockwise rule and flips a
  mostly counterclockwise path. Clockwise feathered fills, the only kind the
  Rive editor writes (every feathered fill in the `.riv` render fixtures and
  upstream GMs), are unchanged. `deferred::gm::feather_modes` pins this in both
  native Metal modes.

## Named renderer fixes

These change what upstream draws, for the inputs each entry names, because
upstream disagrees with itself across render modes. Every other input keeps its
upstream path and pixels.

- **opaque-flag-reads-the-scope**
  ([UNIV-5963](https://universe.basis.dev/issue/UNIV-5963)): upstream
  `PathDraw::PathDraw` (`renderer/src/draw.cpp`) sets `opaquePaint` from the
  paint's own color, then applies the `modulateOpacity` and `modulateColor`
  scope to what the paint emits. On a depth-stencil frame a scoped opaque paint
  therefore draws in the front-to-back prepass and hides what is beneath it, or
  with blending off (no pipeline dynamic state, or a stroke or even-odd fill)
  erases it. Nuxie's `make_path_draw_from_source_with_clockwise_override` sets
  the flag only when the alpha after the scope is still 255, so the paint draws
  as a translucent paint does. Pixels change only on depth-stencil frames, only
  under a scope that lowers the emitted alpha, and then match upstream's own
  raster-ordering and atomics output. This also reaches Rive-made scopes, whose
  MSAA pixels differ from upstream's (decisions 196 and 199).
  `mechanical_port::modulated_opaque_test`,
  `native_metal::pixel_stability_tests::a_scoped_opaque_paint_blends_on_a_depth_stencil_frame`,
  `native_vulkan::tests::a_scoped_opaque_paint_blends_on_an_msaa_frame` (ignored;
  it needs MoltenVK) and `deferred::gm::group_opacity_pixel::a_held_fade_*` pin
  this.
- **image-fades-once-under-a-scope**
  ([UNIV-5710](https://universe.basis.dev/issue/UNIV-5710)): upstream
  `RiveRenderer::drawImage` (`renderer/src/rive_renderer.cpp`) folds the
  `modulateOpacity` scope into `finalOpacity` on both of its branches, and its
  image-paint branch hands that to `drawPath`, which applies the scope again, so
  an image under a scope fades twice on every frame but an atomics one. Nuxie's
  image-paint branch hands the paint the draw's own opacity, clamped at 0, so the
  scope lands once. Pixels change only for an image under a scope on a non-atomics
  frame, and then match upstream's own atomics output.
  `deferred::gm::group_opacity_pixel::a_lone_picture_keeps_its_paints_at_half_and_under_a_scope`
  pins this.
- **image-rect-insets-each-axis**
  ([UNIV-5629](https://universe.basis.dev/issue/UNIV-5629),
  [UNIV-6021](https://universe.basis.dev/issue/UNIV-6021)): upstream's
  `ImageRectDraw` vertex shader (`renderer/src/shaders/atomic_draw.glsl`), which
  draws each `RiveRenderer::drawImage` on an atomics frame, moves its inner ring
  of vertices in to where coverage reaches 1 by the other axis's radius:
  `aaRadiusX` reads `MIT[1]` and `M[1]`, `aaRadiusY` reads `MIT[0]` and `M[0]`,
  while the same shader's outer ring reads each axis's own column. A W by H
  image with H > W therefore covers its first and last rows only 2W/(W+H), and a
  wide image its first and last columns, where raster ordering and MSAA, which
  draw the image as a rect path, cover them whole. Nuxie's shader reads each
  axis's own column. `tools/rive-runtime-patches/atomic-draw-image-rect-insets.patch`
  carries the fix: the shader generator applies it to its copy of the pinned
  sources, so `atomic_draw_image_rect.webgpu_vert.wgsl` and Vulkan's
  `atomic_draw_image_rect.vert.h` are built with it, and the backend shader
  authority script applies it to `atomic_draw.glsl`'s snapshot.
  `atomic_draw_glsl.rs`, which the Metal build minifies, carries the same two
  lines. Pixels change only on atomics frames, only for an image whose sides
  differ in device pixels, and then match upstream's own raster-ordering output.
  `deferred::gm::image_rect_edges` and
  `deferred::gm::group_opacity_pixel::a_*_screen_that_fades_as_one_picture_reads_one_fade_at_its_edges`
  pin this on Metal; no test draws it on WebGPU or Vulkan.
- **vulkan-buffer-of-no-bytes**
  ([UNIV-7146](https://universe.basis.dev/issue/UNIV-7146)): upstream's
  `RenderBufferVulkanImpl::onMap` (`renderer/src/vulkan/render_context_vulkan_impl.cpp`)
  acquires a buffer from its pool and returns `vkutil::Buffer::contents()`, and
  `onUnmap` flushes it. A buffer of no bytes has no Vulkan buffer behind it
  (`Buffer::init` makes none for size 0), so `contents()` trips its assert and
  the flush has no allocation. Upstream compiles the assert out of release
  builds; in this port it stopped the process, which is how a script that drew
  an image mesh with an empty `TriangleBuffer` took down a Vulkan host. Nuxie's
  `onMap` returns null and `onUnmap` does nothing for such a buffer, as the
  shared buffer handle already expects, and the mesh draw that names it is
  skipped at the flush for want of a current buffer, so it draws nothing, as
  on Metal, WebGPU and WebGL2. No picture changes.
  `native_vulkan::tests::an_image_mesh_with_no_triangles_draws_nothing_beside_one_that_draws`
  pins this wherever a Vulkan device loads.

## Named driver workarounds

These record different commands from upstream so a driver that breaks a rule
upstream relies on draws what upstream draws. On a driver that keeps the rule,
the pixels are upstream's.

- **depth-stencil-draws-set-cull-per-draw**
  ([UNIV-5966](https://universe.basis.dev/issue/UNIV-5966)): upstream Vulkan
  (`renderer/src/vulkan/draw_pipeline_vulkan.cpp`, `render_context_vulkan_impl.cpp`)
  makes cull dynamic only on the `stencilDynamic*` fill pipelines, whose passes
  call `vkCmdSetCullMode` and end on FRONT, and bakes every other pipeline's
  cull, relying on the next bind to apply it. The Android emulator's Vulkan
  (gfxstream over MoltenVK 1.4.0) keeps the FRONT for a baked cull other than
  NONE, so every MSAA stroke after a fill is culled but for slivers at its caps
  and joins. Upstream Metal (`render_context_metal_impl.mm`) sets cull before
  every depth-stencil draw. Nuxie's Vulkan does the same where a frame can set
  dynamic cull: on a depth-stencil frame with pipeline dynamic state, every
  other draw pipeline also lists `VK_DYNAMIC_STATE_CULL_MODE` and keeps its
  baked cull, and `PipelineBinder::bindDrawPipeline` sets that cull after every
  bind (`pipelineTakesCullFromDraw`). A frame that splits into logical flushes
  records the next flush's color ramp and tessellation passes into the same
  command buffer after those fills, and both bake BACK, so on a device with
  pipeline dynamic state they list `VK_DYNAMIC_STATE_CULL_MODE` too and take
  BACK after every bind (`bindResourceTexturePipeline`). The feather atlas
  pipelines bake NONE, which that driver honors, and keep upstream's state.
  Other interlock modes record what upstream records, but for those two BACK
  sets on such a device; devices without pipeline dynamic state record exactly
  what upstream records. `vulkan::msaa_strokes_cull_test` pins this on the
  stand-in driver against the spec's rule and the emulator's.

## Named additive host extensions

These extensions add host/editor integration without relaxing any mapped C++
owner. They are not support ceilings and must not alter baseline update, dirt,
advance, or draw behavior.

- **semantic-geometry-cache-authority** (X1):
  `SemanticGeometryRevision` is an opaque equality token for an editor cache.
  It may be returned only while every mounted graph family that can change
  settled visible semantic geometry publishes to the token; otherwise
  `try_semantic_geometry_revision()` fails closed. The token is observational:
  baseline runtime traversal remains authoritative, and no C++ update or draw
  may be skipped because of it. Visibility changes to an empty clipping shape
  are geometry-membership changes and therefore publish to X1.
- **scripted-global-occurrence-broadcast** (X2): the root host convenience API
  may walk retained nested-artboard and component-list occurrences that share
  one authored global id. Each changed occurrence delegates to the ordinary
  per-object setter, preserving pinned `ScriptedObject` Lua assignment and dirt
  semantics. Equality coalescing belongs only to the `_if_changed` host facade;
  the baseline `set_script_input_for_global` path always performs the authored
  write and schedules `ScriptUpdate` like C++.
- **direct-gpu-bytecode-input-projection** (X3):
  `GpuCanvasBytecodeProgram` may expose scalar setters for editor-driven direct
  execution. Their C-string truncation and float, unsigned-integer, boolean,
  and string projections must remain identical to the corresponding pinned
  `ScriptedObject` setters. This retained direct program is not a runtime
  Component, so the caller initiates the next draw and no component dirt is
  synthesized.

### Checked host semantic actions (X4)

`RuntimeStateMachineInstanceHandle::fire_semantic_action_checked` is an opt-in
host admission API in `host_semantics.rs`. It uses the same
`SemanticNode::is_action_eligible` and `SemanticData::supports_semantic_action`
checks as `nux_player_queue_semantic_action`: the node must belong to a live
semantic occurrence, its semantic ancestry must be enabled and visible, its
source must be visible (including opacity, collapse and clipping), and the
authored action must be supported. Once accepted, an action remains queued even
if eligibility changes before the next advance.

The original `fire_semantic_action`, command-server dispatch and native listener
delivery remain unchanged. A file run through those upstream APIs has the same
behavior as before. This is additional host policy, not a port correction:
upstream at recorded pin `6f3510dc`,
`src/animation/state_machine_instance.cpp:3761-3796` and
`src/semantic/semantic_data.cpp:550-572`, forwards to registered listeners without
this admission check. Host consumers must opt into the checked call.

Phones already used the C API admission policy before this addition. This Rust
entry point shares that policy; it does not change phone behavior. C API tests
pin NOT_FOUND for a disabled activation, no queued effect, then admission and
the authored effect after enabling. `tests/host_semantic_actions.rs` pins host
refusal, readmission, accepted queued messages, opacity refusal, and unchanged
raw dispatch on the same disabled file node. Tracking:
[UNIV-3928](https://universe.basis.dev/issue/UNIV-3928).

### Pointer-clock scroll velocity (X5)

`StateMachineInstance::set_pointer_scroll_clock(true)` is an opt-in, per
instance, that makes a ScrollConstraint's physics measure a drag's speed from
the time stamps the host passes with its pointer events, instead of the wall
clock at which the events arrive. It is for hosts that replay a drag on their
own clock, such as the editor's screenshot tool, which draws frames faster or
slower than real time and must settle a flick where a phone would. The
timestamped `pointer_down_at` and `pointer_up_at` carry the same clock as
`pointer_move`, and a nested artboard's or component list item's machine takes
its host's setting when a press reaches it.

A phone host opts in through the C interface with
`nux_player_trust_pointer_times(player)`, which turns the clock on for the
player's machine for its life. The page player then sends each press and
lift with its `timestamp_seconds`, as it sends each move, so a drag is timed
by when the finger moved and not by when the host stepped the event: moves
a host steps together in one frame fling as they would one frame each. A
player that is not told keeps the engine's clock and sends presses and lifts
without a time, as before. `crates/nux-capi/src/pointer_times_tests.rs` and
`pointer_clock_drag_settles_identically_bunched_or_one_move_a_frame` in
`tests/upstream_scroll_input.rs` pin it.

Off by default, so every other host keeps upstream's clock. At `ed330356`,
upstream corrects deterministic stamps to integer microseconds and uses a
steady clock for ordinary delivery. The Rust engine clock was already monotonic;
the deterministic conversion now follows that correction. The opt-in retains
its separate floating baseline per drag and its explicit event-time contract.
`clock_contract_tests` in `scroll_physics.rs` and
`pointer_clock_drag_settles_identically_despite_dispatch_delays` in
`tests/upstream_scroll_input.rs` pin it. Tracking:
[UNIV-4773](https://universe.basis.dev/issue/UNIV-4773).

### Host reveal and scroll of semantic regions (X6)

`nux_player_reveal_semantic_node` and `nux_player_scroll_region_by` are
Nuxie host calls keyed by a semantic capture, like
`nux_player_queue_semantic_action`. Each validates the capture first (a stale
capture is HANDLE_MISMATCH), checks the next render revision before moving
anything, and commits a render revision only when something moved.

A reveal admits a node by `SemanticNode::is_reveal_eligible`: the node must
belong to a live semantic occurrence and neither it nor an ancestor may be
hidden. Unlike an action it ignores the disabled flag and whether the source
is drawn (opacity, clipping), because a host reveals a node in order to show
it. Boundary nodes, which have no `SemanticData`, are refused. The walk is
upstream's `FocusData::scrollIntoView` and `scrollConstraintToShowBounds`
(`src/focus_data.cpp`), made `pub(crate)` and reporting whether any
scroller's effective offset changed; it starts from the node's
`SemanticData` and, unlike `FocusData::focused`, notifies no focus listener.
Upstream's arithmetic is kept, including adding each move to the effective
offset while measuring the node where it is drawn.

A region move adds the caller's delta, mapped by `logical_scroll_delta`, to
the effective offset, clamps it as `ScrollConstraint::scrollBy` does (without
the drag multiplier) and calls `scrollToPosition`
(`src/constraints/scrolling/scroll_constraint.cpp`).

Both host calls move each scroller through `host_scroll_to_position`, a
Nuxie wrapper around `scrollToPosition`. Upstream's
`ScrollPhysics::scrollToPosition` is an empty virtual and
`ClampedScrollPhysics` does not override it, so under clamped physics
upstream's call moves nothing, and so does upstream's focus reveal. The
wrapper notices that the physics is not animating to a target, stops it and
sets the offset at once, as `scrollToPosition` does with no physics. It does
the same on a static player, whose steps advance by no time, so an animated
move would never arrive there. `scrollToPosition` and focus reveal keep
upstream's behaviour. Tracking:
[UNIV-6334](https://universe.basis.dev/issue/UNIV-6334).
The capture keeps each region's constraint beside its view, at most 256.
Upstream's focus reveal, `requestSemanticFocus` and the wheel are unchanged.

### Atomic checked host replacements

`runtime_checked_value_write_batch` is an additive host API for one atomic
replacement of several values inside an existing policy operation, graph transaction
(`RuntimeOwnedViewModelGraphTransaction`, whose checkpoint can roll back every
batch write) and change capture. It resolves distinct input properties (including
paired markers), checks the complete candidate values against the installed
native rules, and applies all candidates or none. Ordinary file setters and
listener behavior do not enter this path.

A refusal returns the first rule in input order and installed table order, with
its native code and message. Each report names the entry that breaks its rule
when written alone over the values before the batch (else the first entry that
changes its value), so a deselect that only accompanies the breaking selections
is not named. A refusal blocks only the paired markers of entries its rules
refuse. Reports and group refusal metadata remain on the active operation;
earlier independent writes survive. Accepted replacements keep marking failures
as native reports and errors. Their journal rows are admitted as one prechecked
set straight after the replayed journal, then written through the properties
resolved during validation, so an accepted batch cannot stop part way;
subsequent dependency writes still use normal policy replay. Hosts settle
bindings, markers and groups and commit before publishing.

The public-boundary tests are in `host_viewmodel/checked_batch_tests.rs`, including
a three-item, at-most-one refusal that leaves every value unchanged.
Tracking: [UNIV-4125](https://universe.basis.dev/issue/UNIV-4125).

Scripts use three facade functions behind the `scripting` feature, so every
host shares their checks and error texts; only the first reaches the batch.
`script_checked_value_write_batch` runs a whole script batch: it reads a Luau
list of `{root, path, value}` tables (keys exactly 1..n, at most 4096, scalar
or absent values) before any write, requires the step's rule operation, runs
the batch and returns the applied flag and the first refusing rule's code.
While it reads, it adds each root, path and text to a running total and
raises once the total passes the batch's byte bound
(`RUNTIME_CHECKED_VALUE_BATCH_MAX_BYTES`, 8 MiB). Copying stops at the first
string that passes the bound, so a string shared by many writes is copied at
most once past it.
`script_list_property_values` reads one property from every item of a list in
order through the null-preserving item accessors, so a null item raises
instead of being skipped; its root, path and property share the same 8 MiB
bound. `script_checked_value_input` reads one scalar or nil as a checked write
candidate, for a host's single write and for each batch value. nux-capi
installs the first two as `setAll` and `listValues` beside `set`, which reads
its value with the third, in the configured command module, with the same
step context, and passes them the step's roots, policy and operation.
Tracking: [UNIV-4130](https://universe.basis.dev/issue/UNIV-4130).

A checked root is a `RuntimeCheckedValueRoot`: a root's name, or a view model a
script holds (`script_checked_value_root` reads either from Luau). A form
script on a page passes its own Screen, `context:viewModel()`, because the
page player's bound root is the page, not the Screen. The runtime
(`runtime_checked_value_root`) accepts a view model only when it is one of the
step's roots or is reached from one through view-model properties and list
items, sleeping Screens included. That is the graph whose changes the step
accepts and undoes: on a page, a change outside it when the step ends poisons
the player, and a single-Screen file saves its undo record for that graph only.
Any other view model, such as a loose `Data.Form.new()`, is not found, and
nothing is written. Single writes and list reads walk the roots until they find
the view model; a batch walks them once for all its view-model entries.
Tracking: [UNIV-5587](https://universe.basis.dev/issue/UNIV-5587).

## Live-move hooks in mirrored files

Live moves (`docs/live-moves.md`) touch these mirrored files. No upstream
function body changes behavior for a file without live-move records; every
reference is to upstream `0f4fa96f`.

- `artboard.rs`: the layout-pass counter, upstream's `TESTING` counter in
  `calculateLayout`, also compiles under `test-support`. `mark_layout_dirty`
  delegates to `mark_layout_dirty_with_host`, which with no borrowed host is
  upstream's `markLayoutDirty`; with one, it makes the same host calls on that
  already-borrowed host. In `origin_changed_with_host`, only the CSS-mode
  block (our CSS layer) passes the borrowed host on; the non-CSS part stays
  upstream's `originXChanged` (`src/artboard.cpp:3960-3971`).
  `layout_is_dirty` is a test-only accessor.
- `layout_component.rs`: `set_hosted_css_item_occurrence` (our CSS layer)
  rebuilds a unit's item style when it leaves a CSS carrier.
  `release_hosted_item_sizing_occurrence`, used only by transport, resets the
  width and height override caches and two parent flags to their construction
  defaults (`include/rive/layout_component.hpp:45,222`).
- `nested_artboard.rs`: `flush_pending_stateful_binding`, used only by
  transport, runs a host's scheduled stateful bind now, as upstream's
  `advanceComponent` does on the host's next advance
  (`src/nested_artboard.cpp:1105-1110`). Transport calls it on the departing
  slot before the unit leaves and on a slot whose mount it discards. With no
  instance, `bindStateful` only clears the schedule
  (`src/nested_artboard.cpp:181-187`). The flag, its scheduling sites and
  `bind_stateful` are unchanged.
- `nested_artboard_layout.rs`: `ArtboardHost::mark_hosting_layout_dirty`
  marks the mounted instance, as upstream marks `artboardInstance()`
  (`src/nested_artboard_layout.cpp:40-47`), reading its root from the
  referencer because the instance may be borrowed. A slot that a live move
  has vacated marks its layout placeholder; an unmounted host marks nothing.

## Rebuilding an instance's derived lists

Our layer (UNIV-7604). `Artboard::initialize_handle` does two jobs in one
pass: it attaches each object (`on_added_dirty`, `on_added_clean`,
`build_dependencies`) and it derives the lists the engine walks from the whole
tree. The second job is now its own code, which the first build and
`Artboard::rebuild_derived_lists` both run. The rebuild is upstream's editor
`finalizeBatch` (`include/rive/artboard.hpp:567-600`) in our engine: a live
instance whose tree changed derives its lists again once per batch. Nothing in
production calls it yet; an instance nobody rebuilds runs the same code and
gets the same lists as before.

What a rebuild derives, after clearing each first so nothing from before it
stays:

- the lists by kind: nested artboards, component lists and the hosts among
  them, joysticks with their dependents, the bitmap cache, advancing
  components and data context consumers;
- clipping shape and layer mask registrations, by the same code their
  `on_added_clean` uses (`register`), after every drawable, clip and mask
  forgets what it had;
- the draw list, with foreground swaps, flattened draw rules and layout
  proxies; the draw targets; the dependency order, always sorted in full;
- the component graph, which every member binds to in place of the old one.

It ends by marking components dirty and the draw order (with its CSS paint
order) to be sorted on the next advance.

What it never reruns, and why: an object's `on_added_dirty`, `on_added_clean`
and `build_dependencies`. They attach an object once. A second run duplicates
children, paints and runs, and asserts in skins, layout constraints, list
constraints, scroll constraints and `Shape::add_path_with_skin`. It never
replays the source's dependency recipe either: the replay's only guard is an
equal object count, which an edited tree can meet with a different shape. A
rebuilt instance's own recipe is unusable, so nothing replays from it.

A member whose dirt is shared with its type's hot cells (paths, path
composers, shape paints: `SharedDirt`) keeps its first graph binding in a
set-once cell, read as before. The hot cells hold the shared dirt by `Rc`, so a
rebuild cannot swap it: a later binding goes into a `RefCell` beside it and
sets a `rebound` flag. Each read and write checks the flag first, so an
instance that is never rebuilt pays one byte load and a predictable branch,
and only a rebuilt instance pays the borrow check.

The order list (`Artboard::object_order`) is the order of an instance's
objects apart from their ids. Loaded content has none: its order is its object
table. When an instance has one, the draw list walk, the draw rules walk and
the CSS paint tie-break (`apply_css_paint_order`) read it where they read table
position. `seed_object_order` fills it with the table's live objects in table
order; a batch of commands seats edited subtrees in it (below). Focus and
semantic trees and the Taffy tree are not built by `initialize_handle` and are
not part of a rebuild.

## Building an instance's tree by command

Our layer (UNIV-7604, `artboard_commands.rs`). `Artboard::apply_commands` (and
`RuntimeArtboardInstanceHandle::apply_commands`) takes a batch of `Create`,
`Set`, `Drop` and `Move` commands for one live, set-up instance. The batch is
checked whole; a refused batch changes nothing and names the first refused
command by its position. The reader stops at the first command it refuses.
On a batch cut short there, a check on an earlier command is skipped only
when a command after the refused one could change its answer: an animation's
time, an input id, a transition's state, a hold's flags, a played
definition's keys or loop, and where a layout reaches can each be set later,
and a keyed property, layer or machine that is still the latest of its level
can gain frames, states or inputs. Whether a later `Create` could make an id
is what that `Create` would be told (`IdMark::accepts`, the same judge
`Create` asks): an id at or below the instance's mark as of the cut can never
be made, so an input it names is judged. Every check the commands read decide
runs, so the first problem in command order is the one named: whether a
motion is an animator, an input's kind and value, a closed keyed property's
frames, a closed layer's entry state and a machine's layer bound. A checked
batch applies creates, then drops, then moves, then the `Set`s on objects
that existed before the batch, then one `rebuild_derived_lists` if it created,
dropped or moved anything, or set a property of the `Tree` class (under "What
a `Set` costs"), then
marks what the moves need marked through the rebuilt graph, then, if it
created or moved anything, fits the focus and semantic trees to its final
tree once (`reconcile_focus_and_semantics`, under "Moving a box"). Loading a
file calls none of this, and an instance no batch touched reads none of what
it keeps.

Commands name objects two ways: `ObjectRef::Loaded(index)`, an object the
instance was loaded with, by its index in the file's object table, and
`ObjectRef::Id(id)`, an object created by command, by the id its `Create`
gave. An instance keeps one id mark, the highest id a batch has given on it
(`IdMark`, `Artboard::command_id_mark`), and every id a batch gives, a
`Create`'s and a played motion's alike, must rise above it in command order.
An id at or below the mark is refused (`IdNotAboveMark`), and the whole batch
with it, leaving the mark where it was; a batch that applies moves the mark
to the last id it gave. A producer never skips back below it: the machine
gives ids from one increasing counter per presented instance, in view order;
gaps above the mark are allowed and mean nothing. The check reads one number,
so it costs the same after a million creates and drops as after one. Since
ids are never given twice, a command id is 64 bits wide (`CommandId`)
everywhere it goes, the byte form, the C receipt and `NuxSceneObject`
included: a 32-bit counter at a sustained thousand creates a second would run
out in about 49 days. A loaded index keeps the object table's 32 bits.

What a `Create` may make. The kind must be one `make_core` makes and must be a
component; animations, state machines, listeners, assets, data binds and the
backboard are not. These component kinds are refused, each because import
ties it to something a command cannot name yet: `Artboard`, `NestedArtboard`
and its kin, the `NestedAnimation` and `NestedInput` kinds,
`ArtboardComponentList` with its overrides and map rules, `KeyedRowArtboard`,
the live move kinds (`LiveStep`, `LiveStepUnit`, `LiveFlight`), the scripted
kinds and every `ScriptInput*`, scroll physics, `AudioEvent`, `Video`,
`PaintImage`, `TextStyleGlobal`, and every `ViewModel*` kind. The
list with reasons is `REFUSED_KINDS` and `REFUSED_FAMILIES`.

The parent rule. A layout box may go under any live layout box; any other
object goes under an object created earlier in the same batch. So an element
(a layout box with everything under it that is not another element) is made
in one batch, and objects that read their children once when attached (a
text's style paints, a shape's paths) see all of them. Under any parent,
existing or created earlier in the same batch, `after` names any live earlier
child of that parent, or none to place the new object first (after a leading
`LayoutComponentStyle`). An `after` naming a non-child (including a child of
another parent or the parent itself) is refused with `AfterNotChild`; one
created later in the batch is refused with `NoSuchObject`. Code 12
(`AfterNotLast`) is retired.

A `Set` on an object created in the batch is written by the object's file
decoder (`deserialize`) before the object is attached, as a file's value
would be. A `Set` on an object that existed goes through the one write every
host write of an existing object takes (`write_existing`, under "What a `Set`
costs"), with its change callbacks, before any rebuild: a value is written
before what is derived from it, as when a file loads, so a value that decides
what a derived list holds is read by the rebuild (a box's `clip` decides
whether its clip proxy is in the draw list). `parentId` is given by `Create`
only. The value's kind must fit the property's field kind. A property that
names an object of the artboard by table index (`styleId`, `sourceId`,
`drawTargetId` and the others in `TABLE_ID_PROPERTIES`) takes
`CommandValue::Id`, which is written as the object's current slot; other
properties the schema declares as ids (artboards, view models, animations,
inputs) take a plain number; a property that names a file asset (an image's
`assetId`, a text style's `fontAssetId`) takes `CommandValue::Asset`, the
asset's name (file assets, below). A whole number is given as the file writes it: a signed
property (a grid placement's `gridColumn` and `gridRow`) takes it zigzag
encoded, and on an existing object it goes through the int setter, as the
schema types it. Bytes reach only a new object, since there is no setter by
key for bytes.

Some properties take no `Set` at all, on any object:

- the runtime's own state, which the file format does not carry (computed
  layout values, a shape's length, a scroll's position, velocity and
  activity): `NotAFileProperty`, read from the schema's `deserializes`;
- a property read only when the file loads (`READ_AT_LOAD`): a box record's
  `flightKey`, which the live move plan reads. A created object never runs
  import: `ReadOnlyAtLoad`.

And some only on an object created in the same batch, where the value is
written before attach: a property a kind reads only when attached
(`READ_WHEN_ATTACHED`): a joystick's `xId` and `yId`, the animations it
takes by index and plays; a tile mode's `patchIndex` and `style`, which it
registers on its n-slicer; a scroll constraint's `virtualize` and
`infinite`, from which it decides its scroll mode, and its `physicsId`,
which names one of the file's scroll physics by index: the created
constraint takes a clone of it when the batch applies, as import gives a
loaded one (`ScrollConstraint::import`; upstream
src/constraints/scrolling/scroll_constraint.cpp:958-979), `u32::MAX` names
none, and an index the file lacks is refused (`NoSuchPhysics`), on a
created constraint and an existing one alike. The physics stay with the
file after load (`File::scroll_physics_at`); a fresh clone on a running
constraint would drop the velocity and the spring its own holds; an IK constraint's
`parentBoneCount`, the length of the bone chain it walks once; a skin's and a
tendon's bind matrix (`xx` to `ty`), which the skin copies and the tendon
inverts once. On an object that existed such a `Set` is refused as
`ResolvedOnlyAtAttach`, as an id resolved at attach is (below). The rebuild
does not help here: it wires edges and derives lists again, but does not redo
what a kind copies or works out in its own attach callbacks.

And some kinds read a property at each update but have no change callback
for it, at the pin as here (`NO_CHANGE_CALLBACK`): a path's `pathFlags` and
`isClosed`, read when the path is built, and a weight's values and indices
(and a cubic weight's in and out ones), read when the skin deforms. A change
marks nothing dirty, so a drawn instance keeps what it drew until something
else dirties the path or the skin. On an object created in the batch they are
written before attach and take effect; on one that existed a `Set` is refused
(`NoChangeCallback`). A change callback that adds the dirt would take them; the
generated callbacks have no hook for `pathFlags`, so that is left for the
generator.

A batch is host input, so a `Set` never panics the engine, whatever a file
with the same value would do. On any object the check refuses:

- a whole number its reader does not take (`ValueOutOfRange`, from
  `ACCEPTED_VALUES`): a blend mode, a stroke's cap and join, a clip's fill
  rule, a draw target's placement, a leaf's fit, an image sampler's wrap and
  filter, and the layout style's animation style, interpolation, alignment,
  position type and scale types, each of which a reader turns into an enum
  and panics on any other value;
- a number that is not finite (`NotFinite`). No property's default is, and
  what one would do in layout, paths and hit testing over later frames is
  not worked out;
- a table id that names the object it is set on (`NamesItself`): an object
  that resolves its own id when attached reads itself while it is being
  written (a constraint's `targetId`, a joystick's `handleSourceId`).

Where a loaded file with the same value would also panic or hang, the reader
is fixed instead, for file and batch alike, and the batch is not refused:

- a weight lane whose index names no bone the skin has adds nothing to its
  vertex, as a zero weight does (`Weight::deform`). Upstream reads past the
  end of its bone transforms there (src/bones/weight.cpp:46 at the pin);
- dashes whose lengths make no headway over a whole pass (lengths that sum to
  zero or less, such as 1 and -1) end the dashing (`PathDasher::apply_dash`);
  any pass that moves on goes on as upstream, whose loop
  (src/shapes/paint/dash_path.cpp:56-96 at the pin) never ends on them;
- a synchronized trim whose end is so far past its path that taking a
  path's length off it no longer changes it ends there (`TrimPath`, as
  src/shapes/paint/trim_path.cpp:159 at the pin would loop);
- a polygon's or a star's points past `polygon::MAX_POINTS` (4096) are held
  there (UNIV-7740). Its path makes a vertex per point (two for a star) with
  no other bound, so a large count runs out of memory before it draws, and
  the GPU renderer drops a single path whose tessellation passes 2048 x 2048
  vertices. At 4096 points a polygon strays under 0.005 px from its ellipse
  at a 16384 px radius, so more points change no pixel. Upstream builds any
  count (src/shapes/polygon.cpp at the pin).

Lengths that make headway but very little (dashes a ten-millionth long, a trim
ending ten million paths past the end) still end, after that many steps.

Every property the schema gives every kind a batch creates is checked by
`a_set_on_an_existing_object_is_refused_or_read_back`: set with a changed
value on an object that existed before the batch, it is refused or its
getter reads the new value. None is taken and ignored. And by
`an_out_of_range_set_is_refused_or_nothing_panics`: set to values outside or
at the edge of what it takes (not a number, the infinities, a negative; the
largest whole number and every one from 0 to 12, which passes one past the
last value of any enum of up to a dozen; each object of the table and the
object itself for a table id; empty and stray bytes), on an object the batch
creates and on one that existed, then advanced and drawn once, the batch is
refused or nothing panics. Kinds a batch may not create (a paint image, a
nested artboard leaf) are not made by these tests; their entries in
`ACCEPTED_VALUES` come from reading their readers. Making images exposed one
more reader that panicked: an inner feather with a negative strength padded
its path's bounds past each other and tripped the bounds' assertion
(`Feather::rebuild_inner_path`). A file with the same value would panic too
(strength is animatable and bindable); upstream's assertion is compiled out
of its release build, which draws the flipped rect. So the reader now builds
that same rect without the check, and a file draws what upstream release
draws.

And by `a_value_set_later_equals_the_value_created_with`, the set-equivalence
oracle: for every property of every kind these tests make, and of every
object of a scene in which bones, an IK chain, a skin, a tendon and straight
and cubic weights show in the drawn frame, with a value other than the
default that a batch takes when it creates the object, an instance whose
object was created with the value is compared with one whose object was
created with the default, drawn, and then given the value by a later batch:
tree, draw list, dependency order, dependents, frames and the recorded frame,
at time zero and 0.1 s later. The later `Set` is refused, or the two are
equal. It also checks that it reaches each property upstream fixes once a
file has loaded (an IK constraint's `parentBoneCount`, the skin's and the
tendon's bind matrices, a tendon's `boneId`, a constraint's `targetId`, a
draw target's `drawableId`, a style's `interpolatorId`, a box's `styleId` and
`clip`, a clip's and a mask's `sourceId`) and that each comes to equal or
refused. It sees only what the drawn frame and the derived lists show, so a
value whose effect its scenes do not draw passes unseen.

Not covered: 14 of the 100 kinds these tests try are not made by any of their
ways (under a box, a shape, a fill, a gradient, a points path, a stroke, a
dash, a text, a text style paint, a modifier group, a box style, bones, a
skin and a feather, with their ids set to objects the file or the batch has,
and with every whole number set to 1). The test prints each one's refusals.
Their properties are covered only by `ACCEPTED_VALUES` where read and by the
rules above.

- Not reachable by a batch at all, since their parent chain needs a kind a
  batch may not create and a non-box object only goes under an object made in
  the same batch: `Mesh` and `NSlicer` (a mesh host: an image, a video or a
  nested artboard), `MeshVertex` and `ContourMeshVertex` (under a mesh),
  `NSlicerTileMode`, `AxisX` and `AxisY` (under an n-slicer).
- Reachable, with a parent or a value the ways do not build:
  - `ScrollBarConstraint`: its `scrollConstraintId` must name a scroll
    constraint;
  - `TextInput`: needs a text style among its children when attached
    (`MissingObject`); `TextInputCursor`, `TextInputText`,
    `TextInputSelection` and `TextInputSelectedText` go under a text input;
  - `TargetEffect`: its `targetId` must name a group effect made in the same
    batch (`RegistersOnExisting`).

A created object is attached by the steps of `initialize_handle`, on the new
objects only, in seated order (`attach_order`: batch order when every child of
every new parent arrives in batch order, preserving interleaved file layouts
such as rigs or trailing CSS records; when a child under a new parent is placed
before an earlier sibling via `sibling_seat_index`, it and its descendants are
seated before that sibling): `validate`, every `on_added_dirty`, the picture
mode cache, every `on_added_clean` (with the layout participant's own path).
Any status other than `Ok` fails the batch, and the objects it made are taken
out again by the drop's own code. A created object also reads what import reads
from the file header for the current format version (`read_format_version` on
Text and LayoutComponent). Its dependency edges are not wired at attach: the
rebuild wires them with everyone else's.

Each element made under an existing box is then seated (with its subtree block
in `attach_order`) the way a file would have placed it:

- among the box's children, after its `after` sibling;
- in the order list, after the run of entries within the `after` sibling (or
  right after the parent), so it draws, sorts its CSS paint ties and reads in
  that place. The order list is seeded from the table on the first batch. The
  run is what is in the list, not table order: a CSS builder file writes its
  `LayoutComponentStyle` records at the end of the table. The element never
  goes past an entry listed after the parent that follows it in the tree:
  when `after` is a style or paint the file wrote at its end, the element goes
  before the parent's later siblings, not after them, so boxes and shapes
  stay listed in tree order, as a file lists them, and the element draws
  inside its parent's place (`seat_block`; found by the several-moves oracle
  below).

Then the box syncs its layout children and marks its layout topology dirty.

The rebuild wires the dependency graph again. Load wires each object's
dependents once, through its kind's `build_dependencies`, in table order. Each
kind's `build_dependencies` can run again: the edges it adds are added anew,
and the state it makes once is kept from a second run (a skin's bone
transforms; a list follow-path constraint's registration on its list). A
scroll constraint's registration on each content child's layout provider is
the rebuild's: before anything wires again, every scroll constraint takes its
registration off the providers it registered on, and its
`build_dependencies` registers on its content children as they are, as the
first build does. So a box moved out of a scroll's content stops scrolling
with it.
`rebuild_derived_lists` first clears every component's dependents, those of
the helpers shapes and text styles own (path composers, variation helpers),
and the interaction marks, then adds each IK constraint's chain edges (load
adds them in `on_added_clean`), then runs every `build_dependencies` in the
order list's order, then derives the draw rules' edges and sorts the graph.
Clearing everything before wiring anything means a clip whose source shape
comes later in the order is not erased by that shape. So every edge, to a
table object or to a helper, sits where a file that had the batch's result
would put it: a new clip on shapes that existed is placed among each shape
composer's dependents by the order list; a shape created under a clip's or a
mask's source, or a box created under a scroll's content, is wired by the
clip's, mask's or scroll's own `build_dependencies`; a scroll constraint lists
its content children again and works out again whether one of them is a list;
the boxes a scroll constraint or bar drags are marked again. Every rebuild
also computes collapse from the tree: walking parents first, each container
passes its children what its own collapse passes them, by that collapse's own
code (a box its collapse or its display, a solo and a scripted transition by
their active child, any other container its own collapse), and a child
already at that value is left as it is. A sleeping row's root and a layout
participant's host collapse are read where load applies them. So a box moved
out from under a collapsed box shows again. The rebuild also gives every
clip path dirt, and the path composer of each shape under a clip's source too:
a clip created on shapes that existed flags them for a world path, which a
composer builds only on path dirt. A transparent shape's paths, path composer
and paint effects put off their build at each update while they may; what a
batch attaches can forbid that (a clip's clipping flag, a follow path's flag,
a color on a paint), but a build put off stays put off until something
dirties it. So the rebuild gives path dirt to each path, composer and paint
that put off its build and may no longer (`Path::owes_build_occurrence`,
`Shape::composer_owing_build_occurrence`, `ShapePaint::owes_effects`); a file
that had the flag at load never put it off. The first build of a loaded file is
unchanged: a rebuild of every loaded corpus file equals its first build
(`rebuild_changes_nothing_on_loaded_content`).

A `Drop` takes a layout box other than the artboard, with everything under it.
An element inside another element dropped in the same batch is refused; drop
the outer one. A state machine instance bound to the instance follows the
drop (below). A drop takes the element out of its parent's
children; takes dropped focus nodes and semantic nodes out of their trees;
deletes data binds whose target is dropped; takes the objects out of the order
list, the table, the artboard's own sets, the referencer lists of the file
assets they show, and the arena (a handle to a dropped object reads as gone).
The edges survivors had to dropped objects go with the rebuild that follows.

A clip left with no shape depends on nothing, so the dependency sort leaves
it out and it never updates; a file's clip with no shape never built a path,
so its update runs once at the rebuild and clears the path it had. A layer
mask needs nothing more: every rebuild marks its raster dirty
(`forget_registration`), and it redraws from the source drawables collected
again.

Ids resolved at attach. Most objects that name another object by table id
resolve the id once, when attached, and keep the handle: a box's `styleId`,
a clip's and a mask's `sourceId`, a draw target's
`drawableId`, a scroll bar's `scrollConstraintId`, a constraint's, text
modifier's or target effect's `targetId`, a tendon's `boneId`, a modifier
range's `runId`, a joystick's `handleSourceId`, a style's `interpolatorId`,
an id key frame's `value`.
Three read the id again: `Solo` resolves `activeComponentId` at each use,
`DrawRules` resolves `drawTargetId` again when it is set, and a text run
resolves `styleId` again when it is set (`TextValueRun::style_id_changed`,
proven by the set-equivalence oracle). That list is
`IDS_READ_AGAIN`; every other id in `TABLE_ID_PROPERTIES` is resolved only at
attach (`resolved_only_at_attach`). Three refusals follow from it, so that no
object keeps a handle the batch made stale:

- A `Set` of an id resolved only at attach, on an object that existed before
  the batch, is refused (`ResolvedOnlyAtAttach`): the object would keep the
  handle it resolved and never see the new value. Nothing rebinds it.
- A `Drop` is refused (`DropCutsReference`, naming the survivor by machine
  id or table index, its kind, the property that points and the dropped
  object) when an object that survives names, by an id resolved only at
  attach, an object the drop takes. A `Solo` naming a dropped child is
  allowed: it reads the id at each use and finds nothing. Take the holder in
  the same drop, or drop it first.
- A target effect registers itself and its path provider on the group effect
  it names, and nothing takes that back. So a new target effect may not name
  an existing object (`RegistersOnExisting`), and a drop may not take a target
  effect whose group survives (`DropCutsReference`).

Registrations within the dropped subtree and from a dropped object onto a
survivor are taken back: a survivor's clip, mask and mask-source lists are
derived again by the rebuild, and so is the graph. What stays is a path flag:
a shape that was the source of a dropped clip keeps its clipping and world
flags, and a path a dropped follow-path constraint followed keeps its
follow-path flag. These are not handles; the shape still draws the same.

A failed batch takes back what attach registered on existing objects, without
a rebuild: before attach, the path flags of every shape and path within the
existing objects the new ones name are recorded; on failure the new objects
are taken out by the drop's code, every drawable forgets clips and masks that
are no longer alive, and the recorded flags are put back. This is exact
because attach wires no dependency edges, only appends to a drawable's clip
and mask lists and only sets flags on shapes and paths within the objects
named, and a target effect, the one kind that registers elsewhere, cannot
name an existing object. A rebuild would not take the flags back.

Table slots and ids are never given again. A created object takes the slot
past every slot the table has had; a slot a drop emptied, loaded or created,
stays empty for the life of the instance, and an id whose object was dropped
is at or below the instance's mark, so it is refused (`IdNotAboveMark`). So a
slot, an id or a handle held from before a drop (a
page player's local id, a hit list's handle, a hosted-scene index entry)
never names a later object: an empty slot reads as nothing and a dropped
handle reads as gone. A remaining stored table id that names a created
object's emptied slot is also set to `u32::MAX`, which names no object. The
cost is one empty table entry per object ever dropped.

The receipt. A batch that applies answers `BatchApplied`: the command ids it
created, in batch order; every object it took out of the table, in table order
(each dropped element with everything under it), each named as a command names
it; the boxes it moved, in batch order, as each `Move` named them; and the
instance's tree revision. The revision is kept on the instance
(`tree_revision`) and moves by one with each batch that creates, drops or
moves anything; a batch of sets leaves it. `rebuilt` says whether the rebuild
ran: the batch created, dropped or moved anything, set a `Tree` property, or
played a motion (a `Play` marks its targets, which the rebuild reads; a
definition part or an `End` alone rebuilds nothing, "Motion by command").
`written` counts the `Set`s on objects that existed whose value changed; a
`Set` of the value a property holds is no change. A driver round counts a
batch as a change when it rebuilt or wrote anything, so the round's settle
lays the instance out before the frame is drawn, as for any other write.
Only `apply_commands` makes a
receipt, from what the batch did: a refused batch, and a batch that fails
midway, answer an error and move no revision. Indexes of the instance's
objects kept outside the artboard prune by the receipt. The hosted-scene index
of a page is one: a receipt that removed a host the index lists changes the
scene's membership, so the index, the live-move plan and the scene's loans and
storage drop the host and what it showed on their next read. A batch that
removed no host leaves them. A C host reads the receipt in
`NuxSceneCommandOutcome` (below, "A batch through a driver round").

A state machine instance bound to the instance follows each batch (stage 2,
UNIV-7709, UNIV-8074, UNIV-8082, UNIV-8096). At bind time, every instance runs
the pre-#1557 single-pass initialization and the zero-allocation in-place hit
sort (`sort_hit_components_in_place`), keeping `StateMachineInstance` at 512
bytes and registering a typed `Weak<RefCell<StateMachineInstance>>` (8 bytes)
on `ArtboardDirtyState::bound_machines`; only an instance whose loaded tree
already holds a `pressable` `LayoutCssStyle` record allocates `TreeSources` in
`CommandTree` at bind time to derive its press groups. Dead entries are pruned
at bind and on each batch. One gate (`StateMachineInstance::follows_tree`)
guards every command-following and press-group path; a Rive-made file that
receives no command batch never allocates `CommandTree` or `TreeSources` and
never runs the allocating mapped hit sort.

`ArtboardDirtyState::bound_machines` is the one owner of every live state
machine bound to an artboard instance, whether owned by a `PagePlayer`, a
standalone handle, a `NestedArtboard`, or an `ArtboardComponentList` row.
`Artboard::apply_batch` reads `live_bound_machines()` directly from that list
(pruning dead entries), without caller-supplied machine lists or list walks.
`CommandTree::following_machines` (absent until the first batch or until bind
on a tree that holds a `pressable` record) holds each following machine's
`TreeSources` (including press groups, press reports, semantic press
registrations and queued semantic taps). When the first batch that needs a
derive
(`needs_tree_part_derived`) reaches a machine, `ensure_tree_sources` populates
`TreeSources` lazily in `CommandTree` from the machine's live listener groups,
hit components and any pre-batch served text styles recorded in
`CommandTree::served_styles` (for CSS-mode or command-built artboards only).
From that point on, the instance has a once part (inputs, layers, data binds,
view model watchers, a listener group for each pointer listener, nested event
links and script instances) and a tree part derived in one place
(`derive_tree_part`: hit components, focus, keyboard, semantic and gamepad
groups, component-provided groups, scripted drawable hits, text inputs' groups,
pressable elements' press groups with their semantic registrations and
pressable-field keyboard groups (docs/CSS_LAYOUT.md, 4.8), and capture hits,
sorted by the one-walk mapped sort). Each live machine is told in two paired
halves:

- Before the tree changes (`before_batch_changes`), after `apply_creates`
  succeeds and before `apply_drops` removes anything from the arena, once
  failure is impossible so a refused or failed batch ends no gesture. Rule:
  when a batch removes an object that holds or is covered by a held gesture,
  the gesture is ended as a cancel while every object it touches is still
  alive, and every effect it had on an object that survives is undone;
  nothing is called on an object that is gone. Pointer claims leave the
  machine and turn their pointers back on across every old hit and capture
  group while every host is still alive; any scroll latch on a dropped hit
  or dropped scroll constraint cancels; every group whose provider, text
  input or all hits are being dropped cancels its pointers (re-enabling
  pointers disabled by a drag, clearing `is_scroll_bar_dragging` on a
  surviving scroll constraint, and clearing CSS drag ownership) and releases
  them; and focus, keyboard, semantic, gamepad and press-semantic groups on
  dropped records unregister while those records are still alive. An exit's
  ending drop (`apply_exit_ends`) goes through the same `apply_batch` and
  runs the same step.
- After the batch applies (`follow_batch`), each live machine derives its
  tree part again,
keeping groups by source: a focus, keyboard, semantic or gamepad group by
its listener and the data it is on (a keyboard group also while it
registered for what a group made now would register for, from one
function, `KeyboardRegistration::of`: a script can come to want text), what
a component provides by the
component while it targets what it did (a scroll whose content box moved to
another parent drags a new viewport, so its groups are made again) and
listens to what it did (a scripted drawable's pointer methods, which decide
whether it has a hit; `ListenerGroupProvider::listening`), a nested
artboard's or list's hit by its host, a text input's group by the text
input and a press group by its element. A kept group holds its gesture, and nothing it learned of the old
tree: before the derive, each listener group it may keep forgets its mark
of CSS content (`ListenerGroupBehavior::forget_tree_facts`), which the
derive gives it again where it gives a new group one
(`HitDrawable::add_listener`); a box moved out of its last CSS box is
translated content at once. The hits are made again. The derive keeps structure (which
objects a group targets, the boxes a hit reads its CSS box from, a scroll's
viewport and thumb) and reads almost every value it hits by (opacity, display,
overflow, scroll offsets) at each hit; draw-order `Value` sets re-sort hits
through `draw_order_change_counter`. One `SetClass::Value` property is kept at
derive time (`Drawable.drawableFlags`, which `HitDrawable::new` reads into
`can_early_out`, matching upstream). `needs_tree_part_derived(rebuilt, &plan.sets)`
therefore derives bound machines again when the batch rebuilt or when it sets a
`Value` key listed in `DERIVE_KEPT_VALUE_KEYS` (currently `Drawable.drawableFlags`);
an ordinary `Value` set (such as opacity, position or color) does not derive bound
machines again. Any property whose value the derive keeps must be
`SetClass::Tree` or be listed in `DERIVE_KEPT_VALUE_KEYS`, or a bound machine
keeps the old value. The derive keeps whether an element is pressable
(`pressable`, 61110), so it is `SetClass::Tree`: every batch `Set` rebuilds so
bound machines derive again, a driver's direct write of it is refused
(`UnknownProperty`), and it is neither keyable nor bindable, so nothing else
writes it. A
text link's hit marks its text dirty
through the component graph, not a borrow of the text: a clean text's dirt
comes back to it through its styles, which panicked for an instance bound
after a frame. The scroll latch, the CSS
drag owners, the pointer claims and the pointers turned off are fitted to the
part derived again, and focus and semantic events queued for a group that
went are dropped. The claims taken out before the drops come back only fitted,
in one place (`fit_held_pointers`), so ending a gone target's drag does not
apply them to groups a move took out of their scope. The derive sorts the hits to a draw
order the batch has not sorted yet, so it leaves them owed a sort
(`hit_sort_owed` is set) and the next advance sorts them whatever the
artboard's draw order count, which can wrap to the value they last saw. A group whose targets a batch dropped or moved out of reach cancels the pointers
it tracks, as collapsed content does: its press reports nothing. A target
that moved keeps its gesture and is judged in its new place. An animation
reset skips a target that has gone, in its writes and in the seeds of a blend
accumulator, by one rule (`AnimationReset::applies_to`): a target that has
gone applies nothing, as for a keyed object. An animation instance outside a
state machine holds no object across frames: its keyed objects resolve their
table id at each apply, and an empty slot reads as nothing.

A drop that starts an exit is still refused while a machine is bound
(`DropWhileStateMachineBound`): the derive does not yet leave a leaving box
out of the hit lists, while `Artboard::hit_test` skips it. The engine's own
drop at an exit's end is a drop with no exit, so it applies under a machine
bound since the exit began, and the machine follows it ("Exits", below).
Left for later: the derive leaves out what is leaving, as the hit walk does;
then the exit's start applies under a bound machine too.

File assets. A file names its assets by index, and only import resolves the
index into the asset and lists the referencing object on it. A batch names an
asset by its name instead (`CommandValue::Asset`), for a property that names
one (`ASSET_ID_PROPERTIES`: an image's `assetId`, an `ImageAsset`; a text
style's `fontAssetId`, a `FontAsset`). The name is looked up among the assets
of the file the instance was made from, of the kind the property takes. A
name no asset of that kind has is refused (`UnknownAsset`, naming the
property and the name), and so is a name two assets of that kind share
(`AmbiguousAsset`); an asset of another kind with the name does not count. A
plain number on such a property is refused (`NamesAnAsset`), since nothing
would resolve it. The property is written as the asset's index, as a file
writes it, and the object takes the asset as import gives it one: a created
image or text style is listed on its asset before it is attached
(`file_asset_referencer_set_asset_handle`), and a created text style gets the
instance's file, which its font lookup reads. A later `Set` on an existing
text style goes through its setter, whose change callback takes the new
font. An existing image's `assetId` is refused (`ResolvedOnlyAtAttach`): an
image takes its asset when it is attached. Two styles naming one font share
it, and a drop of both leaves the asset with no referencer. A loaded image or
text style that a drop takes leaves its asset's referencer list. A Rive file
value stays refused (UNIV-7763): it needs a nested artboard host, which a
batch cannot create, and a second file import at run time.

Focus and semantic trees. When the instance's focus tree is built, a created
focus record gets its node under the nearest focus scope above its element,
placed among that scope's nodes in tree order. A node a nested artboard or
component list put in the scope (the host's scope node, or the nodes of the
artboard a nested artboard shows) takes its host's place in that order. With
no scope above it, the node goes under the parent the tree was built under (a
node from outside the artboard, or none for a root artboard's own tree); the
build keeps that parent on the instance in every build, not only with
`tools`. When a semantic manager is active, a created semantic record
registers with it, under its own semantic parent or, with none, where the
build put the loaded records: the boundary of a hosted artboard, or the node
the build was given (`semantic_tree_parent`, kept on the instance by every
build). Reading order for an edited instance comes from the order list.
Both are done in the batch's one fitting of these trees to its final tree,
described under "Moving a box".

Moving a box. A `Move` places a layout box other than the artboard, with
everything under it, under a live layout box, right after its child `after`,
or first when `after` is none. The same objects move: their ids, table slots,
values and state (a scroll offset, focus, a running transition) stay. Moves go
after the drops and before the `Set`s, in batch order. The check refuses:

- the artboard (`MoveRoot`), and anything that is not a layout box
  (`MoveNotLayoutBox`);
- a box created in the same batch (`MoveNewObject`): its `Create` places it;
- a box moved by an earlier command of the batch (`MoveTwice`). The final
  place can always be named in one move, so nothing is lost;
- a parent that is the box itself or under it (`MoveUnderItself`), a parent
  that is not a layout box (`ParentNotLayoutBox`), an `after` that is not a
  child of the parent (`AfterNotChild`), and a box, parent or `after` being
  dropped (`BeingDropped`). The parent may be a box created earlier in the
  batch, and the check reads the tree as the earlier commands leave it;
- a box that sits under a group or a solo (`MoveFromNonLayoutBox`): its
  layout belongs to a box further up, which a move would leave out of step,
  and a solo would keep it as a member;
- a box holding a nested artboard, a component list or a keyed row host
  (`MoveHoldsHost`): their focus scope, semantic boundary, rows and page
  index key on their ancestors (UNIV-7744). Such hosts cannot be created by
  command either;
- a box with a shape above it, where it is or where it would go
  (`ShapeAboveBox`, also for a `Drop`): a path finds its shape when it
  attaches, walking up past any box, and the shape lists it among its
  paths, which nothing takes back, so a dropped box's paths stayed drawn and
  a moved box's stayed with the shape they left. Our compiler never writes a
  box under a shape; a file made elsewhere may, and it loads and draws as
  before (UNIV-7831). The refusal says what to do instead: drop the nearest
  box above the shape, which takes the shape with it, and create the
  content again in its new place. It is checked before the parent's kind,
  so a box right under a shape gets this refusal, not
  `MoveFromNonLayoutBox`;
- a new parent that no layout reaches (`MoveOutsideLayout`): a box under
  something the layout pass does not look through, such as a sliced node,
  is never laid out, so a file leaves it with no frame, but a box moved
  there kept the frame it had. `layout_reaches` decides it with the pass's
  own child walk (`is_transparent_layout_container`, a solo's active child)
  run upward from the new parent, over the tree the whole batch leaves:
  every move applied, and each solo showing the child the batch's `Set`s
  leave it showing, because the layout pass runs once, after the batch. So a
  box may be moved into a box the same batch moves out of a sliced node,
  whichever comes first, and a move into a solo child a `Set` of the same
  batch hides is refused, whichever comes first. A move out of such a place
  applies, and a box created there starts never laid out, as a file's does.
  The refusal says: drop the box and create it again in its new place
  (UNIV-7833).

Every check that asks about ancestry, for a `Drop`, a `Create`, a `Set` or
a `Move` (a parent, a child, what sits above or under a box, whether a
layout reaches it), asks the tree as the batch will leave it (`TreeAfter`),
recorded in the order the batch applies: the drops, the creates, the `Set`s
of a solo's active component, then the moves. The drops read it as found,
since they apply first. This is enforced by where the code lives, not by
care: the check is its own module (`artboard_command_check`), a sibling of
the one that applies a batch, so the apply side's live tree helpers are out
of its reach, and only the planned tree's child module reads the live
tree's ancestry. A test also holds the check module to naming none of the
live tree's accessors. `layout_reaches` is one walk, generic over where a
parent comes from (`LayoutAncestry`): the planned tree for the check, and
the live tree in a test that ties the walk to the pass's downward
collection (`layout_providers_occurrence`). When a batch is refused, the
earliest refused command is reported. A new parent no layout reaches is read
only when every command was read and no move was refused, as a later set or
move could change what a layout reaches.

A move applies while a state machine instance is bound to the instance: the
instance derives its tree part again (above), and each hit it makes reads
its target's ancestors where the move left it.

A move to where the box already is (the same parent, after the sibling it
already follows) is accepted and does nothing: it is not in the receipt,
does not move the revision and, alone, does not rebuild.

A move runs the parent-changed step (`parent_changed`), made of the pieces
attach runs, split out so both call them (`resolve_parent`, the viewport
restyle, and the placement among siblings and the layout resync a `Create`
uses). In order: a scroll constraint on the box restyles the viewport it
leaves; the box leaves its old parent's children and takes its place among
the new parent's; `parentId` and the cached parent name the new parent; the
old parent's layout children are synced, then the new one's; the box
restyles, so it takes its layout context and inherited animation from the
new parent on the next update; and a scroll constraint on it restyles its
new viewport. Then every object in the box reads what it keeps about its
ancestors again (`derive_from_ancestors_within`), the box first, in tree
order, through each kind's `derive_from_ancestors`, the same function its
attach hook calls on load and for a `Create`:

- a transform component, its transform parent;
- a shape, its deformer (the nearest sliced node above it);
- a text input, the scroll constraint on its grandparent;
- a scroll constraint, its scroll mode, decided from its viewport. It is
  decided at the move, not in the rebuild, so a `Set` of a CSS scroll flag
  in the same batch is ignored, as it is on a loaded instance.

The attach hooks themselves cannot run again: most register on the parent
once, and a second run would add a second path, paint or constraint, or
reset typed text and scroll offsets. Then the box's objects leave the order
list and are seated again as one block, as a created element is, in tree
order. Everything else is the rebuild's, by the same code load runs:
dependency edges, draw order and the draw list, collapse (which a box takes
from its new ancestors), scroll content registration, and a linear
gradient's deformer, read from its shape's (none when the shape has none).
After the rebuild the moved box's transform, world transform and opacity are
marked dirty through the rebuilt graph, every box in it marks its layout
node, and a shape whose deformer changed is marked so its paths are built
again (a world transform change alone builds them again only under a sliced
node). Since the two refusals above, a move can change a deformer only to
none: a place a layout reaches has no sliced node above it.

The command oracles' snapshot lists what each object keeps about its
ancestors, on both sides, and checks each against what a walk of the tree
as it stands finds, so a fault load shares is caught too. Scenes written as
files prove what the command-built oracles cannot build: shapes, gradients,
groups and nested boxes under sliced nodes, moved out, across and within
rows, with drops, creates and refused moves
(`shapes_under_sliced_nodes_equal_the_file_in_the_final_tree`, and the drawn
gradient in `a_gradient_moved_out_of_a_slicer_loses_its_deformation`); and
boxes holding text inputs moved between scroll columns and out of them, and
scroll content moved between views, in CSS, mixed and translated scenes
(`moves_between_scrolls_equal_the_file_in_the_final_tree`).

A box moved among its siblings glides: with a layout transition on its
style, the box goes from its old frame to its new one as it would after a
`Set` that moved it, frame for frame, with no code of its own. A box moved
to another parent takes its new frame at once, since a transition from a
frame measured in another parent would cross the screen from the wrong
place (`snap_bounds_once`). The snap ends any transition the box had in
flight, a smoothed retarget included: both animation frames become the new
frame (`LayoutComponent::commit_solved_layout`). A CSS box's commit did this
already; a translated box's keeps upstream's protocol for a bounds update
that does not animate (`updateLayoutBounds` sets only `a.to`), under which a
transition in flight resumed toward a frame solved in the old parent
(`a_box_moved_to_another_parent_mid_transition_stays_snapped`, a translated
row and a CSS one).

The focus and semantic trees are reconciled once per batch against the final
tree (`reconcile_focus_and_semantics`), after the rebuild, when every record
the batch created has its node, never move by move. The records in question
are those within a moved box or created by the batch: no other record's
ancestors changed. Created and moved records go through the same pass, and
both trees take them in one order (`in_final_order`): by the place of the
box that owns each record in the final tree, then by the record's own place.
A box comes before every box under it, so a record comes after the records
of every box above it, whatever order the object table or the batch's
commands hold them in. The place of a record alone does not do this: a box's
records can be written after the boxes it holds, and a box moved to the
front of a box (`after: None`) puts its records ahead of that box's own. A
node therefore joins only under a node that has already taken its place, and
a new node has its id before any node joins under it. In that order:

- semantics, whose children have no order: a new node, or one whose parent is
  not the node the final tree puts above it (the record's semantic parent, or
  the boundary or given node), is detached, keeping its identity and its
  semantic id, and registers again;
- focus, whose children have an order: the node of every scope record in
  question is detached first, without blur, since a moved one may keep its
  parent and still change its place among that parent's nodes; then each goes
  back, or in when the batch created it (its node is made at its turn), under
  the scope above the record's box, among that scope's children in tree
  order, a nested host's nodes taking the host's place;
- the focus flags on the focused node's ancestor chain are cleared before the
  focus step and set again, from the final tree, after it.

No cycle can form, whatever the batch. When a node goes in, every attached
node hangs under the node the final tree puts above it or under a node still
detached, so the chain above its target runs up the final tree and never
reaches the node going in. Reconciling move by move did not hold this:
reversing two nested scopes in one batch (B up to the root, then A under B)
put A's node under B's while B's was still under A's, a cycle, so a walk up
from a focused node never ended; and a focused box moved into a box
created in the same batch was moved before the new scope had a node, so the
scope's flag stayed false and clearing focus stopped early. The semantic tree
had neither problem (each register finds its parent from the tree as it
stands and creates the parent's node on demand) and now goes through the
same pass. The same nodes and semantic ids stay, and a focused node keeps
focus.

Ordering by the record's own place, as the pass first did, broke twice on
the semantic side, each time where a record came before the record of a box
above it. A moved record compared with its created parent's node before that
node existed, so in a tree built at the top (no node outside it) a top-level
node moved under a created record compared no parent with no parent and
stayed at the top. And a box moved to the front of a box created in the same
batch registered under the created node before it had an id, which the
semantic manager then indexed under 0 (below). The final order closes both,
and the earlier rule that created records take their nodes first is gone.
The focus side gave the right tree in both cases, since adding a node under
a node not yet attached only links them, but it takes the same order.

The semantic manager never indexes a parent that has no id
(`SemanticManager::add_child`). It indexed the parent under its id, 0
included, as upstream does (`src/semantic/semantic_manager.cpp`,
`addChild`), so a child that joined first left its parent under 0: a
request for focus by 0 reached that node, and dropping it left the entry
holding it, since removal takes out only the node's own id. Load registers
records in table order, as upstream does, so a file that writes a box's
records after a box it holds reached this on load too
(`a_file_writing_a_boxs_records_after_a_held_box_indexes_nothing_under_0`).
The parent is indexed when it joins itself, and ids are assigned as before,
so such a file changes only in that its index has no entry under 0.

A batch that moves or creates a semantic record marks the semantic
structure dirty. A
CSS artboard reads semantic siblings in written order, and a refresh sorts
again only for a change of structure, never for bounds alone, so a move
among siblings that kept every parent left a host that had already read
the tree reading the old order.

A batch that moves anything moves the tree revision by one (the receipt,
below), so an instance with a moved box is not copied.

A loaded file that no batch touches runs none of this: load's attach calls
the same pieces as before, and only a batch runs the rebuild, whose collapse
and scroll registration, computed from the tree, equal a loaded file's first
build (`rebuild_changes_nothing_on_loaded_content`, and
`rebuild_changes_nothing_on_css_scenes` over every CSS scene).

One collapse rule changed for loaded files too. A participant's host (a
shape, image or text hosting a LayoutParticipant) takes its parent's
collapse with its own display on top, and the parent's collapse is now read
with a layout box's own `display: none` (`LayoutComponent::is_collapsed`),
as upstream's virtual `isCollapsed` reads it
(`src/layout/layout_participant.cpp`). It was read as the base flag, so a
host under a hidden box was shown, at load and after a rebuild alike
(`css_display_none_box_hides_its_participants`). No oracle compared with
our own load could see it, since load had the same rule.

Row sleep (ours, `live_move`) keeps a row's root awake and passes its
children the row's sleep (`apply_row_collapse`). A host directly under the
root reads that sleep in its participant's request through the same
`sleeping_row_of`, so a style sync on a sleeping row or a rebuild of its
lists does not wake it. Before, either did: the request read the root,
which is not collapsed. The page's own advance never did, since the list
skips sleeping rows' style sync. `a_rebuild_keeps_a_sleeping_rows_collapse`
runs the rebuild oracle on every row of six pages put to sleep (13 rows),
rows whose root holds a text, an image or a video with a participant among
them.

The proof is the move oracle, `a_moved_element_equals_a_build_in_its_new_place`,
run as two tests over halves of the sources
(`a_moved_element_equals_a_build_in_its_new_place_0` and `_1`); the last to
finish reports the sum. For each element of every source the three oracles
above qualify (up to 12 per source), it moves the element under the first
and the last other box (after its last child), after a sibling, and under
the first box and back, then compares the instance with one built by
command with the element in its new place: the tree with every parent, the
order list (restricted to what reads it: drawables, draw rules, draw
targets, semantic records and
hosts), the draw list, the dependency order and dependents, the collapse of
every object (participants and their hosts included), every box's frame,
scroll offsets, world transforms and opacity, the recorded frame, and the
focus and semantic trees, at time zero and after advancing. The trees are
compared as a host reads them as well: the focus traversal order and whether
there is focusable content, each semantic node's parent by the place of its
record, and the semantic nodes in the order a refresh emits them, with their
parents and places. The instance the batch goes to is read once before it,
as a host reads it (an advance and a draw, a semantic refresh, a focus
traversal), so whatever it keeps from that read must follow the batch.
Frames, world transforms and opacity of a collapsed box are not compared: a
hidden box is not laid out and keeps whatever it last had. A moved scroll
keeps its offset, which the build is given before comparing. It also
probes a refused move per element under a group or a solo, checks once per
source that a refused batch with a move leaves the instance as it was, and
applies a batch that creates a box, drops another and moves a third. A batch
that fails midway is checked by
`a_refused_or_failed_batch_with_moves_changes_nothing`, and
`a_moved_element_in_a_scroll_equals_a_build_in_its_new_place` does the same
on a scrolled scene. Of 5783 moves compared over 478 sources, all are equal;
7 are equal with the order list in tree order where the build's is not (a
whole build by command seats a box's later siblings ahead of what the box
holds, since those are not yet linked to it when seated), and 4 carry a
scroll offset. Both move oracles also fail a batch that takes an order list
that was in tree order out of it, whatever the build does: the build places
a moved run as the instance does, so it cannot catch a wrong placement alone.

Several moves in a batch. `moves_in_one_batch_equal_a_build_in_the_final_tree`
runs as six tests, so the harness runs them in parallel:
`moves_in_one_batch_equal_a_build_in_the_final_tree_sources_0` and `_1` over
halves of the sources, and `..._nest_scenes_0` to `_3` over quarters of the
scenes. Each reports and checks its own part; the last part of each to finish
reports the sum and checks that the parts ran every source or scene and
reached every kind of case. It compares batches of several moves with a
build in the final tree, by the same whole snapshot: every pair of nested
boxes reversed in one batch (the inner one up beside the outer, then the
outer under it), chains of three reversed, and a box moved into a box
created in the same batch, one with a focus scope where the source has one.
Each runs with no focus and with focus held by the
first focus scope inside the moved boxes, given the same focus in the build.
It also compares each focus node's flag and the focused node, checks that
clearing focus leaves no node with focus on either side, and that every focus
and semantic node and semantic id the instance had before the batch is the
one it has after. It runs on every qualifying source (up to 8 pairs and 8
chains each) and on 64 scenes of three nested boxes and one beside them, in
every mix of focus and semantic records. A box is also moved into a created
box that holds a semantic record, with the moved box's own record at the top
of the semantic tree and under another. Into a created box that holds a
focus or semantic record the move goes at every place: first, and after each
of the box's children, its records included, so the moved records often come
before the created box's own. A source with semantic records runs each batch,
and on the scenes each single move too, a second time with the semantic tree
built at the top, as a root artboard's is. It also compares the semantic
manager's index by the owner of each entry, and fails either side whose
index holds an entry away from its node's own id or for a node the manager no
longer holds: the build is a file, and a file can share the fault. A
semantic node that joins under a node with no id fails a debug assertion in
the reconcile. Sources: 4168 batches compared, all equal (2197 pairs, 1208
chains, 763 moves into a created box), 76 not writable; no source has a
created box with a focus or semantic record. Scenes: 11128 compared, all
equal (448 pairs, 256 chains, 1722 moves into a created box, 1359 of them
ahead of the created box's records, 1554 with a focus scope on it and 1554
with a semantic record on it: the moved box's record at the top 738 times,
under another 240), focus held in 4100, 5564 with the semantic tree at the
top. Before the two semantic rules of
round 2 it showed 285 differences (a top-level node left at the top) and
144 (the order a host reads after a move among siblings). With the records
taken by their own place again and the index guard off, 4606 of 8979 scene
batches differ: 2149 stop on the assertion, 1449 builds index a node under
0 (the reader fault), and 1008 leave a moved focus scope outside the created
one (without the old created-first pass, the order breaks focus too). The
read before the batch turned up nothing else. It found the seating bound
above: a box placed after a paint its new
parent's file writes at its end was listed, and drawn, after the parent's
later siblings (`a_box_placed_after_a_paint_written_last_stays_in_tree_order`).

No step of a move other than the focus and semantic trees depends on the
order of two moves in a batch. The parent-changed step, the seating and the
layout resync of the old parent, then the new, run move by move on the tree
as it stands, as the check walks it, and a parent is resynced at each change;
the snap reads only whether that move changed the parent. The whole-snapshot
comparison of these batches found no difference from order.

Copies. A copy of an instance (`instance`, `instance_with_factory`) is made
from its table, in table order, and an instance whose tree a batch changed
has a table whose order is not its tree's: what a batch created sits at the
end, seated by the order list. So such an instance is not copied
(`Artboard::is_copyable`; `instance` answers none, and a script asking for a
copy is told why). An instance whose batches only set copies as before.
Nested artboards and lists copy file definitions, never a live instance.

Page resets. A page player's reset (`page_player/reset.rs`) reads, for each
object under the reset root, the object the file holds at the same table slot
(`reset_subtree`, `sources.get(local_id)`). A loaded object's slot is its
file slot, a dropped one is empty and skipped, and a created object's slot is
past every slot of the file's table, so it reads no source: nothing panics and
nothing reads the wrong object. Only a scroll constraint reads its source, for
the offsets it goes back to and the physics it copies. A scroll constraint a
batch created goes back to offsets (0, 0), not the offsets the batch gave it,
and copies the file's physics at its own `physicsId` again, as its create did
(`ScrollConstraint::physics_in_file`), so it keeps its physics
(`a_reset_gives_a_created_scroll_the_file_s_physics_again`); one that existed
goes back to the file's offsets, not those a batch set.
Stage 1d keeps this as it is: a batch reaches a page player's instance
through a driver round (below), and a reset of an edited instance reads the
file by slot, returns what the engine holds and keeps every edit, created
objects included
(`a_reset_of_an_edited_instance_reads_the_file_by_slot_and_keeps_the_edits`).

What a `Set` costs. Every batch that creates, drops or moves rebuilds the
whole artboard's derived lists and wires its whole dependency graph again:
every object's dependents are cleared and every `build_dependencies` runs,
then the graph is sorted in full, whatever the batch touched. That is linear
in the artboard's objects per batch, a known cost. A `Set` on an object that
existed costs its setter and its change callback, and nothing more, unless
its property is of the `Tree` class (UNIV-7695). Each property a `Set` takes
on an existing object has one class in `SET_CLASSES`, by the definition that
declares it:

- `Value`: the object's own value. Its setter and change callback bring the
  instance up to date (they mark what an animation or a driver writing the
  same property marks), and the batch does not rebuild: a color, a width, a
  blend mode, a constraint's strength.
- `Tree`: what the derived lists hold, or what is not yet shown current
  without them. The batch rebuilds them, which reads the value. A box's
  `clip` is here: the rebuild decides whether its clip proxy is in the draw
  list. So are the properties that no test shows current without the
  rebuild's dirt (UNIV-7738): those whose setters run no change callback,
  those whose callback is empty while a reader keeps what it read (a mask's
  bounds, an image's fit), and those no scene of the set-later test reaches
  on a drawn instance yet. An animation's or a driver's write of one, which
  never rebuilds, can leave the instance stale.

A `Value` property is shown one of two ways: the set-later test sets it on an
instance advanced and drawn before the `Set`, in a scene where its readers
draw, and the frames equal the object created with it; or its change
callback is empty and every reader reads it fresh when it needs it (a
paint's `isVisible` at each draw, a component's `name` at each lookup). The
frames are equal to the bit, but for one kind of difference counted apart:
a shape's local path points, when a `Set` moved the shape after its composer
built them and the composer's own unchanged-inputs judgment
(`local_inputs_unchanged`, within 16 ULPs) kept them, while the shape created
with the value built from the moved inputs. The rebuild keeps them the same
way.

A property with no row is treated as `Tree`, and the table test over the
schema (`every_property_a_set_on_an_existing_object_takes_has_a_class`) fails
for it, so a property the schema gains is classed when it is first settable.
A `PropertyTransition` record's numbers are `Value` with no callback, since
nothing holds them: a driver's write reads them from the record when it
writes, and a running transition keeps the numbers it started with.
A property moves to `Value` once a test sets it later with no rebuild and its
frame equals the file loaded with it
(`a_value_set_later_equals_the_value_created_with` over the oracle scenes,
`a_value_no_callback_reported_set_later_draws_as_one_loaded_with_it` over the
values that had no change callback). The values a constraint reads when it
constrains that the pin leaves without a callback mark the constraint dirty
through one callback, `ConstraintBaseCallbacks::constraint_value_changed`,
run after the setter lets go of the constraint, since a shape parent gives
its constraints path dirt; a constraint with no parent yet marks nothing.
They are the seven a Rive file can bind (a transform constraint's copy
factors and limit values, a follow-path constraint's offset), where a bound
value shows on the next frame while the pin shows it when something else
next moves the constraint, and a translation, scale or rotation constraint's
copy and limit switches, its limit space, its source and destination spaces
and its offset. A stroke's `transformAffectsStroke` and a fill's `fillRule`
run `ShapePaint::path_choice_changed` once the paint is released: it marks
the paint and its mutator dirty, invalidates its effects, inner feather and
rendering, and gives a shape parent's composer path dirt so the other path
builds. The check borrows the instance's object table for a batch of
only `Set`s instead of copying it, so a batch of value sets copies nothing
the size of the artboard. The tree revision does not move for a batch of
sets.

One write. A batch's `Set` on an object that existed and a driver's
`SceneWriter::set_*` land through one function (`write_existing`,
`artboard_value_write.rs`): a live move that carries the object eases a number
or a color there; then, for a driver's write only, a `PropertyTransition`
record over the property eases a number or a color (`Transitions::write`; a
batch never starts a transition); then a value the property already holds
changes nothing; then the property's own setter. A text field's text keeps its caret the same number of characters from
the end, from either route. An object a batch creates never takes this route:
its values are written before it is attached, so each lands at once.

What is not done by command: copying an edited instance, moving anything
but a layout box, moving a box under a group or a solo or one that holds a
host, a new asset for an existing image, Rive file values, scroll physics of
its own (a created scroll constraint takes a clone of one of the file's;
the physics kinds themselves are not created), new physics for an existing
scroll constraint, nested artboards and component lists, animators, blends and state machines
and listeners (linear motions are made and played by command, below), and the
pressable lists of state machines. A bound state machine instance derives its
tree part again after a batch that rebuilt, keeping groups by source (stage
2, above), so drops and moves apply while one is bound; a drop that starts
an exit does not yet ("Exits", below). Left for later: in stage 3 animation
instances prune by the receipt's dropped objects.

The proof is `artboard_commands_tests.rs`. It reads real files: every CSS
scene the CSS-mode test builders import, the live move and group opacity
fixtures, the C API crate's `.nux` fixtures and the stage 1a corpus. It turns
each file's records into commands applied to an instance of a prelude file,
and compares tree, draw list, dependency order, the dependents of every object
and every path composer, every layout box's frame, every collapsed object and
the recorded frame with the file loaded whole, at time zero and 0.1 s later. The prelude is the
backboard, the artboard, its style and the artboard's children that are not
content, followed unchanged by everything after the artboard's records (other
artboards, animations); a source with any asset is not qualified. It does the
same for each of the first 12 elements of a source created late, after a
frame, and for each dropped after a frame against a file that never had it.
A late create also gives both sides focus and semantic trees (the semantic
tree built at the top), reads the late instance once before its batch as a
host would, and compares the trees as a host reads them with a whole build's.
Those two compare with the file after one frame too, since the artboard draws
its clip through the same render path as its background, so the fill rule its
clip records depends on the frame before. Each run prints, per family, how
many sources were tried, qualified and matched, and the first kind that
disqualified each other source.

A box in a group cannot be built by command (a box is created only under a
box), so no source holding one qualifies, and the drop oracle never dropped
a box whose parent is a group. Such a drop resynced only the group, which
lays out nothing: the row above kept the dropped box's layout node, and the
boxes after the group stayed where they were. The box to resync is now the
nearest layout box above the changed parent through groups and solos, the
containers a box's layout children are collected through
(`is_transparent_layout_container`), and create, drop and move all find it
through one function (`layout_container_of`). Create and move refuse a
group parent, so only drop reached the fault; a loaded file never batched is
unchanged. The group scenes cover what the command-built oracles cannot:
rows written as files that hold a group alone, before, between and after
boxes, a group in a group and a group of two boxes
(`boxes_around_and_in_groups_equal_the_file_in_the_final_tree`). On each,
every box in a group is dropped; a box is created at every place in the row,
alone, in one batch with each such drop in either order, and in a batch
before and after it; every box in the row is moved to every place, alone, in
one batch with each such drop in either order, and in the batch before it.
A frame is drawn between two batches. Each must equal the file written in its
final tree. Creating a box in a group, moving a box out of or into a group,
and dropping or moving a group are checked refused by name. 267 cases (116
create, 35 drop, 78 move, 38 refused) all equal; before the fix, in a run
with no frame between batches, 32 differed, all in layout frames and all
with a drop. `a_box_dropped_from_a_group_leaves_its_row` is the case as
found: a box created after the group, a frame, then the group's box
dropped.

### Motion by command

Our layer (UNIV-7604 stage 3b, `artboard_motions.rs`, a child of
`artboard_commands.rs`). A batch makes a motion's definition and plays it on
the instance's own objects.

The definition. A `Create` with no parent (`parent: None`, no `after`) makes a
part of a definition: a `LinearAnimation`, a `KeyedObject`, a `KeyedProperty`,
a key frame of any kind, or a key frame interpolator (cubic, value cubic,
elastic, spring; the scripted interpolator is refused, it runs a script asset).
Each keyed object, keyed property and key frame belongs to the latest part of
the level above made before it in the batch, as import's stack gives it; one
with none is refused (`NoOwner`). A tree object with no parent is refused
(`ParentMissing`), and a part with a parent or an `after` is refused
(`DefinitionHasParent`). `Set`s on a part made in the batch are written by its
decoder, with the same value rules as any object (`value_problem`, one owner
for both); an animation's `loopValue` takes 0 to 2 only.

Timing that makes the engine produce NaN is refused, so file and batch agree
on every value a batch may give. An `fps` of 0 is refused
(`ValueOutOfRange`): import divides by it for every key frame's seconds
(`keyframe.cpp:10`) and for the work area's ends (`linear_animation.cpp:175-182`),
unchecked, and no other rate keeps the frames' times, so there is no nearest
value that works. A loop or ping-pong over no frames (a duration of 0, or a
work area whose end is not after its start) is refused at the animation
(`LoopHasNoLength`): upstream asserts a positive range
(`linear_animation.cpp:203-206`), takes the time modulo the range
(`linear_animation_instance.cpp:376`, `:395`) and walks a ping-pong in a loop
that never ends on a range of 0 (`:412-450`). A one-shot over no frames is
accepted: it holds its pose, applies finite values and ends at its first
advance. Both refusals ask the reader's one judge of timing with no time,
`LinearAnimationCells::hold`, the function playback holds on, once the
batch's sets are read; the batch compares no timing value itself. That judge
reads the range in the `f32` seconds playback reads, not in whole frames: a
work area from frame 2^24 to 2^24 + 1 is one frame as integers and none as
`f32`, so a batch with it is refused and a file with it holds.

A file with the same values is read, never refused, and holds its pose; the
fix is in the reader, so an animation from a file and one made by a batch go
through the same code. Where frames become seconds
(`LinearAnimationCells::rate`, `KeyFrame::compute_seconds`, quantizing), a
rate of 0 reads as 1, so every derived second is finite and the key frames
keep their order. Where the instance wraps time
(`LinearAnimationInstance::advance`, `keep_going`, `global_to_local_seconds`),
an animation at rate 0, or a loop or ping-pong whose end is not after its
start, holds (`LinearAnimationCells::holds_pose`): its advance moves nothing
and crosses no keyed callback, and it does not keep going. The pose held is
the one at its start: with no work area, frame 0, where each keyed property
shows its first key frame's value (time 0 is at or before every first key
frame). A script reads the same rate: an animation's
`duration` and a time set by frames or percentage divide by
`LinearAnimationInstance::rate`, so they are finite and equal the reader's.
A loop value outside 0 to 2, which a file may give (it is read unchecked),
maps a time as a one-shot in `global_to_local_seconds`, as the advance does
not wrap it; upstream reaches `RIVE_UNREACHABLE` there
(linear_animation.cpp:222). For every other animation the arithmetic is the same, bit for bit; no
corpus file has such an animation (`degenerate_timing_in_the_corpus`). A key
frame's
`interpolatorId` must name a key frame interpolator (`WrongKind`), and a keyed
property needs a key frame (`NoKeyFrames`). When the batch applies, the parts
go through import's own steps, now shared functions: an animation's
keyed-callback flag is reset and then set by each callback property
(`reset_keyed_callbacks`, `note_keyed_property`), a key frame's seconds come
from its frame and the animation's fps (`add_key_frame_to`); then each keyed
property's attach and each animation's `on_added_clean`, as the artboard runs
them for a file's animations. A keyed object's own attach never runs on a
definition: it would read its object id as a table index, and prune and mark.

A definition is fixed once made and shared by every motion that plays it: a
`Set` on a part from an earlier batch is refused (`DefinitionIsFixed`), and so
is a `Set` on an interpolator from an earlier batch. A definition part is
never a motion's target either: a `Play` naming one, from this batch or an
earlier one, is refused (`DefinitionIsFixed`), since its motion would write
it at every advance for every definition sharing it. One predicate decides
all of these (`MotionPlan::is_definition_part`), and every writer in a batch
asks it before writing an object outside that object's making: a `Set` on an
object that existed before the batch, a `Play`'s targets, an exit's targets,
a `Create`'s parent (`ParentNotInTree`). A writer added later (a bind's or an
animator's targets) asks it too. The limit is on batches only: a
file's own animations key what upstream lets them, an interpolator's
properties among them, and an interpolator the file loaded takes a `Set`. Definition parts live in
the arena, outside the object table and the tree; the parts by id are kept on
the instance's command record. A definition lives as long as the instance,
as the spec gives it (specs/engine-command-built-tree.md: the machine creates
a definition's objects "the first time the instance needs that definition,
and keeps the definition's id"; "the instance holds them, as an artboard
holds its animations today"); `Drop` takes elements only and `End` forgets a
motion, not its definition. So definitions are bounded by the distinct
definitions a plan has, and nothing drops them. What grows per `Play` is the
record of motion ids given, as for every id an instance gives.

Interpolators take a table slot, as at import, because a key frame names its
interpolator by table index and its attach resolves it there. An interpolator
has no place in the tree: it goes into the order list last, and a `Create`
under it is refused (`ParentNotInTree`). A key frame may name an interpolator
the file loaded or one the batch makes.

Targets by slot. A keyed object's `objectId` is not a table index here: it is
a slot, a number into the target list each `Play` gives (`KeyedObject.objectId`
is in `NOT_TABLE_IDS`, so it takes a plain number). An id key frame's `value`
names a table object (`MORE_TABLE_IDS`). A motion applies through its own
target context (`MotionTargets`, threaded into `LinearAnimationInstance`):
keyed objects and keyed callbacks resolve their slot there; every other id (a
key frame's interpolator) still reads the table. A slot whose object was
dropped reads as empty, and what keys it is not applied; nothing else changes.
One definition plays on any objects that have its keyed properties. An id key
frame whose value names an object dropped since applies nothing: the keyed
property keeps what it holds (`KeyedObjectContext::skips_key_frame`, answered
by the motion's context; a file's animations never skip). A drop does not cut
the reference, since definitions are never dropped and would hold every
element they name.

`Play { motion, definition, targets }` starts motion `motion`, an id of the
same space as the batch's other ids, on the instance. The definition is a
`LinearAnimation` or a `StateMachine` made by command, earlier in the batch or
in an earlier one (`NotAMotionDefinition` otherwise). Each slot the definition
keys must be in the list (`SlotOutOfRange`). A slot may be left empty, for a
later `Bind`; what keys it is not applied until then. A target given must have
every property keyed on its slot (`TargetLacksProperty`); the batch is refused
whole, and the definition is never pruned to fit. A target created earlier in
the batch may be named. Starting a motion writes on each target what keying marks
(`mark_keyed_target`, split from attach's pruning in `keyed_object.rs`): a
keyed clip marks the box's clip as dynamic, a keyed transform marks it
authored and keyed, a keyed layout key marks its CSS record. Those marks are
written before the batch's one rebuild, which a `Play` asks for, so the draw
list reads them; the definition is not touched. `End { motion }` stops a
playing motion where it is; ending one that ended already changes nothing,
and one never played is refused (`NoSuchMotion`). A motion id is given once:
like every id a batch gives, it must rise above the instance's one mark, in
command order with the batch's creates (`IdNotAboveMark`), so of a `Play` and
a `Create` of one id the later is refused.
The receipt lists the definition parts among `created`, in batch order, and
the motions in `played` and `ended`. The tree revision moves only for creates,
drops and moves.

The one advance. The instance owns its playing motions. They advance inside
`Artboard::advance_internal_handle`, before its components, each on its own
start time of the frame clock (zero at the advance after its batch): every
route that advances the artboard (a page player's step, a host's advance, a
settle pass at zero) advances them, once per call. Each motion advances by the
elapsed time, reporting its keyed callbacks to itself, and applies at full mix.
A one-shot motion that reaches its end applies that pose, stops, and is
queued; a page player takes the queue after its advance and after each settle
of its driver, and reports each as an event with `motion_ended` set
(docs/page-player.md). A loop or ping-pong motion plays until ended. Nothing
runs per frame on the command side, and no rebuild happens while motions
play: a motion writes keyed values through the setters, as a file's animation
does. A settle pass advances by 0, and an advance by 0 neither moves a motion
nor reports its keyed callbacks again; on the linear page the callbacks per
step equal those of the same animation loaded from a file. A static page
advances by the step's elapsed time while a motion plays, and by nothing
otherwise (docs/page-player.md).

Ids. A motion id, the ids in `played` and `ended`, and `motion_ended` are a
`CommandId`, the one id type of the batch; widening the batch's ids widens
them.

Reports reach the player from its own artboard only. A batch, as values or as
a buffer, can play a motion on a nested or row instance its target path names,
and the player does not take that instance's ended motions: none is reported
(UNIV-7878). It must take the ended motions of each instance it played on and
report them with that instance's path and row keys. A motion's Event key
frames report to the instance's nested event notifier, as a nested
animation's do, and do not reach the player's events yet (UNIV-7879).

What it costs. A `Play` pays one rebuild (the marks). Each advance pays, per
playing motion, what a file's linear animation pays to advance and apply, plus
a slot lookup per keyed object instead of a table lookup. A definition's parts
cost what the same records cost at import.

Animators (stage 3c, UNIV-7710). A `StateMachine` made by command plays as an
animator. Its parts are made as an animation's are, by a `Create` with no
parent: the machine, an input (`StateMachineBool`, `StateMachineNumber`,
`StateMachineTrigger`), a `StateMachineLayer`, a state (animation, any, entry,
exit, one-dimensional blend, direct blend), a transition (plain or blend), a
condition (bool, number, trigger) and a blend animation (one-dimensional or
direct). Each belongs to the latest part of the level above made before it in
the batch, as import's stack gives it: an input or a layer to the machine, a
state to the layer, a transition or a blend animation to the state, a
condition to the transition. An animation's parts and a machine's are two
stacks, as at import. A blend animation belongs to a blend state of its own
kind (`OwnerOfWrongKind`). Kinds that read listeners, view models, data binds,
scripts or events make no part: an animator has none of those. A transition's
`isHold` is accepted on the command route (`part_supports_property`), leaving
`CoreRegistry::object_supports_property` unchanged for Rive-made files.

A state's or a blend animation's `animationId` names a `LinearAnimation` made
by command, by its id (`CommandValue::Id`), where a file names one by index;
any other value is refused (`ValueDoesNotFit`, `NotAMotionDefinition`).
`stateToId`, `inputId` and `exitBlendAnimationId` are indices, as in a file; a
transition's `interpolatorId` names an interpolator in the table, as a key
frame's does. A condition's `opValue` takes 0 to 5, and a direct blend's
`blendSource` 0 or 1 (its data-bind source needs a data bind). Read after the
batch's sets, a machine is refused where import refuses a file: more layers
than its instance counts (`TooManyLayers`, at the first layer past
65,535; one judge with import, `layer_count_fits`), a layer with
no entry state (`NoEntryState`), a transition to no state of its layer
(`StateOutOfRange`), a hold that breaks a hold rule (`InvalidHold`; matching
`StateMachineLayerImporter::resolve_state_hold` on the command route), and an
input read (by a condition, a one-dimensional blend or a direct blend whose
source is an input) that is not one of the machine's (`NoSuchInput`) or not of
the kind read (`InputOfWrongKind`). A one-dimensional blend with no input
blends at 0, as a file's does. When the batch applies, the parts go through
import's own importers (`add_input`, `add_layer`, `add_state`,
`add_transition`, `add_blend_animation`, `add_condition`, then each state's
and each layer's `resolve`), and the machine attaches after its animations.

A `Play` of a machine starts an animator (`StateMachineInstance::new_animator`)
on the motion's `MotionTargets`. The command layer (`artboard_motions::Motion`)
owns `MotionTargets` and passes it into `new_animator`, `advance_animator`, and
`targets_changed`; neither `StateMachineInstance` nor `BlendState1DInstance`
adds a field, and every Rive-file path runs unchanged. The animations its
states and blend animations play share one slot numbering: what the machine
keys on a slot is what any of them keys there, and that is what `Play` and
`Bind` check. An animator has no listeners, no hit tests and no data binds, and
is not bound to the artboard instance: it derives no tree part, so a batch has
nothing of it to follow (`StateMachineInstance::follow_batch`), and it never
holds back the drop that starts an exit (`DropWhileStateMachineBound` is for a
host's machine). A host's machine bound to the instance follows a batch's
animator parts, `Play`, `Bind`, `Input` and `Fire` as it follows the rest of
the batch: it equals one bound after the batch. Its states apply through the
motion's targets passed on the animator-only path (`StateInstanceBehavior::play_on`,
`advance_on`, `apply_on`): their animation instances, a transition's reset, a
blend's reset, keyed callbacks, and a hold resolve slots, not the table. A
state that writes a reset when made, a one-dimensional blend's, is made on the
targets (`CoreCapabilities::layer_state_make_animator_instance`), so it never
reads the table, where a slot names some other object. In the one advance an
animator advances as a host's machine does each frame: by the elapsed time on a
new frame, or on any advance that carries time, then up to five state changes
the advance settles into (`try_change_state_on`, then an advance of 0, as
`advance_and_apply_view_models`). The advances of no time a frame repeats after
its first leave it where it is. It never ends by itself; `End` stops it. A
quiet animator settles, and an input or a bind wakes it.

`Bind { motion, slot, object }` (buffer tag 9, `NUX_SCENE_COMMAND_TAG_BIND`)
fills slot `slot` of a playing motion, linear
or animator, with `object`, in place of what it held. It writes the marks of
what the definition keys on that slot, as `Play` does, and so asks for the
rebuild; the motion does not restart, and its next advance applies to the
object the sample at the motion's own time. A reset reads each slot's value
when written and skips a slot with no object, so an animator's transition
reset and blend reset are written again on a bind, keeping what they read of
the other slots and reading the bound one then
(`RuntimeStateMachineInstanceHandle::targets_changed`, the one place that
rebuilds what an animator built from its targets): from the bind on, the
animator equals one played with the slot filled. Upstream has no bind, so
there is no hook of its to match. Refused: a slot out of the list
(`SlotOutOfRange`), an object lacking a property keyed on the slot
(`TargetLacksProperty`), a motion never played (`NoSuchMotion`) or not playing
(`NotPlaying`).

`Input { motion, input, value }` (buffer tag 10, `NUX_SCENE_COMMAND_TAG_INPUT`)
sets an animator's bool or number input;
`Fire { motion, input }` (buffer tag 11, `NUX_SCENE_COMMAND_TAG_FIRE`) fires
its trigger. `input` is the input's definition
part id. Refused: a motion never played (`NoSuchMotion`), not playing
(`NotPlaying`) or linear (`NotAnAnimator`); an id that is not one of its
machine's inputs (`NotAnInput`); a value of the other kind, or a `Fire` of a
bool or a number (`WrongInputKind`); a number that is not finite
(`InputNotFinite`). The input is read at the next advance, as a host's is.
Neither rebuilds. Motions and inputs are named by `CommandId`.

An animator's `Play` pays one rebuild (the marks); each advance pays what a
host's machine with no listeners pays, plus a slot lookup per keyed object.
`artboard_animators_tests.rs` is the proof: a machine with every kind of part,
made by command, equals the file's own machine instance frame for frame given
the same inputs at the same times (everything the linear oracle compares, and
each layer's state and the state it mixes from).

Not built here: listeners and
events from an animator. Exits (3d) are the next section; an exit plays a
`LinearAnimationInstance` on its own `MotionTargets` (`set_targets`), as a
`Play` does. A `Play`, `Bind` or `Set` aimed at a leaving box, or at one inside
a leaving box, is refused (`Leaving`), as a `Set` is.

Stage 3c's refusals have their codes (`batch_problem_code`):
`OwnerOfWrongKind` 67, `NoEntryState` 68, `StateOutOfRange` 69, `InvalidHold`
70, `NoSuchInput` 71, `InputOfWrongKind` 72, `NotAnAnimator` 73, `NotPlaying`
74, `NotAnInput` 75, `WrongInputKind` 76, `InputNotFinite` 77, `TooManyLayers`
78; 65 and 66 are taken by `IdNotAboveMark` and `NoSuchPhysics`. `SlotEmpty`
(56) remains for exits and `PlayFollow`: a `Play` may leave a slot empty for a
later `Bind`.

The proof is `artboard_motions_tests.rs`. It replays the animations of the
same sources as the tree oracle (`translate_in` cuts the artboard's records at
its first animation, keeps its interpolators in the prelude, and leaves its
state machines out): each animation, made as a definition by command and
played on the objects its keyed objects name, against the file loaded with
that animation alone, frame for frame, comparing the snapshot (tree, draw
list, dependency order, dependents, layout frames, recorded frame), every
keyed value, every target's world transform and opacity, and the keyed
callbacks. Sequences: fixed 1/60 s frames, an irregular run with zero steps,
steps across the ends under one shot, loop and ping-pong, a late play after
idle frames, and the interpolators made by the batch. Beside it: a dropped
target with no machine bound, a moved target, the marks, every refusal
restoring exactly, the rebuild counter flat while motions play, every
definition kind's `Set`s read back or refused, and the player's report; a
one-shot over no frames, an id key frame naming a dropped object, a motion on
a static page, and the keyed callbacks of a linear page with settle passes
against the file's animation.

### A batch through a driver round

Stage 1d (UNIV-7604). Outside the crate, `Artboard::apply_commands` is
crate-only; the one route a batch takes into a live instance is a host
driver's round: `SceneWriter::apply_commands` (values) or
`SceneWriter::apply_command_buffer` (bytes), and in C
`nux_scene_writer_apply_commands`. The target is a `SceneObject` naming an
artboard instance: the player's own (local id 0, no path), or a nested
occurrence's or keyed row's (local id 0 at the end of its path). Loaded
indexes are that instance's table slots, the local ids its other writes take.
A batch that applied counts as a change, so the round's settle lays the
instance out before the frame is drawn, as for any other write; a refused
batch is no change.

A host names an object a batch created by the id the batch gave it:
`SceneObject::created(path, rows, id)`, and in C a `NuxSceneObject` whose
`object_kind` is `NUX_SCENE_COMMAND_OBJECT_ID`, the kind a command buffer
names a created object by, with the id in `created_id`.
Every write, reset, row call, instance replacement and read (island frames,
text field looks, text copy, semantic node lookup) resolves an object through
one function (`object_in`, page_player/driver.rs): a loaded object by its
slot, a created one by its id while it lives. A dropped id, or one never
given, is `NotFound` (C `NOT_FOUND`). A created box that is leaving, or an
object within one, is still live until its exit ends, and answers as a
loaded one leaving does: its island frame is the frame it is drawn at, held
where it stood when it began to leave, with its exit's opacity; it has no
semantic node (`NOT_FOUND`), as a leaving box is out of the semantic tree; a
text field within it keeps its look and its text.

Through a page, a batch drops and moves as it does anywhere: every page
player's machine binds the page's root artboard, and every keyed list's
machine binds its row, and each follows the batch (stage 2, above). A player
with no machine (a static page) takes them too. A drop that starts an exit
is still refused there (`DropWhileStateMachineBound`, code 27, now for that
drop only; "Exits", below). The refusal code 40, which named a move refused
while a machine was bound, is retired.

A box created in a round takes its measured size in that step (UNIV-7661).
The round's first settle can lay a new box out before its content's
transforms are known (a shape's path transform, which a box's measure reads,
comes one update later; "Known: measured size arrives one advance late",
below), and its second settle then measures it right. A layout transition on
its style would glide from the first, stale size. So a box a batch creates is
marked (`LayoutData::set_created_in_round`) and takes its layout without
transition in every bounds update until the step's last settle; the mark ends
with the step's drive (`CreatedInRound`). Appearing is not a move or a
resize. The test without the mark saw widths 80, 80, 88, 96 over four steps;
with it, 160 each time. After its step a created box glides as any box does.

The byte form (`page_player/command_buffer.rs`, `encode_commands`,
`decode_commands`). A buffer is a 24-byte header (the magic `NXCB`, the
revision, the exact length, the schema digest) and then one self-sized,
four-aligned record per command; the module documents every byte, and
`a_buffer_is_laid_out_as_documented` pins one, and
`the_motion_records_are_laid_out_as_documented` the motion records. Every
command has a record (tags: `Create` 1, `Set` 2, `Drop` 3, `Move` 4, `Play`
5, `End` 6). A definition part is a `Create` whose parent reference is none;
a `Drop` with an exit is the `Drop` record followed by the exit's motion,
which is what a `Play` record holds after its motion id: the definition's
reference, a `u32` target count and a reference per slot (none for an empty
one). The encoder is one match over `Command` with no other arm, so a command
added to `Command` does not compile until it has a record, and
`every_command_and_value_kind_round_trips` holds a batch of every form
(`FORMS`, by an exhaustive classifier) and checks each is there. The format
grows by new tags or new lengths of a record, never by a new meaning for
bytes a record already has, so the revision stays 1: a buffer written before
these records reads as it did, but for a `Create` with no parent, a buffer
refusal (missing reference, code 12) before and now a definition part, which
for a tree kind is the engine's `ParentMissing` (47). A runtime older than a
record refuses a buffer holding it whole (unknown tag, or a `Drop` longer than
its element). A buffer decodes into the same `Command` values, so the two
routes have one check and one apply, and answer the same:
`a_batch_as_bytes_equals_the_batch_as_values` compares every qualifying
oracle source's whole build, late create and drop on both routes (receipt or
refusal, and the whole snapshot);
`every_command_form_as_bytes_equals_the_batch_as_values` does so for a
batch of every form, with its frames and ended motions;
`each_motion_and_exit_refusal_is_the_same_through_bytes` gives each motion
and exit refusal (codes 47 to 64) the same code on both routes and through a
driver round; and every test that applies through the tests' `Live::apply`
goes through bytes, motion and exit tests included. A buffer is a
compiler's output, so a malformed one is refused whole, before any command
is read, naming its byte and record: each malformation has a stable code
(`DecodeProblem::code`, the refusal table in
`a_malformed_buffer_is_refused_whole_with_its_byte_and_record`). The schema
digest is a hash of the schema the runtime reads commands by (every type key
and name, and each property's key, name, declared type and field kind); a
buffer made against another is refused whole, naming both digests, since its
keys may mean something else here. The format holds no bound of its own past
what its fields can hold: a text's or bytes' length is the record's `u32`,
and a target count is checked against the record's length before anything is
kept for the targets (`a_malformed_motion_record_is_refused_whole_with_its_byte_and_record`).
What the engine does with a value it does on both routes alike: a value
past a limit the engine keeps is held there, never refused. Mutated buffers
(fixed seeds) are refused whole by the decoder or the engine, leaving the
instance as an untouched twin, or applied whole; nothing panics.

The answer (`CommandRefusal`): the target names nothing (`Target`, C
NOT_FOUND), the engine refused a command (`Batch`, with its index), or the
buffer is malformed or of another schema (`Buffer`, with its byte offset). In
C `NuxSceneCommandOutcome` carries the kind (`NUX_SCENE_COMMAND_REFUSAL_*`),
the problem's stable code, the command index and byte offset when known, the
reason in words, and for a batch that applied the receipt: the created ids,
the dropped and moved objects (`NuxSceneCommandObject`), the revision and
whether it rebuilt, and the motion ids it played and ended (`played`,
`ended`, appended after `moved_count`; an outcome as large as the one before
them, `NUX_SCENE_COMMAND_OUTCOME_MIN_SIZE`, is written up to `moved_count`
and not past it). Its views live until the `drive` call returns. A call
with no outcome or one too small applies nothing, and a call after the turn
finds no writer (HANDLE_MISMATCH).

Stage 2's proof is `artboard_commands_machine_tests.rs`: a machine bound
before a batch equals one bound right after it on the same tree, for a
`Create`, a `Drop`, a `Move` and a `Set` of the first two elements of each
qualifying source (bound to a machine with no listeners) and of each CSS
scene that holds a state machine (bound to it), two tests, taking the first
scene of each CSS test (a test imports one scene per case it checks; every
scene would not fit the unit test target's time). They
compare by the hits as tree places in order, by each listener group's mark
of CSS content, by what a grid of points hits,
listens to, is covered by and scrolls, and by what a script of presses,
drags and scrolls reports, takes and scrolls, with the focus after it. A
press whose target is dropped reports nothing; one whose target moves lands
in its new place; a press and a scroll drag go on across an unrelated batch;
a keyed target dropped mid-transition and under a blend state applies
nothing; a seeded sweep of creates, drops and moves with taps between
keeps the bound machine equal to a fresh one; the two things the scene
oracle found stay fixed (a text link under a machine bound after a frame, a
scroll's new viewport after a move); a field, a listened box and a scroll's
viewport moved out of their last CSS box are translated content (the field
focuses on press); and a scripted drawable whose script came to want text
registers its keyboard group for text.

### Exits

Our layer (UNIV-7710, stage 3d; `artboard_motions.rs` and
`artboard_commands.rs`). `Drop { element, exit: Some((definition, targets)) }`
drops a layout box after an exit plays on it. The exit is a `LinearAnimation`
made by command, given with its targets by slot as a `Play` gives them, and
checked by the same rules (`NotAMotionDefinition`, `SlotOutOfRange`,
`SlotEmpty`, `TargetLacksProperty`), a definition part among them refused first
(`DefinitionIsFixed`), as for a `Play`. Each target must be the box or under it
(`ExitTargetOutside`): what the exit keys goes with the box. The drop itself
is checked as a drop is, at once, and a bound state machine refuses it
(`DropWhileStateMachineBound`, since stage 2 for a drop that starts an exit
only: a machine's hit lists do not yet leave a leaving box out), and so does
a drop inside another drop of the batch.

References across removals. A batch removes in units, each at a time of its
own: its plain drops together, now; each box it starts leaving, when that
exit ends; each box already leaving, when its exit ends or a drop of a box
above it takes it (a box can start leaving around one already leaving, which
is then a unit of its own, as it may end first). The check reads one list of
references, `check_cut_references`: each table-id property (`table_id_keys`)
of a live object naming an object of the table. A unit is read against
everything outside it, the other units and the boxes already leaving
included. A holder that stays naming an object a unit takes is a cut unless
its kind reads the id at each use (`id_read_again`); a holder a unit takes
naming an object that stays is a cut if it registered itself on that object
(`registers_on_named`); both are `DropCutsReference`. A holder and a named
object in two different units are a cut if either going first would be one,
since which goes first is not known at the batch: `ExitSplitsReference`,
with what to do instead (one exit on a box holding both, or a drop of both at
once). Only references with a side in a unit the batch makes are read; the
error is for the latest command whose unit takes a side.

So the engine's own batch at an exit's end is never refused for a
reference: after a box starts leaving nothing names it or anything in it, so
every reference touching it was read when it or its other side began to go,
and the end makes no new unit, it only drops one, alone or with the others
ending in the same frame, which joins units and never splits one.

One fact says a box is leaving: a flag on the box
(`LayoutComponent::is_leaving`), set when its exit starts and gone with the
box. One owner keeps it, the exit owner (`mod exits` in
`artboard_motions.rs`), which also holds each leaving box's exit (its pose,
whether it ended, how its drop names the box); the list of exits is the index
of the leaving roots, every box that is itself leaving, outermost or not. The
owner's two operations change the flag and the entry together: an exit's
start (`Exits::start`, in the batch's motion step; a batch is checked whole
before any of it applies, so a refused batch reaches neither) and the drop
(`Exits::dropped`, after a batch's drops). Each ends by asserting that the
flagged boxes and the listed ones are the same set. Nothing else sets the
flag (`LayoutComponent::set_leaving` takes an `ExitOwner`, which only the
owner makes), and nothing outside the owner asks the list whether a box is
leaving: that is the flag, or the owner's leaving roots
(`CommandTree::leaving_roots`); the list answers only exit state.

From that batch's rebuild the box is leaving:

- layout: the box is out of its parent's layout children
  (`layout_providers_children_with_solo` skips it, the one walk solve, bounds
  commit, cascade and style sync read), so its neighbors reflow on the next
  layout as if it were gone. Its parent's children are synced again, as for a
  drop. It and every box in it keep the frames they are drawn at for as
  long as it leaves (docs/CSS_LAYOUT.md 4.6). Holding is a state read where
  layout happens, not a step taken once: the one solve and commit of an
  artboard (`Artboard::sync_style_changes_with_update_handle`, which every
  update pass, a nested artboard's own included, goes through) solves
  nothing for an artboard mounted in a leaving box; a box's and a
  participant's transition step (`advance_component_occurrence`), the jump
  to the target on new dirt (`interrupt_animation_occurrence`) and a host's
  reset (`reset_in_place_occurrence`) pass over a box in one; so a
  transition in flight, smoothing included, stops where it is drawn and
  nothing moves or resizes it. The page's own solve never reaches the box,
  which is out of its parent's layout children. Taken out of them, it keeps
  every solved layout output it had when it began to leave (its solved
  frame and padding among them), and so does everything in it, across
  mounts: its content is drawn from them, a nested artboard fitted into its
  content box and its content's offset in it. A node out of its parent's
  layout otherwise forgets its solve, as Yoga's removal does; one function
  says what leaving keeps (`LayoutComponent::forget_solve_out_of_layout`).
  The boxes of an artboard it
  mounts, a nested artboard's or a list row's, are among its boxes: their
  frames are held with it, while the mounted artboard's own animations and
  state machines play on (spec 5.5, point 2);
- the tree: it stays where it is. It moves with its parent, keeps its place
  in paint order and draws as its exit plays on it;
- hits: `Artboard::hit_test` skips every drawable at or under it, read only
  while some box of the instance is leaving. A nested artboard in it is
  skipped with it, so the walk never enters what it mounts; a list takes no
  hit there at all;
- focus: `FocusData::is_eligible_for_focus_traversal` refuses every record
  in it, a mounted artboard's or row's included, so it takes no focus and is
  no traversal stop; focus it held moves as from a box that hides
  (`drop_focus_if_focus_target_hidden`, run once by the batch);
- semantics: `SemanticData::is_excluded_from_semantic_tree` leaves out every
  record at or under it in its artboard, and `SemanticManager::is_hidden_node`
  leaves out the boundary node of every artboard mounted in it, a nested
  artboard's or a list row's, with all it holds; the batch asks for one
  structure refresh.

One question answers all of them, `LayoutComponent::is_within_leaving`: a
walk up the parents to the artboard, then on from the component the artboard
is mounted in (read from the artboard's dirty state, never borrowing the
artboard), artboard by artboard. Focus and the semantic boundaries ask it
whole. The hit walk, a semantic record and the end of an exit ask its part in
one artboard (`is_within_leaving_in_artboard`): the hit walk enters a mounted
artboard only through its host, a record's artboard is answered for by its
boundary node, and an instance's exits end with its own boxes. A box's layout
children and a scroll's items are its own children, so the layout and the
scroll read only whether a child is itself leaving (`is_out_of_parent_layout`).

The batch check asks the same question of the tree as the batch will leave
it, as it asks every question about ancestry (`artboard_command_check.rs`).
The leaving roots come from the exit owner
(`CommandTree::leaving_roots`); what is leaving is every object at or under
one of them, and what starts leaving every object at or under a box a `Drop`
with an exit names, both read through the planned tree
(`TreeAfter::objects_within`), as what a batch drops is. A leaving box stays
in the planned tree where it is, as it stays in the live tree until it is
dropped: nothing the batch does can place anything under it or move it, as
nothing names it, so no other answer of the planned tree changes.

Nothing names a leaving box again, nor anything under it: a `Set`, a `Move`
(the leaving box or something moved beside or under it), a parent, an
`after`, a target, an id value and a `Drop` are refused with `Leaving`, in the
batch that starts the exit and in every later one; a `Drop` with an exit is
refused with `ExitWhileLeaving`. An exit's own targets are read as the tree
stands before the batch: what its drop starts leaving is taken, what an
earlier batch started leaving is refused with `Leaving`. Every name but a
drop's resolves through one rule (`standing`: live and not leaving before the
batch); a command's names add the batch's own drops and exits to it
(`named`), an exit's targets do not. A `Drop` is refused too because
otherwise the same command would succeed or be refused depending on whether
the exit had ended, and a batch's result would depend on animation timing. Only the
engine's own end batch names a leaving box (`apply_exit_ends`).

A producer takes a leaving box away early through a live box it is in: a
`Drop` with no exit of that box drops it and everything under it in that
batch, with one rebuild, and the inner exit is forgotten. A `Drop` with an
exit of that box starts its exit; the inner exit plays on as part of it.
When the inner exit ends first it drops nothing (its box is within a leaving
one) and its box holds the last pose its exit gave it; when the outer exit
ends, one engine batch drops the outer box and the inner goes with it. When
the outer exit ends first, that same batch takes the inner box, its exit cut
short and forgotten. A leaving box with no live box above it that can be
dropped goes only when its exit ends: one directly under the artboard (a drop
of the artboard is refused, `DropRoot`), one whose parents up to the artboard
are groups that are not boxes (`DropNotLayoutBox`). A looping or ping-pong exit
is refused (`ExitLoops`): it has no end, so its box would never go, and
holding it at a chosen end would make the same definition mean one thing
when played and another as an exit. A one-shot exit over no frames is taken,
as a played one is: the box leaves with its batch, the exit ends at the first
advance (one of no time included), and the box is dropped right after it, so
it is never drawn leaving.

The exit is a motion of the engine's own, owned by the exit owner beside the
roster of played ones, never in it. It has no motion id, `End` does not name it, and
nothing reports its end. It advances inside the one advance, after the played
motions, and applies at full mix. Other motions playing on the box are the
producer's: they go on until it ends them or the box is dropped.

An exit holds its last pose until its box is dropped. Ordinary motions are
the roster's and exits are the exit owner's, and one place decides the order
between them, `Artboard::advance_motions_handle`: exits apply after the played
motions, in the order their boxes started leaving, for the box's whole
leaving life. An exit that ended is no longer advanced, but it applies its
end pose on every advance, so an ordinary motion keying the same property
never shows through. That covers a box retained after its exit ended: one
in a leaving box whose own exit ended first, which goes with the box it is
in, and an outermost box whose drop at its end were refused.
Neither a `Set` nor any other command changes what the exit holds: a later
batch naming the box or anything in it is refused (`Leaving`, above), read
from the same owner's leaving roots.

The end. When the exit reaches its end the engine drops the box at the
instance's next batch point. With no driver that is right after the advance
(`Artboard::advance_internal_handle`, `drop_ended_exits`): every exit that
ended in that advance drops in one batch of the engine's own
(`apply_exit_ends`), so the rules, the receipt and the indexes that prune by
it are the ones a producer's drop has. Its id is then refused, as at or
below the mark (`IdNotAboveMark`), as any dropped id is. A state machine bound since the exit began does not
refuse that batch: it follows it, as after any drop (stage 2, UNIV-7709).
Were that batch refused, the box would stay leaving, drawn at its exit's
last pose, and every later advance would try again (one check, no
rebuild). A leaving box counts as a motion
playing (`Artboard::has_playing_motions`, which counts exits): on every
page a step after which a box still leaves keeps going and is not settled,
a step of zero time included, and a static page advances by the step's
elapsed time, so an exit there ends. The step the box is dropped in settles. A refused drop
would keep the page advancing and unsettled.

Owed time. An exit, as a played motion, is work its instance owes. The
instance keeps one flag, written by one writer when a motion or exit starts
or ends (`note_owed_time`), and `Artboard::has_playing_motions` reads it
(`RuntimeArtboardDirtyHandle::owes_time`) for the page's continuation, its
settle and a static page's clock, as above. It answers for the instance the
batch reached, the page's own artboard; what an instance it mounts owes is
not counted. An exit owes time while it plays, and once it ended while its
drop waits (the next advance drops it, or would retry a refused drop). One that
ended in a leaving box owes none of its own: it only holds its pose, and the
exit above it owes the time until both go (`Exit::owes_time`).

Left for later, UNIV-7888 (time owed by a mounted instance): a batch applied
to a nested artboard's or a list row's instance through the Rust API gets
its exit and motion time only while its host advances it. Under a paused,
hidden or sleeping host (a collapsed nested artboard, a collapsed list, a
row asleep or put to sleep by a live move) it gets none, and the page does
not count it: a static page passes it no time and a page may settle while
it is owed. Nothing refuses such a batch. No product route reaches a mounted
instance until the path-addressed writer. The report of a motion ending on a
mounted instance waits for the same issue.

What it costs. The batch that starts an exit pays one rebuild and moves the
tree revision, as a drop does. Each advance pays the exit's advance and apply,
as a played motion's. Hits pay a walk up the parents of each drawable tested,
only while a box is leaving. The end costs one rebuild on the frame the exit
ends: one batch of the engine's own, however many exits end on that frame.
A bound state machine derives its tree part again on that frame, as after
any batch that drops (stage 2, UNIV-7709). An exit still starts only with no
machine bound: a bound machine refuses the drop that starts it.

Not built here: a `Move` of a leaving box
(refused by name, `Leaving`), and the machine's hit lists while a box leaves.
Stage 2 built the gone-target rule and the machine following the end's drop;
it left the hit lists for later: the derive does not yet leave a leaving box
out, so the drop that starts an exit stays refused while a machine is bound.

In a buffer (stage 3e) a `Drop` with an exit is the `Drop` record with the
exit's motion after the element (see "The byte form" above). Stage 3d's
refusals keep their codes (`batch_problem_code`): `Leaving` 60,
`ExitWhileLeaving` 61, `ExitLoops` 62, `ExitTargetOutside` 63,
`ExitSplitsReference` 64.

Scrolling. A leaving child of a `ScrollConstraint` is no scroll item: the
items (`layout_children`, which give the scroll extent and the snap points)
leave it out, so they equal the tree without it, while it stays registered
(`registered_children`) and so still scrolls with its siblings until it is
dropped. Both lists are built by `build_dependencies` in the rebuild, which
the batch that starts the exit runs after the box is marked leaving, so they
are right in that batch. `LayoutComponent::is_out_of_parent_layout` is the
one rule both layout and the item list read.

Left for later: spec 5.5's sized exit. Today an exit that keys width or
height (or any layout key) on the leaving box changes nothing it draws: the
box and its boxes keep their last frames until it is dropped.

The proof is `artboard_exits_tests.rs`, all with no state machine bound but
the refusals that need one. The neighbors of a leaving box against the tree
without it, frame for frame, and the whole instance once it is dropped; the
leaving box against the same definition played on a box that stays, the whole
drawing when it is last in its row and its frame, place and opacity in the
middle; a nested artboard fitted into a padded leaving box's content box,
drawn at its scale and place in the box on every frame of an exit that
slides the box; hits, focus traversal, focus and semantics against the tree
without it, and focus refused; the scroll items without it; the end with one
rebuild, nothing reported and its id refused below the mark, several ends in
one batch, an exit over no frames, and an exit on a static page; a box leaving
inside a leaving box, with the inner exit ending first and with the outer
ending first; a parent moved under a leaving box; a drop of its parent
mid-exit taking it at once; an end under a machine bound since the exit
began, which drops the box, settles, and leaves the machine and the drawing
equal to a machine bound to, and the drawing of, the tree with the box
dropped outright; every
refusal restoring exactly, a `Drop` of the leaving box among them; a
rebuild mid-exit changing nothing; boxes mid-transition, the boxes of a
mounted artboard included, holding their frames, and a nested artboard in
a leaving box holding its frames while its own motion changes a layout
style; an exit target that is a definition part refused; and a pooled row
reused for a new item carrying no leaving state. The leaving boxes are part
of the tree oracle's snapshot and of the rebuild oracle's lists.

### Motion that follows a scroll

Our layer (UNIV-7604; `animation_follow.rs`, `artboard.rs`, `artboard_motions.rs`,
`artboard_commands.rs`, `page_player/command_buffer.rs`, `crates/nux-capi/src/player_driver.rs`).
An `AnimationFollow` links a `LinearAnimation` to a `ScrollConstraint` so each
advance seeks the animation to the time matching the source's scroll position
instead of advancing on elapsed time. Active only on CSS-mode content
(`Artboard::is_css_mode()`): a file not in CSS mode imports and keeps the record
as inert data and never refuses it.

Schema keys (`defs/nuxie/animation_follow.json`, `defs/nuxie/README.md`):
`AnimationFollow` takes type key `60006` (extends `Component`) and property keys
`animationId` (`60038`, `Id`, default `u32::MAX`), `sourceId` (`60039`, `Id`,
default `u32::MAX`), `axis` (`60040`, `uint8`, `0` = y, `1` = x), `rangeUnit`
(`60041`, `uint`, `0` = points, `1` = fraction), `rangeStart` (`60042`,
`double`, default `0.0`), and `rangeEnd` (`60043`, `double`, default `0.0`).
Type key `60007` is `DragSource` (see "Motion that follows a drag" below).

Source query and mapping (`animation_follow.rs`): a source answers
`FollowSample::Absent`, `FollowSample::Unconstrained`, or
`FollowSample::Sample { position, travel }` along `axis`. A `ScrollConstraint`
reads as `Absent` when it is dead, collapsed (`Component::is_collapsed`, such as
under `display: none`), or inside a leaving box
(`LayoutComponent::is_within_leaving_in_artboard`); `visibility: hidden` does
not collapse it, so it still answers. On an unconstrained axis it returns
`Unconstrained`. Otherwise `position` is `-clamped_offset_x()` or
`-clamped_offset_y()` and `travel` is `(-max_offset_x()).max(0.0)` or
`(-max_offset_y()).max(0.0)` (both in points, increasing from `0` as content
scrolls). For `points`, the value is `position`; for `fraction`, it is
`position / travel` (or `0.0` progress when `travel <= 0.0`). Progress is
`((value - rangeStart) / (rangeEnd - rangeStart)).clamp(0.0, 1.0)`. Any absent
or unconstrained source, degenerate (`rangeStart == rangeEnd`) or non-finite
range, or unknown axis/unit evaluates to progress `0.0` (the start of the
animation's range) with no ease. Time maps linearly across
`LinearAnimationInstance::follow_time_bounds()` (`[workStart / fps, workEnd / fps]`
when `enableWorkArea` is set, else `[0, duration / fps]`), ignoring `loopValue`
and `speed` sign, and applies at mix `1.0`.

Scene-file route and frame order (`artboard.rs`): during
`Artboard::initialize_handle`, a CSS-mode instance collects its `AnimationFollow`
records (`init_follow_links_handle`), resolves `animationId` into the artboard's
animation list (skipping links whose `animationId` does not resolve), and owns
one `LinearAnimationInstance` per link. `AnimationFollow.sourceId` is resolved
from the artboard's object table at each advance (classified as
`IdRead::AtEachUseReadOnly` in `IDS_READ_AGAIN` in `artboard_commands.rs`), so an
absent, non-source, or dropped `sourceId` reads as unconnected (progress `0.0`,
no ease), `check_cut_references` allows dropping the source or an ancestor box
with or without an exit, and `Set` on an existing scene-file record remains
refused (`resolved_only_at_attach`). On every advance,
`Artboard::advance_follows_handle` runs inside `Artboard::advance_internal_handle`
after the advancing-component loop (so scroll physics and gestures have updated)
and `drop_ended_exits`, and before the update pass. Follow links and follow
motions do not advance on elapsed time, do not hold the host clock open
(`Artboard::owes_time` and `Artboard::has_playing_motions` ignore them), and
never queue `motion_ended`.

Leaving targets (UNIV-8055, working choice for Levi): while a box is leaving
with an exit, the exit owns every property the exit keys and follow links and
follow motions do not write those properties; followed properties that the exit
does not key keep following during the exit, and boxes that are not leaving are
unaffected. One function (`Artboard::exit_owned_properties` in
`artboard_motions.rs`) answers which property keys active exits own for a target,
read by `LinearAnimationInstance::apply_follow` via `apply_skipping` and
`KeyedObject::apply_cells_skipping` only when the instance has active exits.
Regular `LinearAnimationInstance::apply` is unchanged.

Command route, buffer records, and C edge (`artboard_motions.rs`,
`artboard_commands.rs`, `artboard_command_check.rs`, `command_buffer.rs`,
`crates/nux-capi/src/player_driver.rs`):
- `Part::Follow` is an `AnimationFollow` created with `parent: None, after: None`
  directly under a `LinearAnimation` definition (at most one per definition,
  refused with `DuplicateFollow` code `79`). `animationId` and `sourceId` are
  not settable on a definition part (`FollowDefinitionPropertyNotSettable`, code
  `80`); `parentId` is refused (`ParentIdNotSettable`, code `13`); `axis` and
  `rangeUnit` must be `0..=1` (`ValueOutOfRange`, code `16`); `rangeStart` and
  `rangeEnd` must be finite (`NotFinite`, code `17`) and unequal
  (`FollowRangeEmpty`, code `81`). A follow definition cannot be played with
  `Command::Play` or used as a `Drop` exit (`FollowDefinitionRequiresPlayFollow`,
  code `82`), and a definition without `Part::Follow` cannot be played with
  `Command::PlayFollow` (`DefinitionHasNoFollow`, code `83`).
- `Command::PlayFollow { motion, definition, targets, source }` (buffer tag `7`,
  `NUX_SCENE_COMMAND_TAG_PLAY_FOLLOW`) requires a CSS-mode artboard instance
  (`NotCssMode`, code `84`), takes its motion id from the instance's `IdMark`,
  validates targets as `Play` does, checks `source` (when `Some`) is a live,
  non-leaving, non-definition `ScrollConstraint` (`NotAFollowSource`, code `85`,
  or `DefinitionIsFixed` / `NoSuchObject` / `BeingDropped` / `Leaving`), and
  records `motion` in `receipt.played`.
- `Command::BindSource { motion, source }` (buffer tag `8`,
  `NUX_SCENE_COMMAND_TAG_BIND_SOURCE`) requires CSS mode (`NotCssMode`, code `84`)
  and a live follow motion (`NotAFollowMotion`, code `86`), rebinds or unbinds
  (`None`) its source, and sets `BatchApplied::source_rebound` so a standalone
  rebind settles in a page-player driver round.
- `Drop` of a source (or an ancestor box holding it) is not refused on either
  route: scene-file `AnimationFollow.sourceId` is `IdRead::AtEachUseReadOnly`
  and resolves the emptied slot as absent, while `Artboard::remove_objects`
  unbinds dead sources on command-route follow motions. When the drop carries
  an exit, the source is leaving from the frame the drop applies and reads as
  absent immediately. `Command::End` stops a live follow motion and reports it
  in `receipt.ended`.

Rive-made and non-CSS files: a Rive-made file writes no Nuxie keys and carries
no `AnimationFollow` records, so `Artboard::animation_follows` and
`Artboard::follow_links` remain empty `Vec`s (zero heap allocation),
`command_tree` is `None`, and `init_follow_links_handle` and
`advance_follows_handle` return immediately with no allocations or draws. A
hand-made non-CSS file that carries `AnimationFollow` records allocates those
core objects in the arena and lists their handles in `Artboard::animation_follows`
during setup, while `init_follow_links_handle` sees `!is_css_mode()`, does not
clone `animation_follows`, allocates no `SceneFollowLink` or
`LinearAnimationInstance`, leaves `follow_links` empty, and does nothing on
advance.

Left for later: see "Motion that follows a drag" below for `DragSource` (`60007`).

The proof is `animation_follow_tests.rs` (unit sampling/mapping, scene-file
vertical/horizontal points/fraction, reversed range, work area, `loopValue`
ignored, zero travel, unconnected, collapse vs `visibility: hidden`, multiple
followers and multi-target animations, and non-CSS invariance),
`artboard_follow_tests.rs` (command-route axes/units, unconnected, collapse,
leaving box with exit, dropped then rebound with `BindSource`, standalone
driver-round settle, scene-file source drop with and without an exit matching
the command route, leaving target yielding exit-keyed properties while keeping
other followed properties on both routes, scene-file against command-route
oracle on recorded draw streams and layout frames, and every refusal by name
and code), `artboard_commands_buffer_tests.rs` (byte layouts for tags `7` and
`8`, malformations, refusal codes `79..=86`, round trip, and buffer fuzzing),
and `crates/nux-capi/src/scene_commands_tests.rs` (C edge follow batch and
refusal codes).

### Motion that follows a drag

Our layer (UNIV-7983, tracker UNIV-7604; `drag_source.rs`, `animation_follow.rs`,
`page_player/transition.rs`, `mechanical_port/source/layout_component.rs`,
`mechanical_port/source/constraints/draggable_constraint.rs`,
`mechanical_port/source/listener_group.rs`, `page_player.rs`,
`crates/nux-capi/src/lib.rs`). A `DragSource` is a Nuxie-owned component attached
as a child of the dragged `LayoutComponent`. It recognizes a swipe gesture on its
declared axis, applies a held translate at draw without mutating the element's
authored `x` or `y`, reports committed swipes on the player step result, springs
back to rest on release, cancel, or exit, and serves as a live follow source for
`AnimationFollow`, `PlayFollow`, and `BindSource`. Active only on CSS-mode
content: a file not in CSS mode imports and keeps the record as inert data and
never refuses it.

Schema keys (`defs/nuxie/drag_source.json`, `defs/nuxie/README.md`):
`DragSource` takes type key `60007` (extends `Component`) and property keys
`axis` (`60044`, `uint8`, `0` = y, `1` = x, default `0`), `armedPositive`
(`60045`, `bool`, `+x` right on `x` and `+y` down on `y`, default `false`),
`armedNegative` (`60046`, `bool`, `-x` left on `x` and `-y` up on `y`, default
`false`), and `travel` (`60047`, `double`, declared travel in points for
fraction-unit follow ranges, default `0.0`). On the command route, creating a
`DragSource` requires a new `LayoutComponent` parent (`ParentNotNew` or
`ParentNotLayoutBox`), `axis` accepts `0..=1` (`ValueOutOfRange`), `travel`
requires a finite non-negative number (`NotFinite` or `ValueOutOfRange`), and
all four properties are `SetClass::Value` (changing `axis` clears any active
drag or spring-back and zeroes the old axis offset on the parent box). No new
command tags or refusal codes were added; `NUX_SCENE_COMMAND_SCHEMA_DIGEST`
updated to `0x2c44e83a48c03a93`.

Swipe gesture, held translate, and spring-back (`drag_source.rs`,
`layout_component.rs`, `page_player/transition.rs`):
- `ListenerGroupProvider::DragSource` registers CSS-mode `DragSource` records
  through `DraggableConstraintListenerGroup` with `claims_on_press() = false`
  and `is_opaque() = false`, so drags arbitrate against taps and scrolls using
  the existing CSS drag-owner rules. A press moving under `10.0` points on the
  drag axis stays a tap; moving at or past `10.0` points claims the drag
  (recording the pointer in `taken_pointers`), except a diagonal move whose
  perpendicular component is larger defers when an enclosing CSS scroll starts
  on that delta (`css_scroll_around_starts`). On the same axis inside a scroll,
  the innermost `DragSource` wins.
- While held, presented displacement follows the finger 1:1 up to `64.0` points
  and `0.2x` past `64.0` (`sign * (64 + 0.2 * (|d| - 64))`). The offset is
  stored in `LayoutComponent::drag_offset` and composed outermost in
  `build_own_transform` and `own_transform_sized` (excluded from
  `own_transform_at_rest` and `own_transform_at_rest_sized`), never writing
  authored `x` or `y`.
- Each `DragSourceProxy` tracks one owning pointer at a time (`owner_pointer`);
  presses, moves, lifts, exits, and cancels from any other pointer are ignored
  while the first holds the gesture, and a duplicate press from the owner ends
  any active drag into spring-back before starting fresh.
- On pointer lift (`Up`) at or past `64.0` points in an armed direction, the
  machine records one `SwipeReport { object, path, rows, direction }` (where
  `object` names the parent `LayoutComponent` as a command names it, `path` and
  `rows` name the hosted nested artboards and keyed list rows from the root
  artboard to its instance, and `direction` is `Right`, `Left`, `Down`, or
  `Up`). Release speed plays no part. Unarmed directions move visually while
  held and never report.
- On lift, cancel, or pointer exit, `DragSource` springs back to `0.0` via the
  parent box's `PropertyTransition` on `x` (`13`) or `y` (`14`), sharing
  `page_player::transition::NumberTransition` (delay, linear, cubic, and spring
  curves). With no matching transition (or non-positive duration + delay), it
  returns to `0.0` at once. Spring-back runs in `Artboard::advance_internal_handle`
  via `AdvancingComponent` before `advance_follows_handle`, keeping
  `keep_going` true until it settles at `0.0`.
- `SceneWriter::reset` returns `DragSource` in place (clearing held offset,
  displacement, and spring-back without touching authored properties) and drops
  its proxy's active gesture via `release_listener_pointers`. Dropping a
  `DragSource` clears its axis offset on the parent box in
  `Artboard::remove_objects`.

Host report (`page_player.rs`, `host_state_machine/nested_events.rs`,
`crates/nux-capi/src/lib.rs`): `PagePlayer::Output` adds
`swipes: Vec<SwipeReport>`, gathered in lift order across the player's own
machine, every hosted `NestedArtboard`'s state machines, and every active
`ArtboardComponentList` row's state machine via `gather_page_reports` /
`collect_swipes`. The C interface appends `swipe_count: usize` to
`NuxPlayerStepInfo` (backward compatible via `NUX_PLAYER_STEP_INFO_V3_MIN_SIZE`)
and exports `NuxPlayerSwipe` (carrying `direction`, `object`, `path`/`path_len`,
and `row_keys`/`row_key_count`, backward compatible via
`NUX_PLAYER_SWIPE_MIN_SIZE`), `NUX_PLAYER_SWIPE_DIRECTION_{RIGHT,LEFT,DOWN,UP}`,
and `nux_player_step_result_swipe`.

Follow source (`animation_follow.rs`): `is_follow_source_kind`,
`is_follow_source`, and `sample_follow_source` accept `DragSource` (`60007`)
beside `ScrollConstraint`. On its active axis it returns
`FollowSample::Sample { position: displacement(), travel: travel() }` live
during both drag and spring-back; on the other axis it returns `Unconstrained`;
when dead, collapsed (`display: none`), within a leaving box (`Drop` with exit),
or on a non-CSS artboard it returns `Absent` (`visibility: hidden` is not
collapse and still answers).

Working choices:
- `DragSource` uses `armedPositive` and `armedNegative` booleans plus `axis`
  (`0` = y, `1` = x) and `travel` (`double`), rather than a bitmask, and reports
  explicit physical directions (`Right`, `Left`, `Down`, `Up`) on `SwipeReport`.
- Drag recognition starts at `>= 10.0` points on the drag axis (under 10 points
  stays a tap), with `d` measured from the press point so 10, 64, 100, and 200
  points of finger travel map to 10.0, 64.0, 71.2, and 91.2 points.
- Unarmed directions still move visually with resistance while held and spring
  back on lift without reporting.
- Static pages (`Playback::StaticArtboard`) bind the engine's pointer router
  through `PagePlayer::fit_router` (`Artboard::needs_pointer_router`), so a
  static page with a CSS-mode `DragSource` takes drags and reports swipes
  without an authored state machine.

Left for later: pan gesture (release speed carry and free travel) and the
compiler side (`swiperight=`, `swipeleft=`, `-nux-drag-timeline`).

The proof is `drag_source_tests.rs` (exact held translate at 10, 64, 100, and
200 points in both directions and axes, slop, lift below/at/past 64, speed
independence, unarmed directions, spring-back with linear and spring
`PropertyTransition` and immediate return without one, cancel and exit,
cross-axis and same-axis scroll arbitration, drag-driven `AnimationFollow` in
points and fraction during drag and spring-back, collapse vs `visibility: hidden`,
leaving box, drop, `BindSource`, scene-file vs command-route parity, non-CSS
isolation, command refusals, buffer round trip, and pages without `DragSource`)
and `crates/nux-capi/src/scene_commands_tests.rs`
(`a_drag_source_swipe_reports_through_nux_player_step_result_swipe`).

### Known: measured size arrives one advance late

A box that measures shape content lays out before the update that computes
the shape's path transforms, so it takes its measured size on the next
advance; a loaded file shows this on its first frame, a whole build by
command and a late create show it on the frame the shape is new
(`a_box_measures_a_new_shape_one_advance_late`). It is the engine's existing
first-frame behavior and is not fixed here; the late-create oracle lets a
source whose loaded file is not steady on its first frame differ on the
creation frame only, and compares it strictly from one frame later.

Rigs (UNIV-7400): `artboard_commands_rig_tests.rs` builds by command the rigs of `fixtures/rig/` (held parts under bone chain copies, a skin with solved weights, the six constraints other than IK) and compares each with the HTML compiler's file, loaded whole and after `Set`s of rotation, against setters with no batch, so none rests on a batch's rebuild.
