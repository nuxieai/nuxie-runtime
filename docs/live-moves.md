# Live moves runtime core

UNIV-5289. How a published step moves matched elements between two Screens of a page. Each element flies in place: its copy stays in its own Screen's tree and is drawn elsewhere for the step (Flying in place). Before UNIV-6369 elements flew in units carried between slots; what such a file does now is "Files of the retired slot shape". Section 8 values are described below.

The plan is in the RIV file. There is no JSON move-list API. A player reads the file's records, marks each matched element where it was authored, follows the two endpoints after its normal advance, and clears the marks at landing. One instance moves only where a step unit says it transfers (`transfers`); otherwise each Screen's own copy flies and nothing moves between Screens. Between steps every placement holds its own Screen's instance: when a transferred unit lands, the placement it left gets a fresh instance of its own, so a cut or a fade moves nothing. Each flight starts at its step's own first frame. All planned flights are checked before anything is marked or moved.

The shared Rust page-player follow-up, record-free page opt-in, driver pages (a keyed list marked `isPageRows`), pending list edits and content-height query are documented in [page-player.md](page-player.md).

## Owners and integration

| Owner | Work |
| --- | --- |
| `defs/nuxie/live_flight.json`, `live_step.json`, `live_step_unit.json` | Published records. Types 62001 to 62003, properties 62006 to 62012, 62026, 62029 to 62047. Type 62000 and properties 62000 to 62005 and 62013 to 62025 were the retired slot record's and are never reused; 62027, a step's old stay list, and 62028 are not defined. The remaining allocation is reserved in `defs/nuxie/README.md`. |
| `crates/nuxie-schema/src/generated/schema.rs` | Generated record metadata. Progress, the two path offsets, fade, the four corners and the seven shadow controls, `shadowAlpha`, `shadowRed`, `shadowGreen`, `shadowBlue`, `shadowBlur`, `shadowOffsetX` and `shadowOffsetY`, are keyable doubles of a flight record. |
| `crates/nuxie-runtime/src/live_move/records.rs` | Record creation, cloning, deserialization, lifecycle validation, and registry access to flight controls. Invalid parents produce a diagnostic and are dropped. |
| `live_move/transport.rs` | How a transferring unit's instance moves between two placements: instance and playback transport, binding adoption, focus repair, semantic reparenting, and the emptied placement's frozen layout leaf, which also keeps the frame's CSS-slot gate. `refill_slot` gives an emptied placement a fresh instance of its own definition. `settle_leaving_rows`, the list's unmount hook, puts an instance in the air on a leaving row back where it took off. |
| `live_move/plan.rs` | Published-step discovery, the begin's checks, take-off at the step's first frame, the frame's four barriers, landing, the refill of a placement a transferred unit left, the cancel (`Plan::settle`), and pruning on membership changes. |
| `live_move/in_place.rs`, `live_move/values.rs` | The flying element's box, its marks and its pose, a zoomed pair (`InPlacePair`), and the values a carried instance takes from the placement it arrives at (`FlightValues`, `WrittenValues`). |
| `live_move/plan/zoom.rs` | A zoomed pair's geometry: its ends, its box by the step unit's rule, each version solved onto the box, and the hand-over between them. |
| `live_move/follow.rs` | The endpoint reads shared by every flight, shortest rotation, scale or layout sizing, opacity and path offsets, and what covers each anchor at rest, from resting boxes. |
| `live_move/drawn.rs` | The one reader of where an element is drawn: `drawn(component, When)` gives the whole matrix from its content to the page's drawing space, in the order the draw applies it. `When::Live` is the draw-pose projection, on any component, a unit frame among them. `When::Rest` is that matrix corrected at each CSS level a timeline keys: layout as laid out when read, a static or bound value kept, and each keyed transform property at identity, so a key that ends off identity rests at identity. A level with a zero scale when read can't be corrected, and stays as it draws. The host's fit is outside this space. |
| `css_layout/lift.rs`, `css_layout/flight_hold.rs` | The lift entry an upper Screen draws a copy from, and the layout hold of a copy in Layout mode. |
| `css_layout/paint_order.rs`, `css_layout/hosted_frame.rs` | `place` puts each lift entry where its element paints on the upper Screen, after the CSS paint order sort. `frame_at_rest` is the one reader of a placement's frame for its layer and drawn box (`docs/CSS_LAYOUT.md`, 4.4). |
| `live_move/collapse.rs` | Non-virtual row sleep through upstream component collapse, destination reconciliation, and wake, of a row of the page's list named by its index or, on a driver page, by its key. Item identity carries sleep across list reorders. |
| `crates/nuxie-runtime/src/hosted_scene.rs` | The occurrence-owned hosted-instance index and its shared active-row projection, and the page's list (`PageList`: its `screens` list, or a driver page's keyed list marked `isPageRows`), chosen once at opt-in. Membership stamps are scoped to the root instance. |
| `live_move/frame.rs`, `host_viewmodel/transactions.rs` | Active VM graph projection and a lazy rollback checkpoint for live-move frames. |
| `crates/nux-capi/src/live_moves.rs`, `lib.rs::player_operation_body` | Decode the eight live-move C calls (begin and end by Screen name, begin and end by a driver page's row key, begin and end of a named step between two of a driver page's rows, row sleep by index and by key) and run them inside the same guarded mutation boundary as player steps. The generated header and portable v4 exports include them. |
| `crates/nux-capi/src/video.rs`, `player_view_models.rs` | Indexed video enumeration, constant-time occurrence lookup, and indexed bound-owner capture. |
| `crates/nuxie-runtime/src/host_state_machine/nested_events.rs` | Event drains use the active row projection. This was the remaining step cost. |
| `live_move_fixture.rs`, `live_move/device_fixture.rs` | Literal RIV builders, compiled only with `test-support`. Both crate test suites use them. |

The mechanical port contains small hooks for ownership access, frozen layout nodes, transform composition, active list rows, membership invalidation, semantic validation, and the lazy checkpoint. The hooks are commented. Visit counters, their types, and their storage exist only with `test-support`.

## State and lifetime

Live-move state belongs to the scene occurrence. Every C API player created from the same `NuxArtboardInstance` shares the native occurrence's plan, hosted-instance index and frame cache revision. Its media bridge shares the video ID registry. Record-free native occurrences allocate none of this live-move state. The existing occurrence guard serializes their mutations. Flights and rows remain available when a player handle closes. A player's selected playback and explicit global VM context remain player-owned.

Rust `LiveMoves` adapters and C API entry points dispatch into that native occurrence state. Keeping an adapter alive does not keep a plan, cache or retired handle alive. A transferring unit's child artboard and every object in it keep their handles. The nested wrappers stay in their original arenas; only their running machine or timeline instances move. The active and explicit VM state, ownership flag, global VMs, quantization remainder, mounted bindable, focus scope, listeners, and host references travel with the instance.

A step unit says how its pair flies. When its `transfers` (62029) is set, one instance flies and the unit names one flight record ("A transferring unit", below). Otherwise the unit names two flight records and each Screen's own copy flies in place from the outgoing element to the incoming one. A file whose unit names one flight record without `transfers`, or two with it, is refused at import. Forward and back steps name separate flight pairs on the upper Screen's flight layer, and their authored object order decides which version draws above: the compiler writes that Screen's own version later, so it stays above both ways. Both paint at their element's place in that Screen's paint order (`docs/CSS_LAYOUT.md`, 4.4). On a driver page the upper Screen is the upper row, the later of the step's two rows in the list's order; when both rows are one artboard, that is the same rule (Steps on a driver page).

When an instance transfers, the arriving placement releases its fresh playback before its fresh artboard. The moved instance is never mounted again: its internal binds and script instances are not reinitialized, and its own data context stays the same while its parent changes. Transport leaves neither placement with a scheduled stateful bind, so that holds for rows added for the step too: the departing placement runs a bind it has scheduled before the unit leaves, and a discarded mount's bind is dropped. Newly attached occurrence props blend numbers and colors during flight; other values switch immediately, with the typed-text exception described in Section 8 below. Within one semantic manager, only the existing boundary is detached and attached: descendant registrations and ids remain. A first semantic mount or a different manager uses normal cleanup and construction. Moves repair focus ancestry without blurring a visible focused leaf. Sleep follows upstream hidden-focus policy: a normal advance can blur a hidden field. Wake retains the same focus and semantic nodes; applications can focus that same field again.

A flight's opacity is the blend of its two ends' opacities times its record's keyable `fade`. An end's opacity is the opacity above its element: its parent's child opacity times the fades of the CSS boxes above it on its Screen that fade as one picture (`docs/CSS_LAYOUT.md`, 4.4), since such a box keeps its fade out of its descendants' number. A Screen's own fade is in neither number: its flights draw outside its picture at their own strength, so a Screen at 0 leaves its flights drawn. The element's own opacity is each copy's own and does not blend.

An element's own motion is marked on its `LayoutCssStyle`'s keyable `fadeOutside` (61106), 0 by default (`docs/CSS_LAYOUT.md`, 4.4). At 1, below the Screen's first flight, the element stays in its fading Screen's picture, in its place in paint order, as an unmarked element does: its own fade multiplies the Screen's, as an element under CSS group opacity reads in Chrome, and what is written after it still covers it (UNIV-7025). Hero puts such a view in a second layer above its Screen's root, where it covers later views that have no animation; the file's order wins here. Above the first flight a mark of 1 draws outside the picture at its own strength. At 2 it draws outside at its own strength wherever it is, so a Screen at 0 leaves it drawn and visible. At 3 (Above, Hero's `zPosition`) it draws above every row of its list and every flight, at its own strength, while a step runs or its Screen fades: its row leaves it out of every pass, and after all rows the list draws each row's Above elements under that row's transform, ordered by their record's `aboveRank` (61107, 0 by default), then row order, then paint order. Its ancestors' box clips are left out, as Hero's global snapshot leaves every ancestor, and the visibility walk leaves them out too, so a lifted video outside its clipping box reads visible. A Screen at 1 reads its marks only while a step runs (begun, a nameless fade or cut included, and not yet landed: `Plan::step_running`), so outside a step it draws whole and through its bitmap cache as before, and during a step a row that holds a mark of 3 draws past its cache. Hit testing keeps row order. Under a draw visitor or a mesh bypass 3 reads as 2. A mark applies to the element and all under it, and a mark under a marked element adds nothing. Layout doesn't read it, so a write marks nothing for layout, but it changes what the element's artboard draws, so the write tells that artboard, and a raster kept of it, a bitmap cache's, draws again. A runtime without the property prunes its keyed tracks at import, but an unknown record value marks the file malformed, so files carry it only as keys, as they carry the corners.

Two versions of an element share one outline through the flight record's four keyable corners, `cornerTopLeft`, `cornerTopRight`, `cornerBottomRight` and `cornerBottomLeft`: physical CSS corners in points, -1 by default. When all four are 0 or more, the follower writes them onto the flying box in the Size barrier, and in every frame of the flight they replace its own point and percent radii, bound or keyed. Its background, clip, borders, shadow and hit testing follow them, and overlapping corners scale down together, as CSS does. A corner below 0 leaves the box drawing its own corners, and a non-finite corner fails the frame, as a non-finite fade does. The step's end clears them, so each version draws its own corners from the first frame after landing or a cancel. Only a CSS box paints a box of its own, so any other element ignores them. A sharing pair keys the same values on both versions' flight records. The compiler writes corners only as keys.

When one version of an element holds under the other, the pair draws one shadow through the flight record's seven keyable shadow controls: `shadowAlpha`, 0 to 1, -1 by default; `shadowRed`, `shadowGreen` and `shadowBlue`, 0 to 255; `shadowBlur`, CSS blur in points, the Feather's strength; and `shadowOffsetX` and `shadowOffsetY`, points in the box's own space. The last six are 0 by default. When `shadowAlpha` is 0 or more, the follower rounds alpha and the channels to 8 bits and writes the shadow onto the flying box in the Size barrier. In every frame of the flight, each outer shadow of that box draws these values in place of its own color, blur and offset, bound or keyed. It keeps its own spread, follows the corners, and takes the copy's opacity, and alpha 0 draws nothing. A `shadowAlpha` below 0 leaves the box drawing its own shadow, and a non-finite value in any of the seven fails the frame, as a non-finite fade does. Inset shadows are left alone, and a box with no outer shadow draws none, because the controls replace a shadow and never add one. The box's shadow region, painted bounds, visible geometry and draw all use these values, so a host that lists what draws gets the shadow the flight draws, and the authored paints are never written. There is nothing to put back: the step's end clears the override. A sharing pair keys all seven on the bottom version's flight record and `shadowAlpha` 0 on the top's. As with the corners, the compiler writes them only as keys.

A step unit's two versions zoom as one box when its `zoom` (62026) is 1, the rule for leaving the source, or 2, the rule for returning. It is read only for a unit that doesn't transfer, and as 0, no zoom, unless it is 1 or 2; a record with another value isn't dropped, so both versions fly as ordinary flights. The plan keeps a zoomed unit's two copies together as one `InPlacePair`, made in the step's take-off.

The pair reads its ends once, before anything is marked: L is the leaving copy's box as drawn, and A the arriving copy's box at its resting place, both through the one reader, `drawn`. Each end's content size is its copy's resting size when the step starts, and its corners are its box's own resolved radii. On Back (zoom 2) it also reads the arriving copy's place at rest, H₀, and the tracked point in that place's own space, H₀⁻¹ c, where c is the center of the page's drawing space. The take-off refuses no end's shape, so a zoomed unit skips the checks an ordinary flight's first pose makes.

Each end is a rectangle: its matrix's content box, with a center, a turn, and axis scales that are the lengths of the matrix's columns, and corners whose x and y radii are the box's own times those scales. A skewed or mirrored end is instead the axis-aligned box around its content box, unturned, with both axis scales that box's width over the content's width. The box at the flight's keyed progress p, clamped to 0 to 1, has a center that blends evenly from L's to A's and a turn that blends the shorter way. Leaving the source, k is L's share of A on the axis where the two sizes differ least, the width on a tie, and each size and each corner's x and y radius is lerp(L / k, A, p) times lerp(k, 1, p). Returning, each is lerp(L, A, p) times r, and the center moves by t: r is the square root of the area scale of the arriving place as drawn now over H₀, and t is how far the tracked point has moved. While the arriving Screen sleeps, the last r and t stay; an H₀ that can't be inverted gives r 1 and t 0 for the step. Leaving the source follows neither, and so does a step whose k is 0 or not finite, which blends evenly whatever its rule.

Each version is solved onto the box every frame. Its scale λ is the box's width over its end's width, else its height over its end's height. Its target hangs its content from the box's top center at the box's turn, at λ times its end's axis scales, so at its own end it is its end. The target is its lift's transform, with the element's own turn, scale or offset taken out so it doesn't show in the box. Its clip is the box in its content space: its content width by the box's height over λ times its y scale, each corner's radii over λ times its axis scales. The clip is part of what the copy draws, so a version that fades as one picture is bounded by it. Each version stays laid out at its departure size for the whole flight, with no flight corners or shadow, so its own crop and corners scale with it. A version with no λ, or whose matrices can't be inverted, draws nothing and keeps its last transform until it can be solved again.

The hand-over is fixed: the arriving version draws at min(1, p / 0.65) and the leaving one at min(1, (1 - p) / 0.65). Neither end's opacity is read, and the record's `fade` isn't either. The copy's own opacity and its ancestors' are left out while it zooms; the properties stay live underneath. So an end under a faded ancestor, or with an opacity of its own, draws at the rule in the box and at its real opacity at its own end. The step's end clears the clip and the marks, so a version draws as it does at rest from the first frame after landing or a cancel.

Stated limits: A is read once, so a later layout change at the arriving end shows at landing; a keyed transform that ends off identity rests at identity, so the arriving version changes by the difference at landing; the box takes only the arriving place's live scale and the tracked point's move, not its turn or unequal axis scales; and the box draws at the upper Screen's flight layer for the whole step.

**Every Screen keeps its own copy.** Between steps every placement holds its own Screen's instance; nothing is ever away, so nothing comes home. When a transferred unit lands in the arriving Screen's placement, `step_end` gives the placement it left a fresh instance of its own definition (decision 297), through `refill_slot`: it is built and nested as a runtime artboard swap nests one, bound through the host's own stateful bind as a mounted host binds at load, and given its props, listeners, focus scope, semantic place and laid-out box, with a layout host's own width and height. It starts at its entry state, as at load. A cut or a fade (a nameless step_begin) moves nothing, so the Screen it shows draws its own copy from its first frame. Both SDKs retire the leaving Screen's row in the batch that ends the step, so its fresh copy draws only when that Screen is shown again.

**A cancel puts everything back before the next frame.** When a list change removes a row that holds a flying copy or an end of the active step, the list's unmount hook (`settle_leaving_rows`) runs first: each instance in the air on a leaving row goes back to the placement it took off from (`origin_home`) when that is empty and survives the change, and otherwise goes with its row. The hook never borrows the plan. The plan's next call, `Plan::prepare` at the latest before the next frame, then cancels the step (`Plan::settle`): every copy's marks clear and its Screens settle; a carried instance goes back to its placement when that is mounted and empty, and otherwise stays at rest where it flew; and every mounted placement the step emptied that is still empty gets a fresh instance of its own. Then the step ends. A step between two rows of a driver page holds both rows by list item, so either row leaving the list, or its key mounted again as a new row, cancels it the same way, before the frame is drawn. When the leaving Screen's row is removed mid-flight, the element jumps from where it was flying to its resting place on the arriving Screen on that same frame, at full opacity, and stays there.

**Take-off at the step's first frame.** A LiveStep's `flightAnimationId` (62030) names its flight timeline: its index among the animations of the Screen that holds the step's flight records, as an `AnimationState`'s `animationId` names one, and absent (`u32::MAX`) on a step with no tracks of its own. step_begin resolves it with its other checks, before anything is marked, through `Artboard::animation_handle_at`: an index past that Screen's animations, or flight records on two Screens, refuses the step. After the marks and before the begin's own follow, it applies each keyed object of that timeline whose target is one of the step's flight records through `KeyedObject::apply`, at time 0 and mix 1. Before its first key a keyed property applies that key's value (upstream `keyed_property.cpp:174-177`), so each flight starts at its track's start whatever its delay, not at what an earlier step left on its record. Nothing else is applied: no animation instance is made or advanced, no machine runs and no event fires, and the timeline's keys on the Screen's own elements wait for the machine's first advance, which plays the timeline from its start.

**Typed text stays with each copy.** A transferred unit carries its fields in its one instance, typed text and focus among them (Section 8 below writes it to the arriving Screen's prop source). Two copies each keep their own text: nothing is written from one copy's field into the other's. Text bound to data reaches the other Screen through its data.

A live-move frame has four barriers, each across all active flights:

1. **Size:** capture keyed controls and endpoint sizes without sampling transforms, then apply every copy's flight size, corners, shadow and blended values. Values belong here because their bindings can affect layout. A Layout-mode copy is held at the blended size; a Scale-mode copy keeps its own. A zoomed version is held at its departure size and has no Size.
2. **Layout:** settle affected layout roots through the ordinary `Artboard::update_pass_handle`, with inner independent trees before containing trees. Shared roots are deduplicated. The ordinary list path refreshes cached row transforms and settles awake siblings. Explicit row passes also cover fixed-size Screens whose hosting list stays clean.
3. **Pose:** sample all awake endpoint and Screen transforms from that settled layout, retaining the last settled pose of sleeping endpoints. Compute every lift's transform and opacity before writing any; no layout reads them. Use the same captured controls as Size. Then read where each lift paints.
4. **Settle:** use the ordinary update pass again to publish the final transforms and hosted caches. Poses do not invalidate layout, so this phase does not solve it again. Neither update phase advances machines or timelines.

The compiler emits no layout animation on a flight. A layout animation on a resting element is held while it is in the air (see State holds).

A single pass cannot replace Layout and the final Settle when sizing dirties layout: pose sampling must happen between them. Clean component passes are skipped. The sizing pass and pose projection are separate operations; there is no layout/pose feedback loop. A landing, a refill or a cancel settles each Screen it touched through the ordinary update pass, first the layout tree that holds the row and then the row, so the first frame after draws its settled boxes.

An explicit occurrence VM can belong to its original Screen arena. The scene occurrence holds its storage lease by transported unit identity while it is needed. Placements and rows never own another row. Return and replacement release the lease, and dropping the scene releases every remaining lease. There is no arena history retained for the occurrence's lifetime. An emptied placement retains only a layout leaf and identity observations. The controller caches weak row identities. Mounted rows determine its records. Removing a row that holds a flying copy or an end cancels the active step as described above.

## Files of the retired slot shape

A file published by a compiler older than parent commit 0ef72bdbf7a has no flight records. Its Screens hold a home slot and flight slots for each matched element, each with a slot record (type 62000), and its step units name unit keys and slot flight keys. This runtime knows no slot record and has no compatibility code for one. Such a file:

- **opens** when its header's property table lists the slot record's keys, as every published one does. The record is skipped and its index kept, so nothing else in the file shifts. A file that does not list them is malformed and does not import, as with any unknown property;
- **may draw wrong at rest.** The runtime used to empty flight slots before the first frame and take them out of flow. Now each is an ordinary placement that holds a live copy of its unit, 0 by 0 and out of flow, its content overflowing. With the page's list in a plain node, as published files hold it, the copy sits at its Screen's top left. With the list directly on the page, a hand-built arrangement that stacks the Screens, it was seen at (0, -80) on a Screen under one 80 high: absolute under a static root, it is placed by what contains the rows;
- **refuses every named step** with `NUX_STATUS_INVALID_ARGUMENT` ("no element with flight key N"), before anything is marked. iOS hides the surface and reports a runtime failure, and Android marks the Screen host failed. A nameless step still runs.

Republish such an Experience through the current compiler. `a_retired_slot_file_opens_and_refuses_its_named_step` and `a_retired_slot_file_without_listed_keys_is_malformed` (nux-capi) hold this.

## State holds

A state hold stands one state machine layer still while its conditions pass, and lets it carry on from the same point once they stop. It is our layer over Rive: the layer advance (`StateMachineLayerInstance::advance`) reads it.

**What a hold is.** A `StateTransition` (or `BlendStateTransition`) from a state to itself with Nuxie's `isHold` (60023) set. It is never taken: like every transition to the current state, the transition search skips it.

**When a layer is held.** A layer is held when a hold of its current state passes or, while a mix runs, a hold of the state it mixes from. A hold passes when it is enabled and all its conditions are true. Its conditions read as any transition's: a view-model compare is false while the machine has no data context. A hold never uses its conditions in the layer, so it never consumes a trigger, and it never reads exit time. The check runs at the top of every layer advance, after data binds update and before the frozen check, so a step reference written in a batch stands its tracks still from the first advance after it.

**What held means.**

- No time passes for the current state, the state it mixes from or the mix. An exit-time transition out of the held state cannot become due.
- Nothing is applied: no state pose, mix, animation reset or pause-on-exit pose. Each waits for the first released advance. A hold stops only the layer: a data bind, or a converter that runs on time, still writes a property the held track keys.
- A state entered while held is entered held. The old state's end events, the new state's start events and the transition's events fire, and the new state's clock starts at 0. Nothing the new state keys is written, and none of its keyed events report, until release. When a change in an ordinary advance leaves the layer held, the layer writes nothing more in that advance, even after a later change in it ends the hold, and keeps the old state's spilled time for the new state's first released advance.
- A layer that owes its pose is never settled, so it is never frozen. A layer owes its pose from a held advance, or a change that leaves it held, until the first released advance writes it, even when a later change in that advance ends the hold. Its advance reports that it needs more advancing, and it keeps its row busy.

**Transitions while held.** A held layer still searches and takes transitions, Any first, as upstream orders them. It also searches during a mix whose transition has early exit off: its mix does not move while held, so upstream's early-exit guard would stop it searching for the whole hold. A taken transition consumes its trigger and marks view-model changes searched, so a trigger, view-model change or level condition that the layer's current state or Any state reads is taken while held, never lost. A held advance writes nothing even when a transition it takes ends the hold; the next advance is the first released one.

The pause is exact: no held seconds count toward an exit time or a mix, so a held track lands with no jump. A held layer therefore cannot pass a gate that waits on its own clocks: an exit time or, after release, the rest of a mix whose transition has early exit off. A layer that mirrors another layer's states and transitions, and is held while its source is not, takes the transitions its source takes, but behind a way out that waits on time it is late by the held span. An edge that arrives inside that lag at a state the source has reached and the mirror has not (a trigger, or a value true only briefly) is lost by the mirror, and the two meet again at the first state both wait in on a condition. Searching through the early-exit guard has the opposite cost: a held layer can take a transition its source ignores while the source's own mix runs, at most for that mix's remaining time.

**Release** is the first advance in which no hold passes. From then on the layer matches a twin that made a zero-second advance wherever the held layer made a held advance, except after a transition the held layer took during a mix whose transition has early exit off, which the twin's guard does not take. Consequences:

- an exit time fires late by the held span;
- keyed events inside the held span, and a state's own keyed events inside a kept spill, report after release, at the track time they are keyed;
- a pause-on-exit pose or animation reset set by a transition taken while held applies at release;
- a mix resumes where it stood, and a mix started by a transition taken while held starts moving at release;
- a kept spill is dropped when a transition taken during the hold leaves the state it was kept for, so through a mix that state mixes out from its unspilled time.

**Validation.** `StateMachineLayerImporter::resolve` refuses a hold whose target is another state, a hold on an Any, Entry or Exit state, a hold that enables exit time (it would ignore it silently) and a hold with no condition (it would hold for good). A refusal prints `Refused state hold in layer <layer>: <rule>`, and the whole file fails to import. Duration, interpolator, pause on exit and random weight are accepted and ignored, since a hold is never taken. A disabled hold is kept and never passes. A hold may read a trigger; such a hold lasts one advance.

**Format and old readers.** On the wire a hold is key 60023 and one byte (0 or 1) in the transition record. Writers list 60023 in the property ToC as a uint, as upstream's test helper lists bools. A reader without the key (upstream's C++ runtime, or an older nuxie-runtime) then skips one varuint, which is the same single byte, and sees an inert transition to the current state: upstream behavior, no pause. Without the ToC entry such a reader refuses the whole file. This runtime types 60023 as a bool, so it reads the key without the ToC on any object.

**Cost.** A layer whose definition has no holds pays one bool read per advance and never reads a hold. A held layer costs one hold evaluation and one transition search per advance.

**Host rule.** A host writes the step reference no earlier than step_begin's batch and clears it in step_end's batch, or earlier only in a batch that also collapses that Screen's row. A row with an emptied placement stays collapsed until it holds an instance again. A reference written earlier stands the place track still while its element is still at rest; one cleared earlier on a row that still advances lets the track write into an empty placement, and the landing, which applies the record whole, snaps.

## Work that was still reaching collapsed rows

The eager frame checkpoint and graph validation reached retained Screen models through the root `screens` list. Live-move frames now save rollback state before a property's first mutable access. The active-scene projection skips sleeping model graphs at list edges. A deliberate write to a sleeping model admits its ancestor path for that frame. Detached owners and overflow writes keep rollback coverage. Files without records retain the existing eager checkpoint, unless the host explicitly opts into row collapse.

A property can receive its VM owner after its first mutable access during mounting. The live checkpoint resolves those late owners from its touched properties too. This fixes the first-step `LimitExceeded` caused by discarding fresh flight mounts after their initialization writes.

The first device-shaped host probe still measured 3.02 ms with 39 rows collapsed against 0.29 ms for one row. Hosted-instance and VM-graph counters were already equal. Step phase timings put 2.70 ms in the advance block. A separate event-drain counter then found 162 artboard visits against 6. The host nested-event collector walked every retained row twice per step. It now uses the same active-row indices. The red runner is `eventred1`; the passing runner is `eventfixed2`.

Row world-transform updates and list-constraint transform loops also used retained rows. They now use the active row projection, as do layout-node collection, advance, drawing, and hits. Video enumeration uses the flat active index. Per-video operations reuse one identity map for the frame and membership revision. Decoder observations do not cause another scene walk. Semantic geometry validation uses the active hosted edges and checks a row again on wake. Structural discovery includes existing paint-artboard hosts, so ordinary files keep their video occurrences.

A flight caches the last settled pose of an endpoint that becomes collapsed. Following does not reenter that row. Waking refreshes the endpoint from the new advance. The occurrence owns the membership stamp and index, shared by all its players.

## Choices where the design leaves room

- Steps sit on the page root. On a `screens` page, Screens use artboard names and duplicate mounted Screen names are refused for live plans. A driver page names its rows by key instead, so two rows of one artboard are two rows there (Steps on a driver page).
- The three records inherit `ContainerComponent`. This lets `LiveStepUnit` use the ordinary Component lifecycle under `LiveStep`. It avoids changing upstream parent validation.
- The active index has two views: a flat list of active instances owned by the scene occurrence for host queries, and the maintained active-row projection used inside upstream-shaped list loops. Both derive from the same membership edits. A retained identity list serves resource controls only and is rebuilt on structural edits.
- A context-less occurrence that inherited its Screen's context gets a local bridge when moved. Reparenting the Screen's shared context would modify other instances or form a cycle. An occurrence with its own context keeps that context's identity.
- Video occurrence metadata is cached by scene occurrence frame and membership revision. It remains valid across render revisions caused only by decoder observations. Video state is still read live from the retained handle.
- The checkpoint is lazy rather than a smaller eager snapshot. Merely omitting sleeping owners would lose rollback when a script deliberately writes one.

These choices keep the feature logic outside the mechanical port. The record and plan correction required no further mechanical-port edits. The row-sleep redesign below adds only the boundary hooks that component collapse cannot cross on its own.

Record parents, local value rules, and whole-step unit and flight uniqueness are checked during import. Once Screen instances are mounted, the plan reads each Screen's flight keys and flight records, and step_begin checks the step's elements, records and timeline before it marks anything. A later flight record draws above an earlier one. The compiler writes a Screen's flight records in key order, each pair's lower copy first, and the two-version fixture does the same.

## Flying in place

Each matched element flies where it was authored, on its own Screen. This section covers the format, its import rules and the layout hold; `live_move/in_place.rs` flies a step. A matched element flies in place when it is a CSS box, a text, an image, a video or a component placement of a CSS artboard. A flight key on anything else, such as a shape, is refused at take-off by name ("a flight key on an element that is not a box, a text, an image, a video or a component placement does not fly in place"), before anything is marked (`in_place_a_flight_key_on_a_shape_is_refused`). So is a placement of an artboard without its own CSS record (`a_placement_of_a_native_layout_artboard_is_refused`). Each kind of element that flies has a page of its own among the flight references (`in_place_draws_what_the_slot_path_drew`), with Layout and Scale mode, a zoom, a translucent ancestor, a parent scaled through 0, and a sibling that covers it and one that does not; a placement adds a turned root stretched unevenly and a zoom over a scaled root. Each such page must show its keyed element drawing, so a page that draws nothing can't pass.

### The flying element's box

Every reader of where a flying element is reads one answer (`Flying`, `live_move/in_place.rs`): its ends, the hold, the lift's pose and Scale stretch, a zoom's ends, tracker and clip, its corners and shadow, and its cover anchor.

- The box is the element's layout box: the border box its layout node gets in its parent. A box is its own layout node; a text, an image or a video hosts a participant, whose box it is; a component placement's layout node is its placed root.
- Its place is its parent as drawn, then its offset there: a box's layout position, a participant's laid-out box, a placement's world origin in its parent's (layout moves a placement's world, not its local matrix; under a parent scaled to 0 it falls back to its local translation and draws nothing until it can be solved), then where its placed root's frame starts from there (`Artboard::bounds`: a mounted root's frame starts its content origin before its placement's origin).
- Its own transform takes the box into its place: a box's own transform; a placement's own matrix without its translation; nothing for the others. What draws inside the box is its content: a text's wrapping, an image's fit and origin, a placed root's own turn and scale. So a Scale-mode stretch is the box's, innermost of its own transform, and a zoom clips to the box.
- The map from the box to the element's own drawing space puts a zoom's clip where the element draws (`LiftState::clip_space`): identity for a box, to where the root's frame starts for a placement, a participant's host's world taken back from its place for the others.
- Only a box paints a box of its own, so only a box draws a flight's corners and shadow.
- The cover anchor of an element that is not a box is its own resting box, not its nearest box's.

### Format

| Record | What it carries |
| --- | --- |
| `LayoutCssStyle.flightKey` (61108, uint) | The element's flight key, 0 for none. Unique among a Screen's elements. Not keyable or bindable; it is stored outside the record's value slots, so no runtime write or animation reaches it. |
| `LiveFlight` (62003, properties 62031 to 62047) | One flying copy of one step, a child of the Screen that holds the step's flight timeline. It hosts nothing. `key` (unique among the Screen's flight records), `sizeMode` (0 scale, 1 layout), and fifteen keyable doubles: progress, the two path offsets, fade, four corners and seven shadow controls. |
| `LiveStepUnit` (62002) | `outgoingUnitKey` and `incomingUnitKey` name the two elements' flight keys, and `outgoingFlightKey` and `incomingFlightKey` name two flight records, or one record twice when the unit sets `transfers`. |

A step unit that sets `transfers` names one flight record and flies one instance; any other unit names two and flies two copies. A flight key shared by two elements of one Screen, or by two flight records of one Screen, is refused. Flight records outside a Screen are dropped with a diagnostic. A file without flight records reads no in-place state: no hold begins and no bookkeeping is kept for it (`a_file_without_flight_records_reads_no_in_place_state`).

A reader that predates these records skips them only when the file's property table lists their keys; otherwise it marks the file malformed (`mechanical_port/source/file.rs`, `read_runtime_object`).

### A transferring unit

A step unit that sets `transfers` flies one instance in place. Each of its two keyed elements must be a component placement or a box holding exactly one. The placement itself is the shape the Nux compiler writes for a use: a keyed `NestedArtboardLayout` whose own `LayoutCssStyle` record sizes it, with no `instanceWidth` or `instanceHeight` ([Steps on a driver page](#steps-on-a-driver-page)). The two ends may differ, a box on one Screen and the placement itself on the other, either way; take-off reads again each end that is the placement itself once the carry has moved the instance. A placement keyed itself inside a keyed box counts as both, and is carried through whichever key the step names. Any other keyed element that transfers is refused by name at take-off, before anything is marked (`in_place_a_file_says_what_transfers_or_is_refused`, `in_place_a_refused_transfer_marks_and_moves_nothing`).

- **Take-off.** The plan carries the leaving placement's live instance into the arriving placement (`transport::carry`), which releases the arriving placement's own never-shown instance. The instance keeps everything it holds: its timelines' time, its machines' state, its scripts' private values, focus, semantic ids and video ids. It flies as one in-place flight of the arriving box. The box it left is left out of its own Screen's draw for the step (the in-place `lifts.away` mark), so one occurrence draws. A transferring unit ignores `zoom`.
- **Values.** A value the arriving placement binds arrives through its binding: a number or a color blends over the flight, and any other kind switches at take-off. A value the placements write takes the arriving placement's written value (`live_move/values.rs`, `WrittenValues`):
  - A number or a color written differently on the two placements blends, as a bound one does.
  - A string, a boolean, an enum or a symbol list index switches at take-off, and is then the instance's own, so a change made during the flight stays.
  - A value written the same on both is left as the instance has it.
  - A list, a trigger and a model reference hold no one written value. An image, a font, a blob and an artboard keep what they held as they left, even where the arriving placement writes another ([UNIV-6481](https://universe.basis.dev/issue/UNIV-6481)).
  - A test over the format's type tree places every kind of view model value in one of these groups.
  - The blend follows only while the Screen the instance flies in is awake.
  - On a driver page, a number or a color the driver writes into the instance during the flight (`SceneWriter::set_number`, `set_color`, through the arriving placement's path) eases from the value the property held when the flight first saw it written to the written value, by the flight's progress, through the same `ValueBlend` math. A later write moves where it eases to, from the same start. Any other kind switches at once. At landing or a cancel each such value is the one last written, and after landing a write applies at once (`live_move/values.rs`, `DrivenValues`; `a_driver_write_into_a_carried_instance_eases_over_the_flight`).
- **Landing.** The instance stays in the arriving placement. The placement it left gets a fresh copy at its entry state (`refill_slot`).
- **Cancel.** The instance goes back where it came from only when that placement is still mounted and empty, and otherwise stays where it flew. Each placement left empty is refilled. Removing the arriving Screen half way puts the instance back through the unmount hook, going forward and on Back. Removing the leaving Screen half way ends the step too, and the instance stays in the arriving placement, at rest (`a_cancel_puts_every_instance_back_before_the_next_frame`). On a driver page the rows are the Screens here (`a_cancel_half_way_puts_the_instance_where_the_rows_left_allow`). Only the carried instance itself goes back, by identity: when a binding swaps the arriving placement's component while it flies, to another component or to a new instance of the same one, what the binding put there stays, is never carried, and goes with its row if that row is removed; the placement left gets a fresh instance, and the carried instance, held by no placement, is released. An arriving end that is the placement itself no longer reads as the root it took off with, so the step cancels; an arriving box still reads as itself, so the flight flies on and lands, and a driver write into what fills it applies at once. The unmount hook and the empty placement's frame at rest read the same identity (`in_place_the_placement_flown_into_swapped_mid_flight_keeps_the_swap`, `a_swap_of_the_arriving_use_mid_flight_keeps_the_swap`, `a_swapped_arriving_use_leaves_with_its_row`, `a_swapped_carrier_no_longer_carries_for_the_placement_left`).
- **Bitmap cache.** A Screen that draws or lends a flight in place draws past its bitmap cache for the whole step, at full opacity too, and the cache serves it again after the step. The cost of drawing it afresh each frame is not measured (`a_cached_screen_with_a_flight_makes_no_cache_raster`).
- **Refused steps.** `step_begin` refuses a step whose flight records are on two Screens (one copy flying on each; only a hand-built file has them, as the compiler allocates a step's records on its upper Screen), one that names a flight record neither Screen holds, and the transferring elements above. A step between two rows of a driver page reads its records from the upper row only, so one whose records are on the lower row names a record the upper row does not hold and is refused the same way. A refused step is a failure of the page: iOS hides the surface and reports a runtime failure, and Android marks the Screen host failed. Two flight records of one Screen with one key, or two elements, make the file malformed: it does not import (`malformed_flight_plans_are_rejected_before_transport`, `crossed_two_version_flights_release_rows_and_units_round7`).
- **Its root.** In Layout mode the held box lays the carried component's root out with it, in the box's own flight pass (The layout hold). The root's size doesn't come from the box it flies in: the scene compiler writes it as the placement's `instanceWidth` and `instanceHeight`. A placement that is itself the keyed element is its own box, so its record's size at each end is the root's. When the arriving end is such a placement and the leaving end a box, the root is held itself, not laid out by a box, and flies from its own resting size at the end it left, the box's size plus what the root added to it there, to the placement's: a box larger than its root makes no jump at take-off. So each frame the root flies at the box's flight size plus the blend of what the root's border box adds to its box's at each end, which is the blend of its two resting sizes, and its box places it by the arriving Screen's rules. The arriving end is read live in each solve; the leaving one at take-off, as the placement there is then empty. Nothing is written to the placement, the root itself is not held, and its neighbors see it at rest. A root with its own layout animation doesn't ease toward its flight sizes, and lands at once; a size written in the solve the flight ends in lands with it, as it does for the held box, and a later one animates. A root without its own CSS record keeps its arriving size, as does every root in Scale mode (stretched with its box) and in a zoomed version. Two limits: a root its leaving Screen placed by another inset or alignment steps to the arriving one's at take-off, and a root of a fixed size takes its share of a resize of the box it left (`in_place_a_transferred_root_flies_at_the_blend_of_its_sizes`, `in_place_a_transferred_native_root_keeps_its_arriving_size`, `in_place_a_transferred_root_follows_its_arriving_box_resized_mid_step`, `in_place_a_fixed_root_flies_with_the_box_it_left_resized_mid_step`).
- **Two copies' roots.** A pair of components that doesn't transfer flies as two copies, and each copy's held box lays its own component's root out the same way, at the blend of what the two roots add to their boxes: the arriving copy at the flight's progress, the leaving one at what is left of it. So both roots have one size on every frame, as a flight's two boxes do. Each copy reads its own end live and the other end's at take-off. A box counts as a component's when one component placement is the only thing it lays out. When the other end is no component's box, the root keeps its inset and follows its box. Both axes blend, so a root that hugs its content has the blended height, not its content's. A root without its own CSS record keeps its own size, as does every root in Scale mode and in a zoomed version. The limits: each root is placed by its own Screen's box, so two that are padded or aligned differently have one size and two places ([UNIV-7018](https://universe.basis.dev/issue/UNIV-7018)), and a resize of one end's box mid-step leaves the two sizes apart by a share of it when the roots have fixed sizes ([UNIV-6991](https://universe.basis.dev/issue/UNIV-6991)) (`in_place_the_two_copies_of_a_component_fly_at_one_size`, `in_place_a_component_flying_with_a_plain_box_follows_its_box`, `in_place_two_copies_leave_a_native_root_and_one_beside_another_box_alone`, `in_place_two_copies_padded_differently_have_one_size_and_two_places`, `in_place_two_copies_differ_when_one_box_is_resized_mid_step`).
- **The emptied placement.** While the instance is away, the placement it left keeps its box through a frozen placeholder, so its neighbors do not move. When the placement it left is itself the keyed element and is filled again during the flight, as a data-bound swap of its component fills it, its placeholder is gone, and the step cancels before the next frame: the instance stays at rest where it flew and the placement keeps what filled it (`a_use_left_filled_mid_flight_cancels_the_step`). It holds no instance, so a driver write through it leads nowhere and is refused as any path to an empty placement is: Rust `SceneWriteError::PathNotFound`, C `NOT_FOUND`, with nothing written and the step running on. The driver writes through the arriving placement instead; after landing, the same path reaches the fresh instance (`a_write_through_the_placement_a_carry_left_is_refused`). `replace_instance` refuses both placements, during a step and at rest, as it refuses every carry host (`replace_instance_refuses_a_carry_host_on_a_driver_row`). That box is frozen for the step: when the leaving Screen is resized during a step, a percentage-sized placement the instance left does not follow until landing. Two copies follow the parent, since each keeps its own instance.

Beside a departing sibling that keys its own layout, the flying instance's cover reads as unknown, so it is covered by whatever it meets ([UNIV-6499](https://universe.basis.dev/issue/UNIV-6499)).

Tests:
- `tests/live_moves.rs`, `mod in_place_carry`: what a transfer keeps, moves and puts back.
- `tests/live_moves_driver_page.rs`: the same between two rows of a driver page, in the compiler's shape, a box's, the two mixed, a box whose placement is keyed too, and a box larger than its root on either end (`one_instance_of_a_use_flies_between_rows`, `a_step_back_half_way_carries_into_the_other_shape`, `a_carrys_ends_keep_their_places_in_every_shape`), in Scale mode in each of those shapes, where an end that is the placement is its own box (`a_scaled_carry_stretches_from_its_arriving_end_in_every_shape`), and through sleep, moves and a resize in each (`a_carry_flies_on_through_sleep_moves_and_a_resize`), and the tests named above.
- `paint_order::in_place_a_transfer_draws_what_the_slot_path_drew`: every paint case that transfers, against the recorded references. A turned, scaled or faded component root sorts and is covered as the placement it carries, read at rest from take-off ([UNIV-6476](https://universe.basis.dev/issue/UNIV-6476)). When the end on the upper Screen is the placement itself, it is recorded the same way, as its own placement with no clip of its own, so a sibling that the root's turn reaches past its layout box covers it there as it would beside a box (`a_turned_roots_lift_is_covered_where_the_turn_reaches`).
- The C calls on an in-place page: `nux-capi/src/live_move_tests.rs` and `nux-capi/tests/live_moves_frame_membership.rs`, also prefixed `in_place_`.
- `tests/page_player_membership.rs`: `a_screen_removed_between_frames_leaves_the_other_screen_its_own_copy`.
- The large-Screen bench times a step with one transfer as line (9).

### The layout hold

`css_layout/flight_hold.rs`. While an element flies in place in Layout mode, its parent keeps seeing the element as it rests, so its neighbors do not move, and its inside is laid out at the flight size each frame. The element stays its parent's own Taffy child, with its own style, and the parent pass lays it out exactly as at rest. A flight pass then lays each held element out again, alone, with the request its parent last sent but at the flight size (`TaffyTree::relayout_at_size`, an addition to the vendored Taffy listed in `vendor/taffy-0.15.0-nuxie-css/NUXIE_PATCH.md`). That pass writes only the element's descendants: the element's own Taffy layout stays where its parent placed it, its resting slot.

- The element is a layout node's owner: a box, or a participant such as an image. No Rive object and no Taffy node is added. Taffy is driven differently only in the flight pass of a held element, which runs after every parent pass, outer elements first. The pass of a box that carries a component gives that component's root its flight size in its Taffy style, with no minimum or maximum, and puts the style back.
- Two functions read the result, and both the publish and the debug fresh-solve checker read them: `resting_slot` (the element's place and size in its parent) and `flight_layout` (that place at the flight's size and content). The element is published at its flight layout; its hold keeps its resting slot.
- `resting_box` is the one reader of where an element rests: while held, its resting slot; otherwise its own layout.
- The rest follows the parent through the step: a percentage or stretched size follows a parent resize, and the neighbors move as they would at rest when content inside the element changes (`in_place_hold_rest_follows_a_parent_resize`, `in_place_hold_content_changing_inside_moves_the_neighbors_as_at_rest`). The parent reads everything it reads at rest from the element itself: its margins, baseline, contributions to content-sized tracks, percentage bases and overflow.
- A flight size change asks for a layout solve without invalidating any layout: the parent does not read the flight. The hold's end invalidates the element, so the next parent pass lays its inside out at rest again.
- An absolutely placed descendant of a matched element is placed as CSS places it, and the hold keeps that through the step. When the element is positioned, it is the containing block: the child follows the flight, in its corner at every flight size, and nothing moves at take-off or landing. When the element is static, the child is placed against a farther ancestor at rest and stays placed there while held, carried by the lift (`in_place_a_static_element_with_an_absolute_child_is_placed_as_documented`).
- The flight size is the element's border box, what a flight's ends measure, whatever its box-sizing. Held at its resting border box, a content-box element does not move, and padding keyed during the flight narrows its content the next frame (`in_place_hold_sizes_a_content_box_element_by_its_border_box`). Percentage padding and border resolve against the parent, as at rest. The element's own minimum and maximum sizes clamp the flight size, as they clamp a keyed width (the table's min and max widths).
- A flight larger than the rest reaches no ancestor's scroll range: the parent pass reads the element's resting overflow, which stays (`in_place_hold_a_larger_flight_leaves_scroll_ranges_alone`).
- While held, and in the frame the hold ends, the element's own box does not interpolate: the flight drives it, and it takes its rest at once. A participant's interpolation, smoothing included, is dropped where the hold snaps it, so nothing resumes after the step (`in_place_hold_an_image_over_a_retargeted_animation`).
- A structural change inside a held element re-solves in the flight pass.
- The debug fresh-solve checker (`NUXIE_LAYOUT_VERIFY`) runs the same flight pass on its fresh tree, compares the element with its flight layout and the hold's resting box with its resting slot, and stays on during a step. The hold suite runs with it on.

The hold suite is `mechanical_port/source/layout_flight_hold_tests.rs`. Each case checks, on every frame of a step forward, Back and cancelled halfway: every box outside the element rests where it rested; the element's inside equals a fresh load with the element authored at the flight size; the tree holds the same nodes as at rest; and afterwards the resting layout comes back. Its table runs each parent kind (block, flex row, flex column, grid, baseline-aligned row) against each child property (a fixed size, a size from content, margins, relative insets, percentage padding, a percentage width, flex grow and shrink, a stretched cross size, min and max widths, an aspect ratio, a content box, resting overflow, a scroll container, an absolute position, a margin collapsing through): held at its resting size every box is as at rest, and as the flight size changes everything outside the element stays so.

### Input during a step

The runtime changes nothing about a person's input during a step. Each host turns input off for the whole page while a step runs, and ends what a person holds when the step starts:
- iOS: `ExperiencePageStep.perform` turns input off before the step and on after it. While it is off, pointer, focus, key and queued input work are refused, and `endActiveInput` exits each pointer still down.
- Android: `ExperiencePageStep.perform` turns input off before the step and on in its `finally`. `sceneInputEnabled` is checked at every intake, and `withdrawSceneInput` exits each delivered pointer.

So a copy flying in place takes no input from a person on either phone. The editor Preview does not play steps yet, and must do the same when it does ([UNIV-6463](https://universe.basis.dev/issue/UNIV-6463)). An exit does not end every held gesture, such as a field's selection drag or a scroll's drag; a cancel through dispatch, sent by the hosts, is [UNIV-6462](https://universe.basis.dev/issue/UNIV-6462).

A copy flying in place keeps its own semantic tree, focus and listeners. A focused field stays focused, and its geometry is read every frame, still where it rests. Reading it where the copy draws is a later change.

## Regression assertions

Historical results describe their implementations at the time. Round 4 supersedes semantic-only sleep and the focus-navigation hook. Round 5 replaces the separate live-move mutation boundary and makes all feature collapse reconciliation use one hosted-ancestor visibility rule. Round 6 replaces global bookkeeping and adapter-owned caches with optional native occurrence state. The change to one instance only where a step unit transfers removed homes, coming home, the stay list, loans and holder history: rows below that describe a return home or a loan record that earlier behavior, and their tests were rewritten or deleted with it.

The numeric assertions below are implemented in `crates/nuxie-runtime/tests/live_moves.rs` unless a different owner is named. The focused runtime run `correctfocus3` passed all 37 cases. The whole-suite results and baseline comparisons are recorded in Verification.

| Test in `live_moves.rs` | Assertions |
| --- | --- |
| `in_place_a_focused_fields_geometry_reads_through_a_step` (nux-capi) | A's focused field stays focused, and `nux_player_text_input_geometry` reads it half way and landed where it rests, as before the step. |
| `in_place_focus_stays_on_the_field_and_its_tree_is_untouched` | A field focused on A stays the primary focus at rest, begun, half way and landed; the focus tree, each node's manager and parent are unchanged. |
| `in_place_a_screen_slept_mid_step_lower_sleeps_its_copy_and_the_upper_flies_on` | A put to sleep half way stops drawing its copy; B's copy flies on against A's end as last read; landed and woken, the page draws as one that never slept. |
| `in_place_a_flying_frame_whose_ends_are_the_same_size_solves_what_a_rest_frame_does` | A flying frame of a pair whose ends are the same size runs as many layout passes as a frame at rest. |
| `collapsed_rows_cost_one_row_and_wake_with_data` | 40 active rows make 81 advances and 40 draws. With 39 collapsed: 3 advances and 1 draw. Sleeping data value 777 applies on wake. |
| `timeline_controls_progress_and_path_offset` | Published progress and offsets control flight. There are no child-node controls. |
| `collapsed_semantic_geometry_is_validated_again_before_publishing_on_wake` | A 5,000-rectangle clip fails, is skipped while collapsed, and fails again on wake. Repair restores success. |
| `semantics_enabled_after_collapse_publish_only_active_rows_and_wake_with_stable_ids` | Late enablement publishes 1 field. Wake publishes 2. Two collapse/wake cycles preserve both ids. |
| `published_records_have_their_authored_parents` | Both Step records retain their unit child. |
| `two_artboard_versions_keep_identity_and_draw_bs_copy_on_top` | Red and blue units use distinct artboards. Forward names flights 11 and 12, back names 13 and 14. Actual page draws contain exactly 2 shapes, red then blue both ways: the copy of B, the upper Screen, is on top. Both identities return to their own slots and history is 0. Direct transport between versions is refused. |
| `two_version_fade_multiplies_blended_opacity_at_each_progress` | The opacity above the two elements is 0.4 and 0.8. At progress 0, 0.5 and 1, forward incoming opacity is 0, 0.6, 0.8 and outgoing is 0.4, 0.6, 0. Back incoming is 0, 0.6, 0.4 and outgoing is 0.8, 0.6, 0. With those numbers on the elements themselves each copy keeps its own: forward incoming 0, 0.8, 0.8 and outgoing 0.4, 0.4, 0. |
| `malformed_flight_plans_are_rejected_before_transport` | Unknown flight key 999, a unit artboard mismatch and duplicate flight keys fail before either unit is taken. |
| `landing_draws_each_versions_own_corners_at_once` | Landing at progress 1 with no advance between: b draws 8 on B and a draws 4 on A. A's row sleeps through an advance and wakes, after the landing or before it, and a's first frame draws 4. |
| `a_cancelled_step_leaves_both_versions_at_their_own_corners` | Both draw 6 at progress 0.5. Removing B returns a to A through the unmount's loan return, drawing 4. Removing A returns b home on B through the unused-flight pass, drawing 8. |
| `versions_flying_into_a_row_added_for_the_step_share_corners` | B is added for the step. Both versions draw 6 at the half, then 4 and 8 at home from landing on. |
| `corner_controls_guard_authored_corners` | Without corner keys, or with only three, each version draws its own 4 or 8 in flight. Corner keys on translated units change nothing drawn. A flight record with a NaN corner is dropped at import. |
| `scale_mode_is_read_from_the_published_flight_record` | Mode 0 comes from the file. At progress 0.5 the box remains 100 by 80 and scales by 1.5 and 1.25. |
| `incompatible_wrappers_and_cross_player_moves_are_refused_without_taking_the_source` | Cross-player and mismatched-wrapper refusals preserve source ownership. |
| `another_players_membership_edits_do_not_rebuild_this_players_index` | Changing another player causes 0 index rebuilds in the measured player. |
| `hosted_index_includes_existing_paint_artboard_occurrences_without_live_records` | An ordinary paint host has 2 indexed artboards, including its painted child. |
| `two_flights_read_their_own_published_sizing_modes` | Each flight reads its own record: incoming mode 0 keeps 200 by 120 and scales by 0.75 and 0.8333; outgoing mode 1 reflows to 150 by 100. |
| `removing_a_two_version_landing_screen_settles_survivors_and_allows_the_next_step` | Also: after the cancel, B draws no lift. |

The reader's tests are the `drawn` module, on pages from `css_paint_fixture`, and read the draw through `nuxie_render_stream::frame_draws`: the matrix, opacity and clips the renderer got at each draw. `the_reader_is_the_draw_*` compares `drawn(frame, Live)` with the frame's recorded draw halfway through a flight and at rest, one transform kind away from identity each, and `the_reader_is_the_draw_of_a_frame_fading_as_one_picture`, in the renderer's deferred harness, does so through a canvas and its composite. `rest_is_the_draw_once_the_keys_end_*`, `rest_keeps_a_bound_value_beside_a_key` and `rest_is_the_draw_of_a_css_slot_frames_own_keys` read `drawn(frame, Rest)` with the keys running and compare it with the draw after they end. `rest_takes_a_key_that_ends_off_identity_at_identity` pins that limit, and `resting_boxes_keep_a_bound_value_beside_a_key` holds placement's resting boxes to the same place.

The zoom's tests are the `drawn::zoom` module, on the paint fixture's zoomed pair: unit a, 80 by 60 with corners of 4, and unit b, 160 by 120 with corners of 8, each with a child 10 from its far edges, flown in size mode 1 with zoom 1 forward and 2 on Back. Each expected box is made in the test from recorded draws by the rule. `zoom_draws_both_versions_on_one_box_*` checks, at progress 0, 0.25, 0.5, 0.75 and 1 and one transform kind away from identity each, that the box is the clip in scope at each version's draws, that each version's content hangs from the box's top edge at the box's width, that neither version is laid out again, and that a version at a rule of 0 draws nothing. `zoom_meets_each_version_at_its_own_end` checks each version at its own end with no change across the landing; `zoom_lands_with_a_jump_under_a_key_that_ends_off_identity`, `zoom_lands_on_the_resting_place_while_the_element_animates` and `zoom_reads_the_arriving_screen_laid_out_at_takeoff` pin how A is read. `zoom_hands_over_by_the_rule*` check the rule under a held fade, a faded ancestor and a frame's own opacity; `the_zoom_lives_only_in_a_pair` checks that one unit, or a zoom of 3, flies as ordinary flights and that a pair is dropped whole; `zoom_runs_on_ends_that_arent_plain_rectangles_*` checks skewed, mirrored and empty ends and zero scales; and `zoom_versions_keep_their_strength_under_a_fading_screen` checks a zoom under a fading upper Screen. `zoom_draws_a_version_fading_as_one_picture_on_the_box`, in the renderer's deferred harness, checks a version fading as one picture on the box through a canvas bounded by it.

The paint order tests (UNIV-5635, `docs/CSS_LAYOUT.md` 4.4) are the `paint_order` module, on pages from `css_paint_fixture`: Screens A and B, 400 by 300, every box and unit filled with its own color, read from B's recorded draw stream at progress 0, 0.25, 0.5, 0.75 and 1, both ways unless a row says otherwise. Each asserts that two drawn boxes overlap before it reads their order.

| Test in `paint_order` | Assertions |
| --- | --- |
| `paint_order_01_app_store_card_back_flies_under_the_blur` | Back's flight is drawn before the full screen blur's fill, and card0's flight is drawn last. |
| `paint_order_02_match_red_flies_under_the_panel` | The red's flight is drawn before the panel's fill; the panel's fill before the bar's and Back's flights. |
| `paint_order_02_hit_control_the_red_above_the_panel_takes_the_tap` | With the red authored above the panel, a tap half way through the move fires the red's listener in its flight and the panel's does not, so the red is a real competitor for the tap. |
| `paint_order_02_hit_the_panel_over_the_flight_takes_the_tap` | With the red authored under the panel, after an advance places the flight, the same tap fires the panel's listener and the red's does not. |
| `paint_order_03_calmly_lake_flies_under_the_scrim` | The lake's flight is drawn before the scrim's fill and the chevron after it; the title's, orb's and card's flights are drawn last, in that order. |
| `paint_order_04_list_to_grid_pictures_fly_on_top` | Both toggles: every picture's flight is drawn after every row, cell, title and detail, whose step tracks are taken at rest and whose boxes only touch the pictures. |
| `paint_order_05_catzy_flights_keep_the_dims_place` | The cards', title's and Continue's flights come before the dim's flight, then the dim's flight, Yearly's flight, the ribbon, and the deal's flight last. |
| `paint_order_06_clipping_holder_flight_flies_under_the_badge_outside_the_clip` | The flight is drawn where its element paints in its clipping holder: after the holder's own paint, before the badge inside it and before the box after it. It is drawn outside the holder's clip, and the badge inside it. |
| `paint_order_07_badge_in_a_plain_card_covers_the_flight` | The flight is drawn before the badge in its non-clipping card. |
| `paint_order_08_overlay_in_an_auto_z_wrapper_covers_the_flight` | A z-index 2 overlay in an earlier auto wrapper paints over the flight. |
| `paint_order_09_a_display_write_lifts_the_child_over_the_flight` | A display write mid-flight lifts a z-index 2 child over the flight from the next frame. |
| `paint_order_10_flights_follow_their_anchors_paint_order` | Three flights authored in reverse follow their anchors' paint order. |
| `paint_order_11_resting_01` to `_11` | The flight is under C in every frame through insets, an unkeyed translate, a keyed translate that starts away, a bound rotation, a frame scaled by a binding, a frame turned at rest, unequal ends in Scale and Layout modes, and slots whose origins differ; above C for a keyed rotation that only meets E mid-step; under a later filled slot whose frame's scale reaches E. |
| `paint_order_12_keyed_layout_c_width`, `_d_pushed_by_a_sibling`, `_g_grid_track`, `_p_grid_placement`, `_r_root_grid_track` | The flight is drawn before a box whose width is keyed, a box a keyed sibling pushes, a grid item whose track is keyed, one whose placement is keyed, and an item of a Screen root whose own grid track is keyed, in every frame. |
| `paint_order_12_keyed_layout_w_pushed_through_a_wrapper`, `_f_wrapper_fill`, `_k_absolute_at_a_wrapper_edge`, `_v_placement_in_an_auto_high_grid`, `_t_static_position` | The flight is drawn before a box pushed by an auto-sized sibling that holds a keyed box, an auto-sized box that paints and holds one, an absolute box at the edge of a wrapper a keyed box sizes, a box under an auto-high grid with a keyed placement, and an absolute box at its static position after a wrapper that holds a keyed box, in every frame. |
| `paint_order_12_keyed_layout_h_pushed_through_a_hosted_frame`, `_n_padding_on_a_frames_own_record`, `_l_pushed_by_a_list_row`, `_o_pushed_through_a_plain_node`, `_x_pushed_through_a_translated_box` | The flight is drawn before a box pushed by a slot whose frame holds a keyed box, a slot whose frame keys its own padding, a list whose row keys its height, a plain node that holds a keyed box, and a translated box that holds one, in every frame. |
| `paint_order_12_keyed_layout_m_insets_on_both_axes_stay_measured`, `_q_absolute_keyed_child_leaves_its_parent_measured`, `_u_a_flown_frames_key_leaves_what_follows_measured`, `_y_an_absolute_translated_box_pushes_nothing` | An absolute box with an inset on each axis beside a keyed box, a box whose only keyed child is absolute, a box after an empty anchor whose frame in flight keys a box, and a box after an absolute translated box that holds a keyed box, are read by their geometry: none covers a flight it does not meet. |
| `paint_order_13_a_bound_z_index_drop_uncovers_the_flight` | Under C until C's bound z-index drops below E, on top one frame after. |
| `paint_order_14_hinge_block`, `_flex` | Under a z-index 2 child that follows E, with its container's display block or flex. |
| `paint_order_15_sizes_*` | At two widths and two heights, under a right-anchored C where they overlap, on top elsewhere. |
| `paint_order_16_two_versions_fly_under_the_coverer` | Both versions' flights are drawn before C, and B's version after A's, both ways. |
| `paint_order_17a_a_file_without_flights_keeps_its_order`, `_plain_host_anchor_flies_under_the_later_box` | A file without live-move records draws as before and never sorts again; a plain host anchor's flight is drawn before the later box over it. |
| `paint_order_17b_the_stream_after_landing_matches_rest` | After landing, B's stream equals its stream at rest before the step. |
| `paint_order_17c_the_order_sorts_only_at_take_off_and_landing` | B's draw order change counter changes at take-off and landing and at no frame between, both ways. |
| `paint_order_17d_the_flight_stays_out_of_the_mask_run` | The flight is outside the mask's run of members. |
| `paint_order_18a_a_turned_frame_keeps_its_layer_in_flight` | A frame turned at rest keeps its slot's layer in flight: the later in-flow box is drawn before the flight, as before E at rest. |
| `paint_order_18b_an_opacity_write_lifts_the_flight_over_c` | Writing the flying frame's opacity to 0.5 lifts the flight over C from the next frame. |
| `paint_order_19b_a_cancelled_step_leaves_no_placement` | A cancelled step sorts B once and leaves no placement: a later step's only flight is drawn last, after C. |

The C API unit run `correct03capiunit` passed 4 cases. It covers guarded begin/end, null-name cuts, video id 1073741824 across source/flight/destination/source, and 20 semantic snapshots across focused and unfocused variants. Each variant performs 7 moves. Its 12-byte field value and field id stay equal. Guard cases cover null, unregistered, wrong-thread, reentrant, poisoned, and exhausted-revision calls before reading their string arguments.

The two `live_checkpoint` tests passed in `graphfixed1`. Beginning captures 0 properties. Detached scalar and list writes roll back. A write past a 0-entry bound still rolls back. The C API startup case also verifies late VM-owner assignment during fresh mounting.

The device-shaped video test passed again in `life04capi`. It keeps actual source id 1073741825 across take-off, landing, collapse and wake. With the current fixture that source is also the minimum unit occurrence id. Earlier fixture probes exposed the harness selecting a different minimum id. The device-shaped probes use the real C API for step and presentation acknowledgement, video enumeration and visibility, media commands, semantics, and row collapse and wake. They compare every frame-path counter for one row and forty rows with 39 collapsed, plus a flight. The counter set includes native advance, layout, drawing, hits, event drains, video walks, semantic validation, bound-owner capture, VM-graph visits, and checkpoint touches. Lookups after enumeration add zero scene visits.

## Host performance and visit counts

`life04capi` measures the updated lifecycle fixtures over 20 frames per case. Each frame advances with a pointer move, draws, enumerates videos, checks visibility, and takes a semantic snapshot. The phase timer and every counter are compiled only with `test-support`.

| Case | Step ms | Video enumeration ms | Visibility batch ms | Semantic snapshot ms |
| --- | ---: | ---: | ---: | ---: |
| One row | 0.787840 | 0.092533 | 0.299590 | 0.555346 |
| Forty rows, 39 collapsed | 0.490254 | 0.054213 | 0.110954 | 0.509458 |
| Same page, flight | 0.472402 | 0.039704 | 0.104144 | 0.296854 |
| Semantics enabled after collapse | 1.203311 | 0.105650 | 0.168300 | 0.804715 |

One row, 39 collapsed, and late semantic enablement have exactly these per-frame counts:

| Path | Visits |
| --- | ---: |
| Index rebuild | 0 |
| Native advance | 3 |
| Layout/update | 3 |
| Draw | 3 |
| Pointer routing | 3 |
| Nested-event drain | 6 |
| Video enumeration | 2 |
| Per-video lookup | 0 |
| Semantic validation | 2 |
| Bound-owner capture | 4 |
| VM-graph owners | 9 |
| Checkpoint properties | 1 |

The three lifecycle values add three VM-graph visits to the earlier fixture. One row and 39 collapsed rows still match on every counter.

Flight has the same counts, plus two layout/update entries for its one row and moving unit. Screen A has the inline comparison content. Screen B does not. A flight in B therefore has one video and one semantic field, against two of each on A. The moving unit still appears once.

These are host timings. They do not establish the device 1 ms bar.

## Phases on a driver page

On a driver page ([page-player.md](page-player.md), Driver pages) rows are named by key, not by Screen. The phase reaches a row as inputs of the row's own machine, which the driver writes in its round (`SceneWriter::set_row_input_number` and `set_row_input_bool`); the round's settle lets the machine take the transition the inputs open in that step. A completion the row's machine fires, by a listener or a timeline's `KeyFrameCallback`, is reported with the list's path and the row's key, to the step result in Rust and to the driver in Rust and C. The nameless step by row (`step_begin_row`, `step_end_row`) runs as the nameless step above: it marks the step running and flies nothing, and it holds its arriving row's list item, so the row leaving the list, or its key mounted again as a new row, cancels it. A named step between two rows is the next section.

## Steps on a driver page

A driver page runs a named step between two of its rows, each named by the key the driver mounted it with. A step's ends are rows, not artboards ([UNIV-7113](https://universe.basis.dev/issue/UNIV-7113)): the same component mounted twice is two rows, and a step from an artboard to itself runs between two rows of it.

- **The calls.** `LiveMoves::step_begin_between(root, outgoing_key, incoming_key, name)` and `step_end_between`, `PagePlayer::step_begin_between(artboard, outgoing_key, incoming_key, name, …)` and `step_end_between` ([page-player.md](page-player.md), Driver pages), and C `nux_player_step_begin_between(player, outgoing_key, incoming_key, step_name)` and `nux_player_step_end_between`. Begin flushes membership, runs the arriving row's own update pass, and takes off as `step_begin` does; end lands it when both keys still name the rows it holds and the name is its step.
- **The checks.** Before anything is flushed or marked (`Plan::between`): both keys are mounted on the page's list and name two different rows, the step is published on the root, the step's from and to artboard names are the two rows' own artboards in that order, both rows are awake, no step is running, and what take-off reads from the rows' content is there (`check_rows`): each unit's elements on their rows, each flight record on the upper row, the flight timeline it names, and, for a unit that carries an instance, a component placement at each end, the leaving one holding an instance (`Carried::placements`). Only what reads layout, such as a held element's parent, is refused at take-off, after the flush. A refusal leaves the occurrence usable: Rust `InvalidArgument`, C `INVALID_ARGUMENT`, and C `NULL_ARGUMENT` for a NULL key or step name with a length. A `screens` page refuses both calls, and a driver page still refuses `step_begin` and `step_end` by Screen name.
- **Rows by list item.** The plan holds the two rows by list item (`Ends::Rows`), resolved from the keys at begin, and reads each row's elements and records from that row's own instance. Two rows of one component share no element and no record, so their flights are apart in the hosted index and in the pairing. Either row leaving the list, or its key mounted again in one round, cancels the step before the next frame (the cancel above); another row leaving, asleep or not, does not. The plan looks for a row that left only while a step runs or a copy is in the air, in one pass over the list's rows (`ArtboardComponentList::keyed_rows`), so a driver page at rest reads none of its rows when its membership changes.
- **Records from the upper row.** The upper row is the later of the two in the list's order (`row_keys`), so the host's order at begin decides it: move the incoming row just above the outgoing one going forward and just below it going back, as for Screens (page-player.md, Page shape and row ordering). The step's flight records are read from the upper row only, and a later record there draws above an earlier one. The flight timeline that `flightAnimationId` names is the upper row's animation, played by that row's own machine as the content and host arrange; the lower row's copies of those records, when both rows are one component, are neither read nor changed.
- **Carrying an instance.** A unit that sets `transfers` carries one instance between the two rows as it does between Screens (A transferring unit): take-off, values, landing refill and cancel are the same, and so is a step that takes off and lands in one advance under Reduce Motion (`a_step_that_lands_at_once_still_carries`). A carry host on a driver page is a component placement on a mounted row of the page's list whose own flight key, or its enclosing box's, a transferring unit names for that row's artboard (`hosted_scene::is_carry_host`, read from the page's steps at import as `carry_keys`). A keyed use that only ever flies as two copies is not one, so `replace_instance` still replaces it. A host that keeps its own record of which use holds the instance can read where it actually is: a read by path, such as C `nux_player_scene_text_copy` or `nux_player_island_frames`, resolves through the use that holds it, and returns `NOT_FOUND` through the use left empty for the step, as a write through it does. After landing both resolve, and after a cancel the use that took the instance back, or kept it, resolves (`a_host_reads_where_a_carried_instance_is_through_the_c_edge`). Whether a skipping Back between two rows of one component cuts is the compiler's choice of step, not a runtime rule.
- **Import.** `records::validate_import_shape` treats a root with a flagged keyed list as a page, as it does a root with a `screens` list, so a driver page's steps, units and flight records are checked at import.

Tests: `tests/live_moves_driver_page.rs` (two versions, copies of one key, fades, keyed flight timelines, two rows of one component with a sleeping row between, the cancel by either row, a key mounted again, refusals, a step refused while a layout change is pending, import, a `screens` page still refusing a Screen held twice, and the carry), and `nux-capi/src/player_driver.rs`, `steps_between_rows_through_the_c_edge`, `a_step_between_rows_carries_an_instance_through_the_c_edge` and `a_host_reads_where_a_carried_instance_is_through_the_c_edge`.

## Device fixtures and device qualification

`test -p nuxie-runtime --test live_moves_device_fixture` exports `page1.riv`, `page2.riv`, `page40.riv`, and video inventories. Each Screen has its own lifecycle values at `screen/phase`, `screen/transition`, and `screen/appearances`. Phase uses the string form accepted by the device lifecycle contract: hidden, entering, active, exiting. This also satisfies the current preflight, which requires string-valued phase. Appearances is numeric and starts at zero. The SDK writes it.

The two-row and forty-row pages have two named arrivals. B owns flight key 1 for `t1`. A owns flight key 2 for `back`. Each Screen's default machine has an arrival layer guarded by both entering phase and its step name. Its one-shot timeline keys that flight's `LiveSlot.progress` from 0 to 1 at 60 fps over one second. An Event callback at frame 60 fires `nx_enter_done:t1` or `nx_enter_done:back`. Holding entering holds progress one without replaying the event. Leaving entering or changing the step name returns the layer to idle, so the next entry starts at zero. No progress, path or fade property is VM-bound. These device pages contain a single-version unit; the separate two-version runtime tests cover authored fade multiplying blended opacity.

The builder retains the real font, native input listeners, videos, clipping, and twenty content rows. It validates the payload before writing. Every page checks 20 content rows, 24 layouts, 1 native input field, keyboard/text listeners, keyed x = 30 after 0.3 seconds, and continuity through take-off to x = 50 after another 0.2 seconds. The files are 26,373, 27,741, and 39,353 bytes after the inline-video audio correction below. There are no step or flight copies in the one-row baseline and no `moves.json`.

`lifecycle_writes_play_and_restart_both_authored_arrivals` passes in `life03` and the final whole-suite run `life06runtime`. It drives arrivals using only Screen phase/transition writes and step begin/end calls. It checks both directions twice, progress 0, 0.5 and 1, exactly one completion event per traversal, and no repeated event while entering is held. It checks 8 traversals, 24 progress samples, 8 completion events, both start guards and 126 lifecycle defaults across 42 Screens in the two-row and forty-row pages.

The six builder outputs are available at `/private/tmp/live-moves-runtime-v2-device-fixtures`. The original lifecycle exports matched all six SHA-256 values from the whole-suite run `life06runtime`. The RIV files now include the inline-video audio correction below. Fingerprints are retained in `lifecycle-device-fixtures.json` in the correction verification directory. The device harness preflight passed for all three pages with `--emit-contract`; its three `lifecycleN.json` files are alongside the pages and inventories. It validates the video inventory, new records, authored one-second progress tracks and completion declarations.

Runtime behavior and ported files were unchanged by this fixture correction. iOS Simulator, Android emulator, and Bat Phone qualification has not run here. The supplied runner accepts host Rust package checks and tests, so physical device playback remains the harness's next check.

## Review round 1

Later removed: the loan returns and holder history this round describes went with the change to one instance only where a step unit transfers (State and lifetime).

This round fixes all six findings on top of `731bff2e84370435dcb718660c774b42bcc40d5e`. Changes remain uncommitted. Every regression reached its reported failure before its fix. Rust builds and tests used the supplied request-file runner only.

| Finding | Fix and regression |
| --- | --- |
| 1. Checkpoint overflow | `nux-capi/src/lib.rs` poisons the occurrence before reporting live checkpoint overflow. VM rollback cannot undo input, playback, poses or ownership. `live_moves_checkpoint_overflow_poisons_the_occurrence_after_playback` imports two instances sharing a bounded schema and authors 4,097 to-source bindings. A 0.5-second timeline advance reaches x = 50 before overflow. Subsequent draw, step begin and player step must return `RuntimeError`. A two-property control succeeds. Red: `review1r1g`, draw returned `Ok` after overflow. |
| 2. Missing landing row | Preparation cancels the entire active step if a flight holder or landing slot has disappeared. The existing settlement pass returns surviving loans and releases orphans. The rule that a holder returns other Screens' loans before removal remains in place. `removing_a_two_version_landing_screen_settles_survivors_and_allows_the_next_step` puts both flights in B, removes their outgoing landing row A, then checks zero flights, zero history, the incoming unit's identity in B, and a successful later cut. Red: `review1r2`, the active flights remained. |
| 3. Inherited flight opacity | The follower compensates with the parent's effective `world_transform_child_opacity()`, matching rendering. `flight_drawn_opacity_matches_ends_under_translucent_ancestors_and_hosts` checks progress 0 and 1 against normal source and destination paints under ancestor opacity 0.5, hosted opacity 0.5, and both. It also checks the landed paint. The ancestor-only endpoints are 0.4 and 0.3. Red: `review1r3`, source opacity was 0.2 instead of 0.4. |
| 4. Keyboard focus | A small commented `FocusManager` hook checks active hosted ancestry for navigation stops. It leaves held primary focus intact. `collapsed_rows_are_skipped_by_next_and_previous_focus_and_wake_with_the_same_nodes` uses the existing font-backed device fixture. Three collapse/wake cycles exclude B in both traversal directions, retain A as a stop, and restore B with the same focus-node identity. Red: `review1r4b`, forward traversal entered B while collapsed. The existing focused semantic-boundary regression also passes. |
| 5. VM list projection | List notifications and rollback invalidate cached filtered children, including outside a live frame. Weak cache observers retain no player or model arena. The frame falls back to current list children immediately; the next frame rebuilds the projection. `projected_vm_lists_refresh_before_hosted_membership_changes` edits the Screen list both inside and outside a frame while the hosted membership stamp stays unchanged. It checks added-model reachability, delivery of value 321, continued sleeping-model exclusion, removal, and rollback after a provisional projection rebuild. Red: `review1r5`, the added model was unreachable. |
| 6. Layout flight placement | A small commented `NestedArtboardLayout` hook skips layout placement while the full flight pose override is active. Ordinary layout is unchanged. `a_layout_flight_with_nonzero_placement_matches_both_endpoints` starts with a flight placement of x = 170, checks all six matrix entries at progress 0 and 1, and lands the same unit at (260, 25). Red: `review1r6`, take-off x was 170 instead of 0. |

The cache invalidation uses the existing Nuxie list-change bridge. This keeps the ported list implementation untouched. The only new ported edits are the navigation-stop guard and the layout-placement guard. No schema, header, export or ABI changed.

### Review verification

All checks below passed with the normal repository build settings. There are no remaining failures. The two ignored runtime unit cases were already ignored.

| Check | Runner | Result |
| --- | --- | --- |
| `test -p nuxie-runtime --test live_moves` | `review1v01` | 42 passed, 0 failed. |
| `test -p nux-capi --lib live_moves` | `review1v02` | 5 passed, 0 failed. |
| `test -p nux-capi` | `review1v03` | 216 passed, 0 failed. |
| `check -p nux-capi --all-targets` | `review1v04` | 26 targets passed. |
| `check -p nuxie-runtime --all-targets` | `review1v05` | 235 targets passed. |
| `test -p nuxie-runtime --lib` | `review1v06` | 691 passed, 0 failed, 2 ignored. |
| `test -p nuxie-runtime --test host_focus_input` | `review1v07` | 4 passed, 0 failed. |
| `test -p nuxie-runtime --test focus_retained_tree` | `review1v08` | 4 passed, 0 failed. |
| `test -p nuxie-runtime --test upstream_focus_wave_b3` | `review1v09` | 109 passed, 0 failed. |
| `test -p nuxie-runtime --test upstream_focus_b36aa3d0` | `review1v10` | 3 passed, 0 failed. |
| `test -p nuxie-runtime --test upstream_focus_lifetime_58c2f5e8` | `review1v11` | 7 passed, 0 failed. |
| `test -p nuxie-runtime --test semantic_focus_runtime` | `review1v12` | 10 passed, 0 failed. |
| `test -p nuxie-runtime --test upstream_semantic_focus_list` | `review1v13` | 2 passed, 0 failed. |
| `test -p nuxie-runtime --test host_view_model_list_projection` | `review1v14` | 10 passed, 0 failed. |
| `test -p nuxie-runtime --test upstream_view_model_change_window` | `review1v15` | 18 passed, 0 failed. |
| `test -p nuxie-runtime --test layout_minimum_contract_tests` | `review1v16` | 16 passed, 0 failed. |
| `test -p nuxie-runtime --test upstream_legacy_layout_transform` | `review1v17` | 3 passed, 0 failed. |
| `test -p nuxie-runtime --test native_layout_proxy_visibility` | `review1v18` | 1 passed, 0 failed. |
| `test -p nuxie-runtime --test upstream_layout_matrix` | `review1v19` | 1 passed, 0 failed. |
| `test -p nuxie-runtime --test live_moves_device_fixture` | `review1v20` | 2 passed, 0 failed. |
| Device preflight | `check_live_fixture.py` | Rows 1, 2 and 40 passed. |
| Generated Bazel files | `python3 tools/bazel/generate.py --check` | Passed. |
| Formatting and whitespace | `rustfmt --check`, `git diff --check` | Passed. |

The device builder is unchanged. Fresh export hashes and all nine existing RIV, inventory and lifecycle artifacts match the start of this round. The unchanged device preflight passes for rows 1, 2 and 40. The wider checkpoint fixture and layout flight fixture are separate `test-support` builders and do not affect device bytes.

Red and green test logs, counts, fixture hashes, preflight output and check results are retained in `/private/tmp/live-moves-review1`. Runner request logs remain in the supplied `runtime-runner-v2` directory. The earlier full-runtime main comparison below is historical evidence from the fixture correction, not a new whole-runtime run for this review.

## Android inline-video audio correction

Only the inline comparison Video now authors `muted=true`. The unit Video remains audible. This avoids the inline player's competing Android audio-focus request. The export validator checks both mute values.

Runner `inlinemute01`, `test -p nuxie-runtime --test live_moves_device_fixture`, passed both tests. Preflight passed for rows 1, 2 and 40. Each RIV differs from the prior export by exactly one four-byte property insertion on `inlineClip`, definition 1, component 22. Removing those four bytes reproduces the original file exactly. Record identities, inventories and lifecycle files are unchanged. Verified exports replace the files in `/private/tmp/live-moves-runtime-v2-device-fixtures`. Logs, before/after bytes and hashes are in `/private/tmp/live-moves-inline-muted`.

## Review round 2

Later removed: the coming-home owners this round's preflight checks went with the change to one instance only where a step unit transfers (State and lifetime).

This round fixes both findings on top of `62c1a0269225e942a34605c873761ee31c359880`. Changes remain uncommitted. No ported file, schema, C API surface or device builder changed.

`records.rs` now shares whole-step validation with `plan.rs`. Import rejects the whole file when a step repeats an incoming unit, outgoing unit or flight key across mappings. A single-version mapping may name its one flight twice. Different mappings may still use the same unit key in opposite roles. The existing `LiveStep` clean lifecycle provides import validation after all children are linked, so no ported import hook is needed. Calls validate before preparation can discard fresh flight mounts and again before building the ownership schedule. Preflight also rejects repeated coming-home owners or destinations, and fresh destinations that overlap any scheduled move.

`overlapping_step_units_are_rejected_before_any_slot_changes` first runs a valid four-flight control with two unit definitions and four instances. It then checks three invalid plans at the call: duplicate incoming keys, duplicate outgoing keys, and a shared flight. Every one of the 12 slots keeps its prior instance identity or empty state; flights and retained history remain zero. `import_rejects_overlapping_step_unit_records` checks that the same three malformed files fail import. Before the fix, `review2red1b` passed 42 cases and failed both regressions. Import accepted duplicate incoming key 2. At the call, the `1 -> 2`, `2 -> 2` plan discarded B's unit and moved A's unit before returning an error.

`collapse.rs` now marks the list's `RENDER_OPACITY` dirty on wake. Its existing native update reapplies inherited opacity to active rows, alongside the existing transform refresh. No row identities change and sleeping rows stay out of those updates. This reuses the native opacity calculation without changing ported code.

`waking_a_row_refreshes_inherited_opacity_and_world_transform` checks three host states after a sleeping row wakes: opacity and translation `(1, 70, 30)`, `(0.5, 70, 30)`, and `(0.25, -12, 18)`. The rendered paint opacity must match the literal value. The complete canonical draw recording must match a never-collapsed control with the same host edits. The control must differ from its pre-edit recording, and the woken unit keeps its identity. In `review2red2`, the plan regressions passed and the wake regression failed with expected opacity 0.5, actual 1: 44 passed, 1 failed. The world-transform control already passed before the fix.

### Round 2 verification

| Check | Runner | Result |
| --- | --- | --- |
| `test -p nuxie-runtime --test live_moves` | `review2v01` | 45 passed, 0 failed. |
| `test -p nux-capi --lib live_moves` | `review2v02` | 5 passed, 0 failed. |
| `test -p nux-capi` | `review2v03` | 216 passed, 0 failed. |
| `check -p nux-capi --all-targets` | `review2v04` | 26 targets passed. |
| `check -p nuxie-runtime --all-targets` | `review2v08` | 235 targets passed. |
| `test -p nuxie-runtime --test live_moves_device_fixture` | `review2v06` | 2 passed, 0 failed. |
| `test -p nuxie-runtime --lib` | `review2v07` | 691 passed, 0 failed, 2 ignored. |
| Device preflight | `check_live_fixture.py` | Rows 1, 2 and 40 passed. |
| Generated Bazel files | `python3 tools/bazel/generate.py --check` | Passed. |
| Formatting and whitespace | `rustfmt --check`, `git diff --check` | Passed. |

The first runtime all-target attempt, `review2v05`, compiled all 235 targets successfully, then the runner failed during artifact copying with `FileNotFoundError` for `nuxie-runtime__test_upstream_text_input_native`. The unchanged retry, `review2v08`, passed. Both logs are retained. The two runtime unit ignores are the existing hidden `.frame_probe` report-only sweeps.

All checks used the supplied request-file runner and normal repository build settings. No failure remains. The device builder and all nine existing RIV, inventory and lifecycle artifacts match their hashes from the start of this round. Fresh exports match all six original RIV and inventory hashes. The fixture preflight also passes for rows 1, 2 and 40. Evidence is retained in `/private/tmp/live-moves-review2` and the runner request directory. Earlier whole-runtime main comparisons below are historical; this round runs the suites listed above.

## Review round 3

Later removed: the coming-home history this round shares between players went with the change to one instance only where a step unit transfers (State and lifetime).

This round fixes three findings by their two causes on top of `323808ec3e`. Changes remain uncommitted. No ported file, schema, export or device builder changed. The generated C header changes only the video ID lifetime comment.

### Occurrence ownership and mutation publication

`ArtboardOccurrence` now owns `LiveMoves`, `VideoOccurrences` and the scene frame revision. Every player of that occurrence uses the same controller, active index, flights, rows and coming-home history. Closing a player does not discard the occurrence's flight. The existing occurrence mutation guard makes this safe without rejecting a second player. Player selection and explicit global VM contexts retain their existing ownership.

The three calls in `live_moves.rs` capture VM owners before mutation and finish through `commit_legacy_runtime_change_or_poison()`. It resolves exact changed owners across the pre-mutation and current scene, reserves one mutation generation, and calls `mark_observable_mutation()` on those owners. Another occurrence holding the same model therefore requests presentation. Unrelated models are not invalidated. Captures and owner resolution use the existing boundary, including its poison behavior on a post-mutation failure.

The landing test also exposed stale parent prop bindings targeting discarded fresh destination and flight mounts. A subsequent row settlement wrote 321 to two retired models outside the active owner scope. `transport.rs` now detaches those live bindings when discarding a mount. Saved prop templates remain available for adoption. This keeps the boundary's exact-owner checks intact and needs no ported hook.

### Retained video control

`HostedIndex` retains a weak identity list alongside its active list. The video control table discovers every retained video when membership changes. It drops removed mounts and retains IDs across collapse and wake. Frame enumeration still scans only active boards. Visibility first checks the active ID set, so a sleeping retained video reports false while control, observations and decoder reclaim remain available by ID.

The existing playback reclaim operation now runs for sleeping videos. It clears readiness and advances the decoder generation. The replacement's ready observation seeks to retained playback position before restoring play intent. No playback controller behavior changed.

### Round 3 regressions

| Finding | Regression in `nux-capi/src/live_move_tests.rs` | Assertions |
| --- | --- | --- |
| A1. Independent player controllers | `live_moves_players_share_the_occurrence_flight_and_history` | A takes off, B enumerates and advances, and A lands. B starts coming home and A ends it. Video IDs agree. A then starts another flight and closes; B advances and lands it. |
| A2. Unpublished binding writes | `live_moves_publish_exact_binding_owners_on_takeoff_landing_and_wake` | Another occurrence holds the transported unit's existing model. Take-off writes 200, landing writes 321, and wake writes 456. Each refuses the observer's old presentation revision. A sleeping source edit has not yet written the unit. An unrelated model's presentation revision remains valid throughout. |
| B. Sleeping videos lose control lookup | `live_moves_sleeping_video_can_reclaim_and_resume_the_same_id` | An authored 2.5-second seek opens decoder generation 1 and plays. Collapse removes the video from enumeration and visibility. Reclaim while asleep returns generation 2. Suspension commands still work. Wake keeps the ID, ignores old ready, and emits seek to 2.5 before play for generation 2. Duplicate ready emits nothing. |

The final three regressions were rerun against `323808ec3e`'s production code, retaining only the new tests and test-support variant. Runner `r3baseline` passed the five existing cases and failed all three new cases. A1 returned `InvalidArgument` when A tried to land after B's enumeration and advance. A2 accepted the other holder's stale presentation revision after take-off. B returned `NotFound` when reclaiming the sleeping video. Restoring the fixes passed all eight cases in `r3bgreen2`. The temporary baseline source replacement was restored byte for byte from saved fixed-source hashes before final verification.

The full C API run also passed `live_moves_collapsed_device_probe`. Its existing visit-count assertions still exclude sleeping rows from frame work. In this debug host run, 20 iterations reported the following averages. These timings are observations, not test thresholds.

| Scene | Enumerated videos | Semantic nodes | Step average (ms) |
| --- | --- | --- | --- |
| 1 row | 2 | 2 | 0.724510 |
| 40 rows, 39 asleep | 2 | 2 | 0.634100 |
| 40 rows, one flight, 39 asleep | 1 | 1 | 0.188996 |
| 40 rows, late semantics, 39 asleep | 2 | 2 | 0.558012 |

The video regression uses a separate `test-support` builder variant. Existing generic fixture bytes and exported device fixtures retain their authored structure.

### Round 3 verification

| Check | Runner | Result |
| --- | --- | --- |
| `test -p nuxie-runtime --test live_moves` | `r3v01` | 45 passed, 0 failed. |
| `test -p nux-capi --lib live_moves` | `r3v02` | 8 passed, 0 failed. |
| `test -p nux-capi` | `r3v03` | 219 passed in 22 targets, 0 failed. |
| `check -p nux-capi --all-targets` | `r3v04` | 26 targets passed. |
| `check -p nuxie-runtime --all-targets` | `r3v05` | 235 targets passed. |
| `test -p nuxie-runtime --test live_moves_device_fixture` | `r3v06` | 2 passed, 0 failed. |
| `test -p nux-capi --test video` | `r3v07` | 9 passed, 0 failed. |
| `test -p nux-capi --test video_properties` | `r3v08` | 10 passed, 0 failed. |
| `test -p nux-capi --lib video` | `r3v09` | 7 passed, 0 failed. |
| Device preflight | `check_live_fixture.py` | Rows 1, 2 and 40 passed. |
| Generated Bazel files | `tools/bazel/generate.py`, then `--check` | Passed. |
| C surface and layout contracts | `check-nux-capi-surface.py`, `check-nux-capi-layout.py` | Passed. |
| Formatting and whitespace | `rustfmt --check`, `git diff --check` | Passed. |

Every final runner request exited 0. No final verification failure remains, so no new main comparison was needed. The three expected regression failures against the pre-fix commit are recorded separately above. Earlier whole-runtime comparisons below remain historical.

The device builder and all nine existing RIV, inventory and lifecycle files match their hashes from the start of this round. Fresh fixture exports match all six original RIV and inventory hashes. Preflight passes without rewriting the contracts. Evidence, logs, baseline results and fixture hashes are retained in `/private/tmp/live-moves-review3` and the request directory. Only newly copied `target/debug` artifacts were removed after verification; the existing text-input clock probe and platform build directories were preserved. No direct cargo or Bazel invocation was made, and nothing was committed.

## Review round 4: collapse and drawing redesign

This redesign is on top of `163d6bd7d0`. Changes remain uncommitted. Records, ABI, device builder, and device fixture bytes are unchanged.

### One native collapse path

Sleeping a row collapses its artboard's top-level component children through the existing virtual component collapse. The artboard root stays awake, as upstream requires. Wake uncollapses those children and settles their retained binding dirt. Native component collapse now supplies drawable and hit exclusion, focus eligibility, component-target binding suspension, semantic membership, and dirty-component catch-up. No semantic nodes are cleaned up or rebuilt for sleep or a move within the same semantic manager.

List rows live outside the component tree, and upstream nested hosts stop component collapse at artboard boundaries. The maintained row index therefore remains necessary for list advance, machine binds, draw and hit entry, layout collection, and the runtime's video, model, semantic-validation, event and checkpoint walks. Decoder control still uses every retained video's stable ID.

The list's existing collapse suffix composes `list collapsed || row asleep`. Its native semantic-boundary operation stays inside that suffix. A small opt-in hook collapses row contents too, and reconciles hosted boundaries recursively. Opt-in persists after wake so later native list uncollapse can reconcile a row that was woken while its list was hidden. Ordinary upstream lists retain their existing behavior. Structural collapse visits all retained rows; frame geometry work still uses active rows. Native opacity inheritance reaches retained row roots when list opacity changes; sleeping children keep dirt for uncollapse. There is no feature wake-time opacity re-dirty.

Every `move_live` attachment reconciles the destination's effective component collapse through `NestedArtboard`'s existing collapse suffix. That suffix restores or removes the transported unit's existing semantic boundary and descendants. Reconciliation also handles nested hosts whose own collapse bit did not change during the attachment. Late semantic enabling uses the same row reconciliation rather than a separate visibility rule.

Removed hooks and feature helpers:

- The ported `FocusManager::is_focus_stop` guard and `live_move::focus_stop_allowed`. Native focus eligibility now sees collapsed components.
- `hosted_scene::collapse_new_row_semantics` and `resume_semantics`, including their direct feature calls to semantic boundary collapse.
- The wake-time list `RENDER_OPACITY` re-dirty. Native inheritance and retained component dirt supply catch-up.
- The follower's manually composed `board_to_root` transform.

The small list collapse and late-semantic-enable hooks remain because upstream collapse stops at artboard boundaries. Existing active-index, ownership and layout override hooks remain. The layout override hook still prevents applying authored placement twice while a full flight transform is active.

### One draw-pose projection

`follow.rs::draw_pose` reads rendered opacity and effective child opacity, and projects a component's world basis through the existing `Artboard::semantic_root_transform`. That native drawing-contract projection already includes artboard self transforms, frame origins, the list host's full `draw_transform_for_index()` matrix, and nested layout placement. Both endpoints and the flight parent use this one function. Following converts the blended root pose through the inverse parent draw pose and compensates for the same effective child opacity used by rendering. No new pose hook was added inside ported code.

### Regressions and verification

The three requested regressions were run against unchanged `163d6bd7d0` production sources, retaining only the new tests and test-support path variant. Runner `r4baseline` failed all three: a cut left the field absent, wake under a hidden list exposed it, and the flight's first rendered bound was 249.5 instead of 67.5. All eight fixed production paths were then restored and verified byte for byte. The intermediate compiler and recording-helper failures are retained in the logs; they were corrected before this baseline run.

| Finding or contract | Regression | Assertions |
| --- | --- | --- |
| 1. Cut out of a sleeping row | `sleeping_row_cut_restores_semantics_round4` | A to B, sleep B, cut to expanded A. The same field id becomes visible again. |
| 2. Lossy list-row poses | `follow_path_rows_draw_the_same_bounds_at_flight_endpoints_round4` | A real `ListFollowPathConstraint` gives the two rows tangents more than one radian apart. Row scales are `(1.5, 0.75)` and `(0.65, 1.3)`. Independently recorded renderer matrices and painted path vertices give matching bounds at progress 0 and 1 and after landing, within 0.002. The existing inherited-opacity and nonzero-layout-placement regressions also pass. |
| 3. Wake under a hidden list | `wake_under_a_collapsed_list_keeps_semantics_hidden_round4` | Individual sleep, native list collapse, individual wake exposes no field. List uncollapse restores the same field id. The inverse order keeps an individually sleeping row hidden through list uncollapse. |
| SDK identity | C API `live_moves_sleep_wake_and_hidden_transfers_keep_sdk_identities_round4` | The same TextInput semantic object and id, and opaque SDK video id, survive sleep/wake, a cut out of a sleeping row, and direct compatible moves into and out of one. Snapshots show exactly one field when visible and none when asleep. Video enumeration excludes asleep instances; control lookup still accepts their original id. The observed ids were semantic 6 and video 1073741824. Steps intentionally require an awake incoming Screen, so the hidden-destination case uses the public Rust transport seam. |
| Native wake work | `one_wake_in_forty_rows_reports_native_dirt` | Wakes B in the unchanged 40-row device fixture after 39 rows sleep. Every root artboard stays uncollapsed. The other 38 sleeping rows and their retained instances have identical dirt before and after wake. |

The first passing runtime run, `r4g01`, passed all 49 cases. Its single wake measured 0.217583 ms for the wake call and 1.543875 ms for the next normal zero-time advance and settle. Dirt changed on 25 components: Page 2, B 22, and the hosted mascot 1. Added bits were `0x00c4`: COMPONENTS, TRANSFORM and WORLD_TRANSFORM. Removed bits were `0x0001`: COLLAPSED. There was no added RENDER_OPACITY bit. These are debug-host observations, not performance thresholds.

The existing visit-count regression still reports 81 versus 3 advances and 40 versus 1 draw for 40 expanded rows versus 39 sleeping rows. Its 100-advance timings in `r4g01` were 101.058458 ms expanded, 1.571625 ms sleeping, and 2.210291 ms for the one-row control. The same-node focus traversal, late semantics, binding-owner publication, decoder replacement, opacity catch-up and transform catch-up regressions also pass.

The nested-list regression `nested_list_descendants_follow_the_same_native_collapse_path` also covers a unit that hosts another list. The first fixture attempt passed a model instead of a native list item and was corrected. With the valid fixture, `r4nestedRed2` reproduced a semantic field still visible after moving the unit to B and sleeping B. Reconciliation now invokes the native list suffix too, preserving a child row's own sleep state. The final test checks sleep/wake, child sleep through ancestor wake, a cut-style transport out of sleeping B, and the same nested field id.

The final runtime run `r4final01` passes all 50 cases. Its wake call measured 0.146417 ms and the following zero-time settle measured 1.053250 ms. Dirt changes are the same 25 components and the same flags as above. Its 100-advance measurements were 36.939458 ms expanded, 1.472000 ms with 39 sleeping rows, and 1.272125 ms for one row. Wall timings vary with host load; visit counts remain exactly 81/3 advances and 40/1 draws.

The final C API collapsed-device probe also keeps every steady-frame counter equal between one row and 40 rows with 39 asleep (including late semantic enabling): index rebuilds 0, advance/layout/draw/hit 3 each, video enumeration 2, lookup walks 0, semantic validation 2, owner capture 4, checkpoint 1, value graph 9, and nested-event drains 6. Its 20-frame step averages were 0.285531 ms for one row and 0.332261 ms for 40 with 39 asleep. One active flight averaged 0.252917 ms. These are host observations; no device timing claim is made.

### Final round 4 verification

| Check | Runner | Result |
| --- | --- | --- |
| `test -p nuxie-runtime --test live_moves` | `r4final01` | 50 passed, 0 failed. |
| `test -p nux-capi --lib live_moves` | `r4final02` | 9 passed, 0 failed. |
| `test -p nux-capi` | `r4final03` | 220 passed in 22 targets, 0 failed. Includes C API focus, semantic and video suites. |
| `check -p nux-capi --all-targets` | `r4final04` | 26 targets passed. |
| `check -p nuxie-runtime --all-targets` | `r4final05` | 235 targets passed. |
| `test -p nuxie-runtime --test live_moves_device_fixture` | `r4final06` | 2 passed, 0 failed. Authored lifecycle playback and all three exports pass. |
| `test -p nuxie-runtime --lib` | `r4final07` | 691 passed, 0 failed, 2 existing report-only cases ignored. |
| `test -p nuxie-runtime --test upstream_focus_wave_b3` | `r4final08` | 109 passed, 0 failed. |
| `test -p nuxie-runtime --test semantic_focus_runtime` | `r4final09` | 10 passed, 0 failed. |
| `test -p nuxie-runtime --test upstream_semantic_focus_list` | `r4final10` | 2 passed, 0 failed. |
| `test -p nuxie-runtime --test nux_video` | `r4final11` | 31 passed, 0 failed. |
| `test -p nuxie-runtime --test video_properties` | `r4final12` | 7 passed, 0 failed. |
| Device harness preflight | `check_live_fixture.py` | Rows 1, 2 and 40 pass. |
| Generated Bazel files | `tools/bazel/generate.py`, then `--check` | Passed. |
| C surface and layout contracts | `check-nux-capi-surface.py`, `check-nux-capi-layout.py` | Passed. |
| Formatting and whitespace | `rustfmt --check`, `git diff --check` | Passed. |

Every final request exited 0. No verification failure remains, so no new main comparison was needed. Expected regression failures against the pre-redesign code are recorded separately above. The first complete C API and all-target runs (`r4v03` to `r4v05`) also passed, then were repeated after the nested-list boundary correction. Remaining focused checks were held until that correction to avoid unnecessary requests.

The device builder and all nine existing RIV, inventory and lifecycle files retain their starting hashes. Fresh exports match all six original RIV and inventory hashes. Preflight passes without changing contracts. All production and test sources match the hashes saved before final verification. Evidence and logs are retained in `/private/tmp/live-moves-redesign4` and the request directory. The 259 newly copied `target/debug` artifacts were removed after verification; the preexisting text-input clock probe and platform build directories were preserved. No direct cargo or Bazel command was run. Nothing was committed.


## Review round 5: shared visibility and mutation boundaries

The starting revision is `4241d8b941`. These changes are uncommitted. Records, ABI signatures, flight poses and device fixture contents are unchanged.

### A. One effective hidden state

`live_move/collapse.rs::effectively_hidden` is the one feature visibility rule. It checks component collapse and row sleep, then crosses each hosted artboard boundary through the actual host and row identity. It keeps walking through enclosing nested artboards and the containing Screen. It accepts a borrowed component so the native list collapse suffix can use it without reborrowing that list.

Sleep, wake, slot attachment, nested host reconciliation, late semantic enabling and the plan's active-row checks all use this rule. The cached row membership indices remain for per-frame loops. The list suffix applies it to each managed row. The old local list-bit test and carried hidden argument are removed. Ordinary lists that have not opted into row sleep retain their native collapse path. A wake only flushes retained binds if the resulting effective state is visible. Upstream component collapse still owns descendant dirt, focus, semantic membership and opacity catch-up.

`nested_row_wake_under_sleeping_screen_defers_semantics_and_binds_round5` builds a list inside a nested unit inside Screen A. It sleeps the inner row and Screen A, changes the inner row's prop source to 777, then wakes the inner row. The list's own collapse bit is false, yet the TextInput stays absent and the bound prop stays at 200. Waking Screen A restores the same semantic id and applies 777. Against the original production code, runner `r5aRed2` fails with actual 777 versus expected 200 during the inner wake. Its earlier setup attempt was corrected to mount the inner data context before testing; that setup failure is not regression evidence.

### B. One player mutation boundary

`lib.rs::player_operation_body` now contains the existing player step boundary. Both `player_step_body` and the three status-only live-move calls enter that body. Live-move requests are decoded after the common handle, thread, occurrence and reentrancy checks. They use the existing global subscriptions and scene roots, bounded checkpoint and change capture, value-policy passes, delegate transaction, exact changed-owner publication, render revisions and post-mutation poison policy. A refused request that changed no ownership, components or captured VM values leaves the occurrence usable. Revision exhaustion is checked before reading request strings.

A live operation replaces only the playback-advance action. It does not dispatch frame input, advance playback, increment the scene step or run the follower a second time. The common result firewall publishes and commits its internal result, then the status-only adapter frees it. The C signatures stay the same.

Deleted from `live_moves.rs`: `change`, `boundary`, their separate handle and occurrence guards, bound-only `begin_bound_view_model_change_capture`, direct `commit_legacy_runtime_change_or_poison` call, independent render-revision precheck and separate panic wrappers. The module now only decodes requests and applies their runtime operation. The existing legacy helper remains for other API boundaries.

`live_moves_global_only_boundary_publishes_and_notifies_round5` uses two players that share a global Unit model. The writer has no explicit main-model bind. Take-off writes 200, landing writes 321 and wake writes 456. Each operation invalidates the observer's acknowledged render revision and delivers the property's notification exactly once after commit. `live_moves_use_step_publication_poisoning_round5` injects the existing step-publication panic separately after take-off, landing and wake. Each returns RuntimeError, poisons the occurrence and refuses its next mutation. Against the original production code, `r5bRed2` fails both tests: the observer accepts its stale revision, and the old live-move path ignores the publication failure injection. The existing guard, exact-owner publication and checkpoint-overflow poison regressions also pass in the shared boundary.

### C. No row scan without transported loans

Still holds after the change to one instance only where a step unit transfers, with a loan now meaning a flight slot holding an instance in the air.

`transport.rs` records lists with actual transported holders as weak identity observations. Ownership transfer and discard update this registration at the ownership change. It retains no artboard arenas. `return_row_loans` returns before borrowing or scanning a list when no transported holder is registered, including files without records. For lists that do hold loans, the hook builds the next membership set once instead of doing linear `next.contains` for every row.

`ordinary_ten_thousand_row_append_does_no_live_move_work_round5` imports a file with no live-move records, realizes 10,000 ordinary rows and appends one through its public view-model list. The test-support `loan_row` counter measures the unmount hook's realized-row visits. Against the original hook, `r5acRed` records 10,000 visits and fails. The fixed append realizes 10,001 rows with zero loan-row visits. There is no wall-time assertion. Existing loan-return and disappearing-holder regressions still pass.

### Formatting and verification

Rustfmt uses edition 2024. All 47 Rust files changed by this branch from `origin/main` were formatted. A full workspace check also found 52 renderer and pixel-compare files whose original bytes matched `origin/main`; those changes are formatting only. For each, the saved original bytes were checked against main, and running rustfmt on those bytes reproduces the current file exactly. The equivalent full `cargo fmt --all -- --check` target set was checked by calling rustfmt directly over 458 roots from 31 workspace manifests. It passes. Cargo and Bazel were not invoked directly.

The focused runtime run `r5green01` passes all 52 tests. This includes the earlier hidden-transfer, field/video identity, list-path pose, layout placement, inherited opacity and wake catch-up cases. The 40-row visit counts remain 81 versus 3 advances and 40 versus 1 draw. The retained single-wake measurement is 0.126458 ms for wake and 1.011417 ms for zero-time settlement. It changes the same 25 components, adding dirt `0x00c4` and removing `0x0001`, with no RENDER_OPACITY re-dirty. These are host observations, not timing thresholds.

The full C API device-shaped probe also keeps one-row and 40-row steady-frame counts equal with 39 asleep: advance/layout/draw/hit 3 each, video enumeration 2, lookup walks 0, semantic validation 2, owner capture 4, checkpoint 1, value graph 9, nested-event drains 6 and loan-row visits 0. Its 20-frame averages are 0.379265 ms for one row and 0.353635 ms for 40 with 39 asleep. These are host measurements.

| Check | Runner or command | Result |
| --- | --- | --- |
| `test -p nuxie-runtime --test live_moves` | `r5green01` | 52 passed, 0 failed. |
| `test -p nux-capi --lib live_moves` | `r5bGreen2` | 11 passed, 0 failed. |
| `test -p nux-capi` | `r5v03` | 222 passed in 22 targets, 0 failed. Includes global models, focus, semantic and video coverage. |
| `check -p nux-capi --all-targets` | `r5v04` | 26 targets passed. |
| `check -p nuxie-runtime --all-targets` | `r5v05` | 235 targets passed. |
| `test -p nuxie-runtime --test live_moves_device_fixture` | `r5v06` | 2 passed, 0 failed. |
| Full workspace formatting | Direct `rustfmt --edition 2024 --check` | 458 target roots passed. |
| Generated Bazel files | `tools/bazel/generate.py --check` | Passed. |
| C surface and layout | `check-nux-capi-surface.py`, `check-nux-capi-layout.py` | Passed. |
| Device harness preflight | `check_live_fixture.py` | Rows 1, 2 and 40 pass. |
| Whitespace | `git diff --check` | Passed. |

Every final runner request exited 0. No flaky-host retry or new main comparison was needed. The runtime all-target check waited for a shared build-pool action, then completed normally. The first green C API run exposed a test setup error at landing: the unbound Page handle did not own the runtime's implicitly mounted rows. The test now exposes the actual mounted Screen B owner through the same native-owner seam used for the shared Unit. All three writes, revisions and notifications pass together.

The device builder and all nine saved RIV, inventory and lifecycle files have unchanged hashes. All six fresh RIV and inventory exports match their original hashes too. The device harness preflight passes for 1, 2 and 40 rows. Verification evidence, the failing baseline logs, formatting proofs and source hashes are saved in `/private/tmp/live-moves-review5`. Request logs remain in the supplied runner directory. All tested Rust source hashes remain unchanged. The 257 new regenerable `target/debug` outputs were removed after verification. The four preexisting debug outputs and platform directories were preserved. No commit was made.

## Review round 6: opt-in occurrence bookkeeping

Later removed: the holder history this round moves into the occurrence went with the change to one instance only where a step unit transfers (State and lifetime).

The starting revision is `66f9023eff`. These changes are uncommitted. Files without live-move records keep the native path. UNIV-5435 formatting in renderer and pixel-compare is outside this change.

### Ownership and gates

`File` records one capability bit while accepting LiveSlot, LiveStep or LiveStepUnit records. After import, only opted-in files mark their source artboards and the nested templates already made during importer resolution. Ordinary imports skip that traversal. Cloning carries this metadata. Only a root runtime occurrence from an opted-in file allocates `hosted_scene::SceneState`; nested instances resolve the state through their existing host ancestry.

The occurrence owns its membership revision, plan and history, flights, hosted-index cache, VM projection and loan registrations. The global ROUTES, REVISIONS, LOAN_LISTS and PROJECTIONS stores are deleted. There is no cleanup sweep waiting for a later index build. The C API's separate controller field is deleted. `LiveMoves` and `HostedIndex` are stateless dispatchers, so retaining an adapter after releasing its occurrence retains no identity storage.

Every gate is explicit:

- File import creates only the capability bit until accepted live-move records opt in.
- Root instantiation allocates scene state only for that file capability. Source definitions and nested templates do not own scene state.
- Attachment changes, nested bound swaps, list clear, structural list edits and row removal resolve the containing scene before touching its revision. Without state they return without allocating.
- Row sleep requires an opted-in occurrence. The optional row-state box holds the collapsed identities, bitmap and active indices. A list without that box returns before building the temporary membership set. Native frame loops use their existing realized indices. Host traversal uses an iterator without a temporary vector. The transform hook immediately delegates to native realized-row traversal when no row is sleeping.
- Slot transport and emptying require an opted-in occurrence before saving props, frozen layout or ownership history. Slot state is an optional box; ordinary nested-artboard transform and layout hooks read None and use native behavior.
- The row-unmount hook returns before membership-set construction or row discovery unless the owning scene has registered loans. Loan identities live in that scene, rather than a thread-global map.
- Plans, following and frame projection return immediately for ordinary roots. Dispatch requires the owning root's state; a hosted child cannot retarget its parent's cached plan. The active and retained hosted-index caches exist only in scene state. Ordinary host queries use transient native traversal.
- VM projection invalidation compares the list properties' existing native change sequences. The global weak observer list and its hooks in VM capture and rollback are removed. No new view-model port hook or subscription is needed. Projection state is owned by the occurrence.
- Scene destruction also clears its active transient frame projection. Frame guards carry scalar tokens, so a stale guard cannot clear a later scene's frame and retains no CoreHandle storage.
- C API media queries use the unchanged main collector and scalar video identities for ordinary files. The retained lookup, sources table, visibility projection and frame cache live in an optional box allocated only for record files. That box belongs to the shared C API occurrence. Ordinary media controls rescan just as main does, so legacy attachments need no membership stamp.

The existing player mutation boundary, effective hidden rule and follower pose rules remain in use. Visit and bookkeeping counters exist only with `test-support`.

### Regressions and verification

The pre-fix run `r6Red2` fails all three count-based regressions. The first ordinary pair leaves 2 revisions. The dropped live scene leaves 10 routes and 9 revisions. Dropping during flight leaves 9 routes, 8 revisions, 1 loan list and 1 projection observer entry. The first request, `r6Red`, failed before compilation because Bazel could not create its installation symlink in the external cache. It was resubmitted unchanged.

| Test | Contract |
| --- | --- |
| `record_free_create_and_free_has_no_bookkeeping_round6` | Runs 128 create/free cycles of two artboards, alternating File instantiation and the legacy definition-clone entry point, mounting two rows too. It also requests active and retained native traversal, a no-op live dispatcher/frame scope, and a rejected sleep call. All bookkeeping counts stay at zero before and after each pair, and after freeing the file. |
| `live_occurrence_builds_and_reclaims_bookkeeping_round6` | Runs 8 live occurrence lifetimes. Each builds a real index and revision, then returns all bookkeeping counts to zero after drop. |
| `dropping_an_in_flight_occurrence_reclaims_all_bookkeeping_round6` | Builds flights, a loan, a sleeping row and a VM projection. Dropping the occurrence releases all bookkeeping, including the active transient frame, while its VM and an old frame guard remain alive. |

| `child_dispatch_cannot_retarget_its_owning_scene_plan_round6` | A child-directed frame query creates no frame or cache and leaves the root plan usable for take-off and landing. |
| `live_moves_record_free_media_queries_keep_no_live_cache_round6` (C API) | Ordinary videos remain enumerable and accept visibility queries. The live media cache stays absent, and native bookkeeping counts stay at zero through free. |

The first rewritten runtime run `r6Green1` passed 37 cases and failed 18. Sixteen failures exposed a hook trying to reborrow the list handle while already mutating it; that hook now uses the borrowed receiver. The other two were test setup assumptions: a record-free Scene helper explicitly emptied overlay slots, and a layout-transport fixture had no opt-in record. The ordinary helper now leaves every mounted instance alone. The separate layout test fixture now authors a LiveSlot. Device fixtures did not change.

The corrected runtime run `r6Green2` passes all 55 cases. `r6Capi1` passes all 12 focused C API cases. The native visit counts remain 81 versus 3 advances and 40 versus 1 draw. In this loaded host run, a wake measured 0.265500 ms and the following settle 133.208334 ms. The same 25 components changed, with added dirt `0x00c4` and removed dirt `0x0001`. Timings are observations, not thresholds; the deterministic visit and dirt assertions pass.

The first complete verification set also passed: `r6Green2`, `r6Capi1`, and `r6v03` through `r6v06`. A final audit then removed the temporary vector from the semantic/host traversal helper, restored native realized-row traversal in the ordinary transform hook, and made dispatcher access root-only. The ordinary loop now alternates File and legacy clone APIs. A new regression verifies that a child-directed query cannot retarget its parent plan. Active transient frame entries are counted too. The complete requested verification set is repeated against these final frozen sources below. `r6final01` passes all 56 runtime cases. Its single wake measures 0.162208 ms and the next zero-time settle 1.529917 ms, with the same 25 components and dirt bits. Visit counts remain 81/3 advances and 40/1 draws. `r6final02` passes all 12 focused C API cases.

| Final check | Request | Result |
| --- | --- | --- |
| Runtime live moves | `r6final01` | 56 passed, 0 failed, exit 0. |
| Focused C API live moves | `r6final02` | 12 passed, 0 failed, exit 0. |
| Whole C API | `r6final03`, retry `r6retry03` | All 223 cases and 22 targets passed in Bazel. The runner then exited 143. Retry is queued. |
| C API all targets | `r6final04`, retry `r6retry04` | Bazel reports 26 targets passed, but the runner exited 143. Retry is queued. |
| Runtime all targets | `r6final05`, retry `r6retry05` | Interrupted during the build, runner exit 143. Retry is queued. |
| Device fixture suite | `r6final06` | Queued, not yet taken. The preceding `r6v06` passed both cases. |
| Branch-only formatting | `rustfmt --edition 2024 --config skip_children=true --check` | All 52 branch Rust files passed. Renderer and pixel-compare were untouched. |
| Bazel generated files | `tools/bazel/generate.py --check` | Passed. |
| C surface and layout | Surface and layout check scripts | Passed. |
| Device preflight | `check_live_fixture.py` | Rows 1, 2 and 40 pass. |
| Whitespace | `git diff --check` | Passed. |

The final sources are frozen. The last four clean runner completions are still pending after the signal-143 interruptions. They are not reported as completed verification. The request files remain ready for the runner. Source hashes, failing baseline logs, passing results, the exact-main ordinary-video collector comparison and formatting evidence are retained in `/private/tmp/live-moves-review6`. The device builder and all nine saved fixture files keep their original hashes. The earlier complete fixture export also matched all six original RIV and inventory hashes. No direct cargo or Bazel command was run. Nothing was committed. New debug outputs are left in place while the runner may still be using them.

## Review round 7: one checkpoint contract and scene-owned VM storage

Eager and lazy frame checkpoints now enter through `begin_checkpoint`. Both capture their initial `ChangeScope` with `reachable_change_owner_snapshot`, retain its native storage through `CheckpointStorage`, and resolve changes with the existing `resolve_captured_changes` rule: an owner must belong to the initial scope or be reachable from the final roots. Capturing rollback state does not admit an owner into that scope. The active graph projection still excludes sleeping rows.

Every `Snapshot`, including provisional properties captured during cloning, retains the same native storage. `CoreHandle::runtime_arena_owner` resolves the root already registered in a runtime arena before children are cloned. This is a small ownership query in ported code. It creates no index, allocation or additional bookkeeping. It works before a new property's component parent or view model owner has been assigned.

The common C API scene-root collector also includes inline VM components owned by active artboards. These are real scene models, including a flight slot's authored model after its fresh child is retired. They are cached in the occurrence's existing index on membership edits. An unused slot's inline model remains an eligible scene root, but the existing projection suppresses its graph walk until it is touched or used by an active context. The native property-access hook activates projected edges for both checkpoint timings. Ordinary files return before creating this cache. This fixes an omission exposed when the stricter transaction validation first rejected provisional flight-prop writes. Neither checkpoint infers writable scope from the write journal.

The lazy journal now only deduplicates first writes, captures snapshots and records overflow. It no longer reconstructs accepted owners from captured properties or performs a second rollback loop. At completion it unregisters first and transfers its snapshots to `Transaction`. The existing eager commit, reverse rollback and notification disposal code completes both modes. Storage remains alive until that completion, including when provisional rows have been replaced.

Moved units' explicit VM storage leases moved from `SlotState::vm_owner` to `SceneState::unit_vm_storage`. They are keyed by unit identity, released on return or replacement, and all dropped with the scene. The scene never leases its own root. A discarded unit is disposed before releasing its VM storage lease. This prevents crossed flight slots from making Screen A and Screen B retain each other. Existing removed-source-row behavior still keeps the moved unit's VM alive while needed.

### Regressions

| Finding | Regression and failing baseline |
| --- | --- |
| 1. Rebinding Page retires captured properties | `live_moves_rebind_default_page_then_step_does_not_poison_round7` uses the real two-row device fixture. It steps, creates and binds a fresh default Page, frees the previous public model handle, then steps twice. It repeats the replacement twice. Before the fix, `r7redrebind` returned `RuntimeError` after `transaction retains native property owner`. |
| 1. Rollback after replacement | `checkpoint_rollback_retains_and_restores_replaced_rows_round7` runs eager and lazy modes, changes the explicit unit model, replaces the Page model and its rows, and frees the old row handles. It checks that checkpoint storage retains the row, rollback restores the scalar and the two-item Screen list, and releasing the checkpoint and final test observation frees the row. Before the fix, `r7rednative` lost the row and panicked restoring the captured property, including in eager mode. The shared storage fix covers both. |
| 2. Scope widened by rollback capture | `frame_still_refuses_writes_outside_its_scope_and_overflowed_captures` now runs the same four scenarios against both modes: unrelated owner refused, newly reachable owner accepted, transient join-and-detach refused, and overflow refused with rollback. `r7redscope` failed the unrelated-owner assertion under `begin_live`. |
| 3. Crossed flights retain rows | `crossed_two_version_flights_release_rows_and_units_round7` sends A's explicit-VM unit to B's flight and B's unit to A's flight. It frees the scene mid-flight and asserts both weak row handles, both weak unit handles and all bookkeeping counts are released. Before the fix, `r7rednative` reported `crossed flight retained a row`. |
| 3. Root-owned storage | `scene_owned_vm_storage_does_not_retain_the_scene_root_round7` imports an extra root-level Unit slot, moves its unit into a row's flight slot, verifies that its VM identity is unchanged, and frees the scene. `r7redrootretry` fails with `scene retained its own root through a VM lease` before the guard. The separate native fixture builder emits this case; device fixtures are untouched. |

The first corrected runtime request `r7runtime1` passed 58 tests. `r7capi1` exposed the scene-root omission above, with 10 scope-validation failures. The corrected shared collector passes all 13 focused C API tests in `r7capi2`. The device-shaped cost probe `r7cost1` then caught 17 versus 15 graph visits from a dormant flight-template model. The projection now suppresses that unused edge without removing the model from valid scene membership. `r7cost3` passes the complete device-shaped probe: one row, 39 of 40 rows asleep, and late semantics all have exactly 15 graph visits, 1 checkpoint, 3 advances, 3 draws and zero index rebuilds per frame. In flight, graph visits remain 15 and checkpoints remain 1. The Linux host measured 1.062107 ms per one-row step, 1.166852 ms with 39 sleeping rows and 1.056260 ms in flight over 20 frames. Timings are observations, not thresholds. `r7cost2` was an infrastructure failure before compilation because the pool could not execute rustup or produce its result archive. The additional root-owned-storage baseline was delayed by pool capacity: `r7redroot` timed out after 30 minutes without compiling, and `r7redrootretry` was admitted after roughly 18 minutes, then reproduced the leak. The final source adds the root lease guard and preserves the storage lease through unit disposal. Verification ran sequentially through the supplied runner. The full C API suite ran once, last. Device fixture bytes and the device builder remain unchanged. The runner uses its configured `-Cdebuginfo=0`; no build configuration was edited. Round 6's two all-target checks and device fixture suite were confirmed passing by the user before this round.

### Final verification

| Check | Request | Result |
| --- | --- | --- |
| `test -p nuxie-runtime --test live_moves` | `r7verifyruntime` | 59 passed, 0 failed, exit 0. Includes both checkpoint timings, crossed flights and scene-root VM storage. |
| `test -p nux-capi --lib live_moves` | `r7verifycapi` | 13 passed, 0 failed, exit 0. Includes rebind, shared-player state, overflow poisoning, exact publication and global-only subscriptions. |
| `check -p nux-capi --all-targets` | `r7checkcapi` | All 26 targets built successfully, exit 0. |
| `check -p nuxie-runtime --all-targets` | `r7checkruntime` | All 235 targets built successfully. The runner then exited 2 because artifact collection exceeded its 2 GiB limit. This is not reported as a clean runner exit. |
| `test -p nuxie-runtime --lib graph_transaction_tests` | `r7transactions` | 5 passed, 0 failed, exit 0. The scope test runs all four scenarios with eager and lazy checkpoints. |
| `test -p nux-capi` | `r7wholecapi` | All 22 targets passed: 224 tests, 0 failures, 0 ignored, exit 0. The whole suite ran exactly once. |
| Branch formatting | `rustfmt --edition 2024 --config skip_children=true --check` | All 41 branch Rust files passed. Renderer and pixel-compare files were untouched. |
| Generated files and whitespace | `tools/bazel/generate.py --check`, `git diff --check` | Passed. |
| Device fixtures | Saved SHA-256 hashes and `check_live_fixture.py` | Device builder and all nine fixture files unchanged. Preflight passes rows 1, 2 and 40. |

The runtime all-target log contains `INFO: Found 235 targets` and `INFO: Build completed successfully, 1933 total actions`, followed by `ValueError: native artifacts exceed 2 GiB`. Compilation completed without a source error. The limit belongs to the runner's result collection. There are no failing test cases in the final test runs, so no main comparison was needed for a test failure. The collection limit remains an infrastructure limitation.

The final whole C API run repeats the device-shaped cost probe on the final sources. One row, 39 of 40 rows asleep, and late semantics have identical complete visit counts: 3 advances, 3 layout visits, 3 draws, 3 hits, 2 video enumerations, 0 video lookups, 2 semantic validations, 4 owner captures, 1 checkpoint, 15 graph visits, 6 event drains and 0 index rebuilds per frame. Flights keep 15 graph visits and 1 checkpoint, with 5 layout visits. Over 20 frames, the Mac host measured step times of 0.269944 ms for one row, 0.308085 ms with 39 sleeping rows and 0.261408 ms in flight. The final runtime wake measured 0.122958 ms and its settle 1.287875 ms, with 25 changed components and dirt `+0x00c4`, `-0x0001`. Timings are observations, not thresholds.

Source hashes, all request logs, failing baselines, passing test summaries, formatting and preflight evidence are retained in `/private/tmp/live-moves-review7`. Runner-created `.nuxie` output was moved there as `runner-output`. The preexisting `target/debug` files were preserved; the one new generated target file was moved to the same evidence directory. Source changes remain uncommitted. No direct cargo or Bazel command was run.

## Earlier implementation and fixture verification

Rust builds and tests used only the supplied request-file runner. No cargo or Bazel command was run directly. Nothing was committed. This fixture correction changes only `live_move/device_fixture.rs`, its integration test, and this report. Runtime behavior, ported files, records, generated schema and the C API are unchanged by this correction.

| Check | Runner or command | Result |
| --- | --- | --- |
| Fixture export and lifecycle playback | `life03`, `life06runtime` | 2 tests passed. Both two-row and forty-row pages play forward and back twice with the lifecycle guards, progress samples and completion events described above. All three pages export successfully. |
| Focused runtime suite | `life06runtime`, target `live_moves` | All 37 cases passed, including Lua continuity, distinct-artboard two-version draw order and fade. |
| Whole `test -p nux-capi` | `life04capi` | All 22 targets passed: 215 cases, 0 failures. Includes both device-shaped probes and the 4 guarded live-move unit cases. |
| `check -p nux-capi --all-targets` | `life05check` | Passed, 26 targets. |
| Whole `test -p nuxie-runtime` | `life06runtime` | All 233 targets finished: 2,461 cases passed, 197 failed, 11 ignored. All failures match current main as shown below. |
| Device harness preflight | `check_live_fixture.py --emit-contract` | Passed for rows 1, 2 and 40. Video inventories, authored one-second flight tracks and lifecycle completion declarations validate. A separate structural check finds zero progress, path or fade VM bindings. |
| Bazel generated files | `python3 tools/bazel/generate.py --check` | Passed. |
| C surface and layout | `tools/check-nux-capi-surface.py`, `tools/check-nux-capi-layout.py` | Passed. |
| Formatting and whitespace | `rustfmt --check`, `git diff --check` | Passed. |

The earlier unchanged schema reproducibility check `correct06schema` passed with 373 definitions and 815 properties. Namespace checks `correct11namespace` passed 3 cases. The shipping check `correct10shipping` and both static and dynamic export inspections matched all 152 portable exports. No schema or ABI source changed in this fixture correction.

The C API suite, all-target check and focused fixture runs used the normal repository setting. For the completed whole runtime run and the fresh main comparisons, `.bazelrc` temporarily used `-Cdebuginfo=0` instead of `-Cdebuginfo=1`, following the disk exhaustion documented by the earlier `correct09runtime` and `correct13runtime` attempts. Optimization and debug assertions were unchanged. The original build configuration was restored and verified byte for byte.

### Fresh baseline comparison

The baseline is current `origin/main` at `be395daa6c67175bd85e2e2f84f934102aa090c5`. This includes the CSS fix added since the previous baseline. All 62 relevant source and configuration paths were saved before loading main. The loaded tree matched that revision, with only the shared debug-symbol setting different. Every saved path was restored and verified byte for byte after the ten baseline runs, then the original build setting was restored.

Every failed case requires the missing pinned C++ oracle at `tools/cpp-probe/build/macosx/bin/debug/rive_cpp_probe`. The comparison matches each suite's passing and failing counts, every failed test name, and every panic message.

| Suite | Failed cases in both runs | Fresh main runner |
| --- | ---: | --- |
| `cpp_probe_audio_native` | 2 | `lifebase01` |
| `cpp_probe_data_bind_enum_native` | 32 | `lifebase02` |
| `cpp_probe_data_bind_native` | 51 | `lifebase03` |
| `cpp_probe_data_bind_string_color_native` | 38 | `lifebase04` |
| `cpp_probe_draw_native` | 17 | `lifebase05` |
| `cpp_probe_host_contracts` | 1 | `lifebase06` |
| `cpp_probe_import_animation` | 7 | `lifebase07` |
| `cpp_probe_native` | 14 | `lifebase08` |
| `cpp_probe_transitions_native` | 34 | `lifebase09` |
| `profiler_cpp_probe` | 1 | `lifebase10` |

All 197 failures match fresh main. Current and main logs, names, messages, totals, source restoration evidence, build-setting hashes, preflight results and six fixture hashes are retained in `/private/tmp/live-moves-runtime-v2-correction-verification`. Request logs remain in the supplied `runtime-runner-v2` directory.

The assets and lifecycle contracts are ready for the device harness. Physical device qualification remains unrun here. This verification preceded the section 8 change below.

## Review round 8: reconcile the mounted occurrence

After the change to one instance only where a step unit transfers, the loan membership this round refreshes covers only flight slots holding an instance in the air (State and lifetime).

The mounted native scene is authoritative. `SceneState::reconcile` runs at `Plan::prepare`, before its cached-plan check. Direct move validation and empty-slot operations share the same reconciliation. Row sleep and wake enter the occurrence's preparation, and `step_end` prepares before validating its saved flights. A matching occurrence revision returns immediately. A changed revision reuses the hosted index, including sleeping rows, to refresh slot state, row masks, loan membership and reachable unit storage leases. It does not walk retained rows on unchanged frames.

The index now retains the host identities it already discovers during a structural rebuild. Reconciliation compares each remembered slot's mounted child identity with its actual native child. Ordinary bound replacement invalidates the old empty-slot definition, prop templates, listeners, placeholder and flight override together. Occupied-slot compatibility reads the current child's definition directly. Live transport records its own child changes, so take-off and landing preserve authored empty-slot templates. No replacement-specific cache invalidation hook was added.

A unit VM storage lease survives only while that unit remains mounted in the occurrence. Reconciliation releases leases whose units disappeared during native removal or Page rebinding. Removed storage is released outside the map borrow, so native cleanup can query the scene safely. A mounted unit still keeps its original VM storage when its source row alone is removed.

Occurrence construction derives live-move capability from concrete record metadata in the actual source definition arena. The arena is the file's existing definition storage, including tools replacements. This query creates no inventory or live-move allocation and runs only when constructing a root occurrence. It reads existing slot type metadata without borrowing `File`, so it also works during native import and tools callbacks. The copied `Artboard::live_move_enabled`, imported `File::has_live_move_records`, and `enable_definitions` traversal are deleted. Ordinary runtime hooks resolve existing scene ancestry and return without bookkeeping when there is no occurrence state.

### Regressions and verification

| Finding | Regression | Baseline evidence |
| --- | --- | --- |
| 1. Retired storage after Page rebinding | `fresh_page_rebind_releases_retired_flight_rows_round8` repeats take-off and fresh default Page binding four times. It checks both retired rows and both unit instances are released after each preparation, and that the unit-storage map is empty. | `r8red`: `retired row retained by a scene lease`. |
| 2. Current slot definition | `bound_slot_replacement_rejects_current_incompatible_definition_round8` remembers both slots, replaces them through the native bound-replacement API with matching wrappers but different artboards, then checks refusal and unchanged ownership. | `r8red`: incompatible replacement passed validation. |
| 2. Current prop templates | `bound_slot_replacement_adopts_fresh_prop_templates_round8` replaces compatible children and supplies a new destination prop binding to `count`. The transported unit must receive 200 from Screen B. | `r8redprops`: `expected 200, got 0`. The initial test setup tried to edit an already retired binding; this corrected case supplies the fresh binding explicitly and reproduces the stale template. |
| 3. Tools replacement capability | `tools_replaced_live_page_uses_its_definition_records_round8` replaces Page with its own authored byte run, creates a new occurrence and runs take-off and landing. | `r8red`: `file has no live-move records`. |

All three findings have confirmed failing baselines on `956d56861c`. The first run completed four cases, including the prop-test setup error described above. The corrected prop baseline completed one case. Baseline logs and frozen source snapshots are saved in `/private/tmp/live-moves-review8`.

Patched Rust verification is pending. The runner completed `r8redprops`, then stopped claiming requests. `request-r8runtime` contains `test -p nuxie-runtime --test live_moves` and remains the only pending request. No patched Rust result is claimed. The remaining C API and runtime checks will run sequentially when the watcher resumes, with the whole C API suite last.

Local checks pass: 28 Android contract cases and both Android plan commands, 41 distribution contract cases, the shipped surface and layout checks, generated-file checking, and rustfmt checking for all 40 branch Rust paths. The device builder and all nine saved fixture artifacts match their saved SHA-256 hashes. Fixture preflight passes rows 1, 2 and 40. The required fixture-export runner test remains pending with the Rust verification.


## Review round 9: restrict the compiler shape and remove templates

Live moves support an unhosted Page root whose `screens` ArtboardComponentList directly holds Screen artboards, with marked NestedArtboard slots inside those Screens, including their flight layers. Paint-hosted artboards, other nested content and other lists keep ordinary runtime behavior. They contribute to the enclosing Page's hosted index, but never own another live-move scene or row index. Import diagnoses and ignores records outside that definition shape; runtime entry points also check the actual mounted path. A valid Screen definition used as ordinary nested or paint content is still ordinary content.

The generic artboard-instantiation scene allocation is removed. An explicit live operation creates the eligible Page's occurrence state lazily; native structure hooks only resolve existing enclosing scene ancestry. Thus a paint list edit or nested child replacement invalidates the Page's index instead of a private paint index. Source-definition capability remains derived from native record metadata. No copied import flag or replacement-specific invalidation hook is added. Generalized ancestor-list discovery and row sleep or transport on arbitrary nested lists are removed. The earlier root-owned Unit slot regression becomes a refusal and import-diagnostic test; the old shape is unsupported.

`SlotState` no longer stores cloned prop templates. On departure, original authored parent bindings leave their active parent container and enter their native inline view model's existing value-binding collection. They retain their native targets and owned converters. At arrival, transport derives the slot's current bindings from that inline model and the mounted parent container, giving fresh native bindings priority. Only the transported unit receives retargeted instance bindings, whose existing native deletion path retires the prior bind and converter on each adoption. Each retargeted binding sleeps with the value its template targets, the slot's own value, not with the unit's lent model, and a polled one is skipped while that value sleeps, so it sleeps and wakes with the Screen that shows the unit. The per-slot cloned-template allocation and its invalidation lifecycle are deleted.

Mutable list collapse records completion while borrowed and reconciles after `CoreHandle::with_mut` releases the payload. It uses the same effective hidden-state rule as handle-based collapse. No borrowed list is followed through its own row's host ancestry.

Status-only live operations still use the shared player mutation boundary. Successful operations retain raw script host commands on their player. The next successful external step prepends them to that step's commands and publishes the combined result once. Pending commands participate in the existing aggregate result-size check, retain production order, and clear only after successful result and mutation publication. No C API is added.

### Regressions and verification

| Finding | Regression | Evidence |
| --- | --- | --- |
| A. Paint content owns a private scene | `live_moves_paint_content_edits_invalidate_the_enclosing_index_round9` appends a Screen occurrence inside a paint-hosted unit, checks two new videos, replaces its nested child, checks its retired weak handle and the new video id, then removes the row. The paint instance never acquires scene state. | `r9redadproof` reproduces two scene bookkeeping entries instead of one. `r9paintreal` passes all 15 focused C API cases. The corrected test replaces with a distinct unit definition: replacing with the paint ancestor itself is refused by the native ancestor guard. It refreshes video inventory and the next frame before checking release of the replaced child. |
| A. Unsupported nested and root shapes | `misplaced_page_slot_is_ignored_and_cannot_transport_round9` checks the import filter and refusal without ownership changes. `ordinary_nested_row_cannot_wake_a_sleeping_screen_round9` rejects row sleep on an inner list while preserving the enclosing Screen's hidden semantics, deferred binds and semantic id. | `r9redbfullfix` fails these new shape restrictions under the old generalized implementation. |
| A. Endpoint-only Screen classification | `only_step_endpoints_keep_slot_records_regardless_of_default_rows_round9` imports empty and populated default lists. A, B and R2 are normal step endpoints; R3 is a zero-unit cut endpoint; R4 carries slots but is never named. Only R4 loses its records, in both files. | `r9redbfullfix` retains R4 slots with empty defaults, failing the expected refusal. Patched focused runtime verification passes this case. |
| B. Prop-template leaks | `retained_row_binding_count_stays_flat_after_replacement_and_transport_round9` supplies fresh native bindings and converters on each of nine compatible replacement and round-trip cycles. Native property removal retires each previous authored binding. Both retained row arenas must keep exactly their warm-up binding and converter counts; the adopted prop must still equal the authored Screen A value, 10. | `r9redbfullfix` reproduces growth in each row from `(4 bindings, 2 converters)` to `(6 bindings, 4 converters)` on the next replacement cycle. Patched runs stay flat at `(2 bindings, 1 converter)` per row for all nine cycles. |
| C. Mutable list collapse borrows itself | `mutable_list_collapse_reconciles_after_its_borrow_round9` sleeps one row, collapses and uncollapses its list through a mutable handle, then checks the awake and sleeping slots. | `r9redbfullfix` reproduces `RefCell already mutably borrowed` and the regression's explicit panic assertion. Patched focused runtime runs pass. |
| D. Script commands discarded by a status result | `live_moves_script_commands_are_delivered_by_the_next_step_once_round9` imports a real compiled Lua drawable with a number input. Take-off emits 200 and landing emits 321. The next external step must return those commands and payloads in order; the following step must return none. | `r9redadproof` reproduces zero returned commands instead of two, with the Lua source gate corrected to Screen A's authored value of 10. `r9capigreen` passes with ordered payloads 200 and 321 and an empty second result. |

Verification resumed after the machine-wide disk cleanup. The interrupted `r9capilive` request was resubmitted with a new id. Early macOS pool attempts failed in dependency procedural macros before compiling the tests; subsequent Linux requests ran successfully. All requests are sequential and use the runner with debug information disabled.

The provisional binding loop held a container read borrow during removal. It now copies native handles before mutation. The corrected binding regression supplies fresh bindings before each transport and confirms the authored value is 10. The command fixture's source gate also uses 10. Two layout regressions formerly placed slots directly on the root; their fixtures now mount the same layout through Page/screens/Screen without changing the coordinate assertions.

Final verification is in progress. Completed runner checks:

| Request | Command | Result |
| --- | --- | --- |
| `r9runtimefinal` | `test -p nuxie-runtime --test live_moves` | 66 passed, 0 failed. |
| `r9paintreal` | `test -p nux-capi --lib live_moves` | 15 passed, 0 failed. |
| `r9transactions` | `test -p nuxie-runtime --lib transactions` | 5 passed, 0 failed. |

The collapsed-row test retains advance visits 81 versus 3 and draw visits 40 versus 1. For 100 advances it measured 170.31 ms expanded, 8.30 ms collapsed, and 8.30 ms for the one-row baseline. One wake measured 0.28 ms, followed by 1.78 ms settlement; 25 components changed dirt. These are test-host observations, not device qualification.

The Android contracts and distribution contract gate pass. All 116 branch Rust paths pass rustfmt with their crate editions, generated files are current, and `git diff --check` is clean. Renderer files were untouched. The device builder and all nine saved artifacts still match their starting SHA-256 hashes, and preflight passes rows 1, 2 and 40. The fixture export request remains pending. The all-target request `r9capicheckfinal` initially hit the known macOS `zerofrom_derive` pool fault. After the coordinator fixed the pool, that same held request resumed automatically. It compiled all 26 targets, then the runner refused artifacts over its 2 GiB limit and returned exit code 2. No duplicate request was submitted. The full C API suite has not yet run.

The compiler identifies Screen definitions exclusively through the Page root's `LiveStep.fromArtboard` and `LiveStep.toArtboard` endpoints. The Page's default `screens` list is empty by contract; the SDK populates it at runtime. Every artboard carrying a LiveSlot is an endpoint of at least one Page step. Fade steps and cuts with overrides also have zero-unit LiveStep records. Import diagnoses and ignores LiveSlots on unnamed artboards. No view model defaults or list item types participate in Screen classification. Runtime entry points independently enforce the mounted Page/screens/Screen path.

Baseline logs, available frozen source snapshots and local checks are retained in `/private/tmp/live-moves-review9`. The user confirmed all round 8 checks passed on `51ee009249`; the preceding round 8 pending-runner note records that earlier session's state.

### Android Back followed by outgoing-row removal

`live_moves_remove_outgoing_row_after_back_then_step_round9` drives the unmodified two-row device fixture through the C API. It writes lifecycle phases and names, runs `t1` to its authored arrival event, lands and sleeps A, performs the no-op Back list move and zero-time step, wakes A, and runs `back` to its authored arrival event. With row order still `[A, B]`, it releases the acquired row VM handles, removes `screens[1]` through `nux_view_model_mutate`, and requires two ordinary 1/60-second steps to succeed. There is no SDK removal hook in this test.

The fixture authors `nx_enter_done:t1` and `nx_enter_done:back`, with no outgoing completion event; the regression waits for each authored arrival before landing. Request `r9backremovebaseline` runs this case against the current round 9 runtime, before any runtime fix for this report. It remained queued and untaken after 90 minutes, behind the existing UNIV-5510 pool hold. Disk space was sufficient (195 GiB at the last check). No held verification request was resubmitted. No pass, failure, cause or earlier-fix attribution is claimed until that request completes. The device fixture bytes and builder are unchanged.

### Round 9d resumed verification

The coordinator confirmed the pool repair and resumed `r9capicheckfinal`. `r9backremovebaseline` remains queued behind it. The requested final sequence is runtime live moves, focused C API live moves, transaction unit tests, C API all-target checking, device fixture export, and the full C API suite. A new pool failure will be reported without a retry or workaround. Results below will be added only after the corresponding `done-` files exist.

### Round 9d runner artifact-limit failure

`r9capicheckfinal` completed all 1,017 build actions and reported all 26 targets built successfully. The runner then reported `Native request refused: ValueError: native artifacts exceed 2 GiB; owned evidence retained`, with pool result 1 and request exit code 2. This is not a passing end-to-end check. In accordance with the instruction to stop on pool failures, no retry, target splitting or artifact-limit workaround was attempted.

| Request | Command | Round 9d result at stop |
| --- | --- | --- |
| `r9capicheckfinal` | `check -p nux-capi --all-targets` | Compilation succeeded for 26 targets; runner failed its 2 GiB artifact limit, exit 2. |
| `r9backremovebaseline` | `test -p nux-capi --lib live_moves_remove_outgoing_row_after_back_then_step_round9` | Runner started it automatically after the check; no verdict yet. |
| `v9suite1` | `test -p nuxie-runtime --test live_moves` | Queued by the user, not resubmitted. |
| `v9suite2` | `test -p nux-capi --lib live_moves` | Queued by the user, not resubmitted. |
| `v9suite3` | `test -p nuxie-runtime --lib transactions` | Queued by the user, not resubmitted. |
| `v9suite4` | `test -p nuxie-runtime --test live_moves_device_fixture` | Queued by the user, not resubmitted. |
| `v9suite5` | `test -p nux-capi` | Queued by the user, not resubmitted. |

The build request took 4,114 seconds. Its retained evidence is `.nuxie/homelab/0e9c305a-ede5-4290-8883-a4ee7847153f/evidence`, and its complete log remains `result-r9capicheckfinal.log` in the supplied runner directory. The Back/removal regression has no result yet, so no cause or earlier-fix attribution is claimed. No runtime source changed during this resumed verification. All queued requests remain untouched.


## Review on the rebased change

Review of `1eca21db4e` found that record-free frames repeatedly scanned the shared file arena because only positive capability decisions were retained. Each root occurrence now remembers an unchecked, negative, or positive live-move Page decision. Negative decisions allocate no scene. Explicit-operation opt-in and Screen classification are unchanged; definition replacement creates a new occurrence with an unchecked decision.

`record_free_frames_scan_capability_once_per_occurrence` imports a record-free file with ten artboards and plays only the small mascot for 128 frames, leaving the other nine unused. It exercises frame scope, post-advance handling and the capability query used by media, with fresh adapters each frame. The existing test-support walk counters count actual arena capability scans. Before the fix, `reviewred` failed with 384 scans instead of 1; after the fix, the same regression passes with exactly 1 and no scene bookkeeping. The tools-replacement regression also passes.

All verification used the rebase file-request runner, one request at a time:

| Request | Command | Result |
| --- | --- | --- |
| `reviewruntime` | `test -p nuxie-runtime --test live_moves` | 67 passed, exit 0. |
| `reviewcapi` | `test -p nux-capi --lib live_moves` | 16 passed, exit 0. |
| `reviewprobe` | `test -p nux-capi --test live_moves_collapsed_device_probe` | 1 passed; zero steady-state capability scans, exit 0. |
| `reviewcheck` | `check -p nux-capi --all-targets` | 26 targets built, exit 0. |
| `reviewfull` | `test -p nux-capi` | 271 tests across 22 targets passed, including one cached target, exit 0. |

Only the three touched Rust files were formatted with `rustfmt --edition 2024 --config skip_children=true`. No schema definitions or generated files changed. Changes remain uncommitted.


### Detached Screen writes and retired parents

The iOS Page host exposed an existing parent-walk assumption in `mark_observable_mutation`: a retained Screen view model can name a parent whose native arena has retired. Mutation propagation now skips handles that no longer resolve to a `ViewModelInstance`, before recording a generation for them. Live instances keep the same generation propagation and identity-based seen set. The neighbouring value-policy retention walk skips the same retired parent edges. `reachable_change_owner_snapshot` was inspected: it walks children with fallible access, not parents, so its handling of invalid child graphs remains unchanged.

Three regressions use the A/B device fixture, retain SDK row handles, and explicitly model the reported weak backlink by retiring a native parent arena. They cover removal followed by a write and step; a write followed by removal in one mutation batch and step; and a completed removal step followed by late effects captured, resolved and published through the runtime frame APIs. All verify detached and live values survive, and actual live parents still receive the changed child's generation. The separate detached-write case also verifies the former Page receives no generation update. Plain removal ordering alone passed before the fix (`detachedred`); the explicit retired-parent cases all reproduced the original `native instance` panic (`detachedredparents`). The strengthened late-effect version also failed all three cases before the fix (`detachedeffectsred`).

After the fix, `detachedcapi` exposed an incorrect new test assumption that Page must remain a direct parent after removal. The assertion now checks the actual live parent handles; no runtime behavior was changed to satisfy it. Final verification used the rebase runner sequentially:

| Request | Command | Result |
| --- | --- | --- |
| `detachedruntime` | `test -p nuxie-runtime --test live_moves` | 67 passed, exit 0. |
| `detachedcapifinal` | `test -p nux-capi --lib live_moves` | 19 passed, including all three regressions, exit 0. |
| `detachedfull` | `test -p nux-capi` | 274 tests across 22 targets passed, exit 0. |
| `detachedcheck` | `check -p nux-capi --all-targets` | 26 targets built, exit 0. |

Only the three touched Rust files were formatted with `rustfmt --edition 2024`. Formatting and whitespace checks pass. No schema or generated files changed, and nothing was committed.


### Android stage-10 snapshot read on 5ef20c0727

Verdict: (c), a stale presented snapshot read. In `android-20261024T125558Z-49097/checks.log`, native typing succeeds before `readNativeText` returns status 9. The activity's stage-10 block types and sets stage 11 without returning. If both elapsed-time thresholds have passed, the following stage-11 block reads through the old `semantic` capture in the same `actions()` call, before `presented()` refreshes it. The `native-write` line records successful select-all plus text focus inputs through zero-time player steps, not a fresh semantic capture.

The C API contract requires field reads to use the current acknowledged presentation (`semantic_snapshot.rs`, `nux_player_field_string_copy`, `nux_player_validate_semantic_snapshot`, and `nux_player_semantic_snapshot`). A changed typing step advances the runtime revision. Old snapshots remain invalid even after presentation, and new captures are refused until that revision is acknowledged as presented. The complete semantic snapshot implementation is identical at round 6 (`bf44dcf75a`) and this head. Its revision authorization check originated in `658d2a3106` (owned presentation-bound semantic captures), before round 6. The earlier emulator pass does not make the same-frame read valid; the harness's elapsed-time fall-through depends on when stage 10 is reached.

The harness should save the capture serial at the edit, return after changing to stage 11, and defer its runtime text assertion until a successful renderer presentation has acknowledged the new revision and `presented()` has installed a newer snapshot that validates. Merely capturing again immediately after typing is insufficient. Presentation must not be acknowledged early just to authorize the read. Keep the native editor and field identity; replace the stale capture and refresh field metadata through the existing presentation path.

`live_moves_native_typing_requires_a_fresh_presented_snapshot` uses the two-screen device fixture, writes `hello` then `hello there` using the harness's key-down/key-up/text order, and confirms the held snapshot returns HANDLE_MISMATCH. A premature fresh capture also fails. After the presentation receipt and a fresh capture, the correct string is readable with the same field-owner identity. No runtime or SDK implementation changed.

| Request | Result |
| --- | --- |
| `snapshotorder` | Test compile error from comparing a bool to an integer; corrected in the test. |
| `snapshotorderfixed` | New focused test passed, exit 0. |
| `snapshotcapi` | `test -p nux-capi --lib live_moves`: 20 passed, exit 0. |
| `snapshotfull` | `test -p nux-capi`: 275 tests across 22 targets passed, exit 0. |

The test file was formatted with `rustfmt --edition 2024`. Whitespace checks pass. No commits were made. This diagnoses the Android failure; it does not claim a new emulator run or completion of that run's collapsed-budget stage.

### Read-only import validation after review of 5f4bb83701

Replacement validation previously retired misplaced records from every definition in its candidate view of the file. A replacement Page naming different endpoints could therefore strip the installed Screens before a duplicate mapping made `validate_step_units` reject it. Disposing the rejected Page did not restore those shared definitions.

Import shape validation now only diagnoses misplaced records. It never releases their object slots or retires them. The mounted Page occurrence remembers its step endpoint names, and plan discovery and explicit slot operations ignore records outside that classification and the existing Page/screens/Screen path. A root without a `screens` list cannot opt in merely because it retains misplaced steps. Definition replacement gives new occurrences their own classification; retained old occurrences keep their original Page classification. No post-commit cleanup or schema changes are needed.

The regressions cover rejection after naming different Screens, successful replacement that stops naming A, original-file misplaced slots, unnamed rows with both empty and populated defaults, and misplaced steps without `screens`. They check record preservation, transport refusal, unchanged ignored flight contents, and a successful live step from a fresh occurrence after rejection. The diagnostics remain visible in runner output. Existing round 9 tests now assert preservation plus use-time refusal instead of record deletion.

`importreadonlyred` reproduced deletion in the original-file and successful-replacement cases. Its initial rejection fixture was dropped by individual record validation, so it was corrected to duplicate an otherwise valid mapping. `importreadonlyred2` then failed all four selected tests, including `Malformed` followed by missing original A records. Verification results follow below.

The first focused C API run (`importreadonlycapi`) passed 19 cases and failed one obsolete round 9 assertion that paint-content steps had been deleted. That assertion now requires the records to remain, while explicitly refusing scene opt-in and step execution on the paint occurrence. Production code did not change in response to that failure.

| Request | Command | Result |
| --- | --- | --- |
| `importreadonlygreen` | `test -p nuxie-runtime --test live_moves import_validation` | 5 passed, exit 0. |
| `importreadonlyfinal` | Same focused command, with retained-old-Page coverage | 5 passed, exit 0. |
| `importreadonlyruntime` | `test -p nuxie-runtime --test live_moves` | 70 passed, exit 0. |
| `importreadonlycapifinal` | `test -p nux-capi --lib live_moves` | 20 passed, exit 0. |
| `importreadonlyfull` | `test -p nux-capi` | 275 tests across 22 targets passed, exit 0. |
| `importreadonlycheck` | `check -p nux-capi --all-targets` | 26 targets built, exit 0. |

Only the five touched Rust files were formatted with `rustfmt --edition 2024`. Formatting and whitespace checks pass. No generated files changed, no pool failure occurred, and nothing was committed.

### Preserve authored prop binding order during live moves (UNIV-5289)

Departure transferred slot prop bindings through import initialization, which changed two-way, target-first bindings to source-first. Ownership transfer now uses `retain_existing_value_data_bind` to preserve the authored flags; import initialization still normalizes them. The `nuxie-runtime` regression `a_target_first_two_way_prop_keeps_its_order_through_a_move_and_home` in `tests/live_moves.rs` checks the core's derived binding flags after landing and returning home, plus a target write reaching the destination Screen's source after landing. The test has been added but not run in this sandbox.

## Section 8: the next Screen's values during a flight

Ported onto the merged core at `41d71302d3`. Arrival still uses `transport::adopt_props`: `slot_props` derives the current authored bindings from the native inline model and mounted parent, preserving fresh-binding priority and native ownership. No slot templates or separate attachment mechanism are restored. Take-off attaches the landing props directly, avoiding intermediate adoption of the flight placeholder's values. Outgoing bound-text detection uses that same native prop derivation plus the unit's mounted occurrence bindings.

Number and color starts belong to `FlightValues` on the flight. Bindings hold weak projections; ordinary updates hold their targets until the follower samples the live converted source with the exact clamped progress used for its pose. Numbers interpolate linearly; colors blend as CSS does, premultiplied (CSS Color 4, section 13.4), so a clear end adds no color, and equal alphas keep `shapes::paint::color::color_lerp`, including its channel rounding. Nonnumeric props switch immediately. Each version uses its own landing slot. Private values remain untouched. Landing, cuts and same-advance flights adopt the latest source without requiring a frame at progress 1.

Blended values never write back. Attachment requests source-only adoption before normal two-way behavior resumes, retaining authored direction flags. Dropping a projection queues ordinary source settlement if its binding survives cancellation or reconciliation; it performs no value write itself. Flight snapshots do not retain projections. Following visits only active flights, with no new retained-row scan. Existing player mutation capture, checkpoint and exact-owner publication cover all writes; the C API frame loop is unchanged.

Occurrence props target unit VM properties. Edited TextInputs are traced through their internal text bindings to local string properties without outgoing occurrence bindings. An incoming prop targeting that property receives the typed text before adoption: its to-source direction and reverse converter are used when available, otherwise a string VM source receives a direct native setter write. One-way non-string sources are left alone. Authored text does not count as a user edit, and internally bound text inputs retain their bindings and identity.

All 14 runtime regressions are in `nuxie-runtime`, `tests/live_moves.rs`, using the core’s current Page / `screens` / Screen fixture builder:

- `incoming_number_and_color_blend_then_bindings_drive_after_landing`
- `a_unit_flying_into_a_row_added_for_the_step_blends_its_number_and_color`
- `incoming_values_follow_live_destination_changes_during_flight`
- `incoming_string_switches_at_takeoff_and_private_values_stay`
- `unbound_typed_text_writes_the_incoming_prop_source_in_both_directions`
- `authored_unbound_text_does_not_override_the_incoming_prop`
- `takeoff_and_landing_without_an_advance_adopt_destination_values_at_once`
- `in_place_a_value_that_changes_in_flight_shows_at_once_in_each_copy`
- `values_follow_the_same_native_keyed_progress_as_the_pose`
- `converted_two_way_numbers_blend_without_writing_back_presentation_values`
- `outgoing_bound_typed_text_does_not_write_the_incoming_source`
- `target_first_two_way_midpoint_landing_adopts_source_before_writeback`
- `target_first_two_way_return_after_midflight_row_removal_adopts_home_source`
- `target_first_two_way_expired_projection_adopts_live_source_before_writeback`

The C API regression in `nux-capi`, `src/live_move_tests.rs`, is `live_moves_blended_midpoint_step_publishes_to_the_shared_owner_observer`: begin, keyed half-second step and end yield 10/105/200 and invalidate the shared-model observer's presentation revision, with change notification. Existing immediate-publication and command-ordering tests set progress to 1 to preserve their original assertions. The new midpoint case covers blended publication. Existing record-free and collapsed-row visit regressions are retained.

Compared with the earlier version, only transport's native prop lookup/ownership integration and the current fixture/test context changed. The small upstream binding and text hooks remain compatible with main; main's newer text hit-testing hooks are preserved. No dependencies, schema changes, public APIs or new test files were added. `live_move/values.rs` is a new runtime module. Rustfmt and whitespace checks are local only; compilation, test execution and Android size measurement await the caller's build pool. Earlier branch results are not claimed for this port.
