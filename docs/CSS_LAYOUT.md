# CSS layout contract

Status: accepted. Step 1 is built in the runtime (branch `claude/browser-css-layout`).
Plan: browser-like layout on Taffy 0.15, step 1 (runtime). Refs [UNIV-5012](https://universe.basis.dev/issue/UNIV-5012).

This is the contract between the runtime (this repository) and the nuxie-dev compiler. The compiler writes what this document describes, and the runtime lays out and paints exactly that. Everything here is our layer over Rive, not Rive-native, unless a line says Rive-native.

Words used below:

- **box**: a `LayoutComponent` (an `Artboard` is the root box).
- **participant**: a `LayoutParticipant`, which makes a non-layout object (a shape, an image, text) an item of its parent box.
- **content**: the non-layout children a box measures (text, images, shapes, groups, n-slices, joysticks, nested artboards).
- **paint**: what a box draws for itself (fills, strokes, shadows, clip). Paint never counts towards a size.
- **CSS mode**: a box (or participant) whose layout comes from a CSS record (section 2). **Translated mode**: one whose layout comes from Rive's Hug, Fixed and Fill.

## 1. Keys

### 1.1 Why a new record type

`nuxie-codegen` can add properties to an upstream definition only through a property-only `augments` file (`defs/nuxie/README.md`), and CSS layout does not extend Rive's `LayoutComponentStyle` or `LayoutSizingStyle` that way: a separate record's presence is what switches a box between CSS mode and translated mode (section 2). The CSS properties therefore live on one new record type, `LayoutCssStyle`.

It follows the precedent of Rive's `GridItemPlacement`:

- It is a component whose parent is the box, or the object that hosts a participant.
- It registers itself as one more style applier on that box or participant.

Its presence is also the switch between CSS mode and translated mode (section 2). Upstream may later start reading its unused flex keys (520 to 522, 600 to 603); this record never collides with them.

Allocation, in a block of its own that `defs/nuxie/README.md` reserves for CSS layout, box paint and CSS text (types 61000 to 61099, properties 61000 to 61999), so other Nuxie definitions, which allocate one after another from 60000, never reach it:

- **Type keys**: 61000 to 61005.
- **Property keys**: 61000 to 61105.

The definition files live in `defs/nuxie/` beside `video.json`, and the README's allocation list names them.

| Type | Key | Extends | Parent | Rive-native or ours |
|---|---|---|---|---|
| `LayoutCssStyle` | 61000 | `component.json` | a box, a `NestedArtboardLayout`, or a participant's host; at most one per parent | ours |
| `BoxBorder` | 61001 | `component.json` | a `Stroke` painted by a box | ours |
| `BoxGradient` | 61002 | `component.json` | a `LinearGradient` or `RadialGradient` painted by a box | ours |
| `BoxShadow` | 61003 | `component.json` | a `Feather` on a `Fill` painted by a box | ours |
| `BoxPaint` | 61004 | `component.json` | a box or a CSS artboard; at most one per parent | ours |
| `TextStyleCssText` | 61005 | `component.json` | a `TextStylePaint` | ours |

### 1.2 Value encodings

Three conventions cover every value below.

- **Enums** are `uint8`. Value 0 is always the property's CSS initial value. A record with a field left out therefore means the CSS initial value, never Rive's.
- **Length-percentage**: two `double` fields, `<name>` (points) and `<name>Percent` (a CSS percentage, so 50 means 50%). The used value is `length + percent / 100 * basis`, where the basis is CSS's for that property. This one form covers:
  - `24px`: length 24, percent 0.
  - `50%`: length 0, percent 50.
  - `calc(50% - 12px)`: length -12, percent 50.
  - `calc((100% - 24px) / 3)`: length -8, percent 33.333333.
- **Kind**: a `uint8` beside a length-percentage, for properties that also take keywords. It says which form the value has; the two numbers are read only when the kind is a length-percentage or `fit-content(<length-percentage>)`.

What `calc()` may contain:

- Accepted: any expression the compiler can reduce to `<percent> + <length>`.
- Refused: `min()`, `max()`, `clamp()`, a product or quotient of two lengths, and viewport units (`vw`, `vh`, `vmin`, `vmax`).
- Font-relative units (`em`, `rem`, `ch`, `ex`) are resolved to points by the compiler before encoding, or refused when it cannot know the font size.

**Mixed values are deferred.** Step 1 resolves a length-percentage only when at least one of its two parts is 0, so it is a plain length or a plain percentage. A value with both parts non-zero (a mixed `calc()`) is refused at load as unsupported, like the record's other refused forms: the import fails. The compiler refuses a mixed `calc()` with a clear error. The encoding above stays, so the format does not change when mixed values arrive.

Mixed values come in a separate runtime change after steps 1 and 2 land. Taffy resolves a `calc()` value through its tree's `resolve_calc_value`, and Taffy's own `TaffyTree` answers 0 there, so that change drives Taffy through the runtime's own tree view (section 3).

### 1.3 `LayoutCssStyle` properties

Doubles are bindable and animate. Enums are bindable and do not animate.

| CSS | Keys | Type | Values | CSS initial (value 0 or default) |
|---|---|---|---|---|
| `display` | 61000 `display` | uint8 | 0 block, 1 flex, 2 grid, 3 none, 4 flow-root | `inline` in CSS, which we do not have; 0 block is the `div` default |
| `box-sizing` | 61001 `boxSizing` | uint8 | 0 content-box, 1 border-box | content-box |
| `position` | 61002 `position` | uint8 | 0 static, 1 relative, 2 absolute, 3 viewport (written by the compiler, not a CSS keyword; 2.1, 4.4) | static |
| `z-index` | 61099 `zIndexKind`, 61100 `zIndex` | uint8, double | kind 0 auto, 1 an integer (the double, rounded) | auto |
| `overflow-x` | 61003 `overflowX` | uint8 | 0 visible, 1 clip, 2 hidden, 3 scroll, 4 auto | visible |
| `overflow-y` | 61004 `overflowY` | uint8 | as overflow-x | visible |
| `direction` | 61005 `direction` | uint8 | 0 inherit, 1 ltr, 2 rtl | inherited (ltr at the root) |
| `visibility` | 61109 `visibility` | uint8 | 0 visible, 1 hidden; it animates, every key holding its value (4.7) | inherited (visible at the root) |
| none: Nuxie's own | 61110 `pressable` | uint8 | 0 no, 1 yes: the element takes presses with no listener (4.8); not keyable or bindable | 0, not pressable |
| none: Nuxie's own | 61111 `pressBackgroundColor` | Color | ARGB color mixed over the box's background while pressed (4.8); not keyable or bindable | unset |
| none: Nuxie's own | 61112 `pressOpacity` | double | 0 to 1, multiplies the box's fade while pressed (4.8); -1 unset; not keyable or bindable | -1, unset |
| none: Nuxie's own | 61113 `pressScale` | double | above 0, multiplies the box's drawn scale about its center while pressed (4.8); -1 unset; not keyable or bindable | -1, unset |
| `flex-direction` | 61006 `flexDirection` | uint8 | 0 row, 1 row-reverse, 2 column, 3 column-reverse | row |
| `flex-wrap` | 61007 `flexWrap` | uint8 | 0 nowrap, 1 wrap, 2 wrap-reverse | nowrap |
| `flex-grow` | 61008 `flexGrow` | double | number | 0 |
| `flex-shrink` | 61009 `flexShrink` | double | number | 1 |
| `flex-basis` | 61010 `flexBasisKind`, 61011 `flexBasis`, 61012 `flexBasisPercent` | uint8, double, double | size kinds, plus 6 content | auto |
| `align-items` | 61013 `alignItems` | uint8 | item alignment | normal |
| `align-self` | 61014 `alignSelf` | uint8 | item alignment, 0 auto | auto |
| `justify-items` | 61015 `justifyItems` | uint8 | item alignment | legacy (behaves as normal) |
| `justify-self` | 61016 `justifySelf` | uint8 | item alignment, 0 auto | auto |
| `align-content` | 61017 `alignContent` | uint8 | content alignment | normal |
| `justify-content` | 61018 `justifyContent` | uint8 | content alignment | normal |
| `grid-auto-flow` | 61019 `gridAutoFlow` | uint8 | 0 row, 1 column, 2 row dense, 3 column dense | row |
| `aspect-ratio` | 61020 `aspectRatio` | double | width over height; 0 auto | auto |
| `width` | 61021 `widthKind`, 61022 `width`, 61023 `widthPercent` | uint8, double, double | size kinds | auto |
| `height` | 61024 `heightKind`, 61025 `height`, 61026 `heightPercent` | uint8, double, double | size kinds | auto |
| `min-width` | 61027 `minWidthKind`, 61028 `minWidth`, 61029 `minWidthPercent` | uint8, double, double | 0 auto, 1 length-percentage, 2 percentage (as size kind 7) | auto (the browser's automatic minimum) |
| `min-height` | 61030 to 61032, as min-width | | | auto |
| `max-width` | 61033 `maxWidthKind`, 61034 `maxWidth`, 61035 `maxWidthPercent` | uint8, double, double | 0 none, 1 length-percentage, 2 percentage (as size kind 7) | none |
| `max-height` | 61036 to 61038, as max-width | | | none |
| `margin-top`, `-right`, `-bottom`, `-left` | 61039 to 61041, 61042 to 61044, 61045 to 61047, 61048 to 61050: `margin<Side>Kind`, `margin<Side>`, `margin<Side>Percent` | uint8, double, double | 0 length-percentage, 1 auto | 0 |
| `top`, `right`, `bottom`, `left` | 61051 to 61053, 61054 to 61056, 61057 to 61059, 61060 to 61062: `inset<Side>Kind`, `inset<Side>`, `inset<Side>Percent` | uint8, double, double | 0 auto, 1 length-percentage | auto |
| `padding-top`, `-right`, `-bottom`, `-left` | 61063 and 61064, 61065 and 61066, 61067 and 61068, 61069 and 61070: `padding<Side>`, `padding<Side>Percent` | double, double | length-percentage | 0 |
| `border-top-width`, `-right-`, `-bottom-`, `-left-` | 61071 `borderTop`, 61072 `borderRight`, 61073 `borderBottom`, 61074 `borderLeft` | double | points | 0 (CSS's `medium` is used only when a border style is set; the compiler writes the used width) |
| `row-gap` | 61075 `rowGap`, 61076 `rowGapPercent` | double, double | length-percentage | normal (0 in flex and grid) |
| `column-gap` | 61077 `columnGap`, 61078 `columnGapPercent` | double, double | length-percentage | normal (0) |
| `border-*-radius`, percent part | 61079 `radiusTopLeftPercent`, 61080 `radiusTopRightPercent`, 61081 `radiusBottomRightPercent`, 61082 `radiusBottomLeftPercent` | double | CSS percentage | 0 |

Size kinds (`width`, `height`, `flex-basis`):

| Value | Meaning |
|---|---|
| 0 | auto |
| 1 | length-percentage |
| 2 | min-content |
| 3 | max-content |
| 4 | fit-content |
| 5 | `fit-content(<length-percentage>)` |
| 6 | `content` (flex-basis only) |
| 7 | a percentage: the percent field alone, also when it is 0. `0%` and `0px` differ against an indefinite size: `flex: 1` writes `flex-basis: 0%`, which there is the content's size, not 0. Kind 1 with a non-zero percent part still reads as that percentage |

Item alignment (`align-items`, `align-self`, `justify-items`, `justify-self`):

| Value | Meaning |
|---|---|
| 0 | the initial value (normal, auto or legacy, as above) |
| 1 | normal |
| 2 | start |
| 3 | end |
| 4 | flex-start |
| 5 | flex-end |
| 6 | self-start |
| 7 | self-end |
| 8 | center |
| 9 | baseline |
| 10 | stretch |

Content alignment (`align-content`, `justify-content`):

| Value | Meaning |
|---|---|
| 0 | normal |
| 1 | start |
| 2 | end |
| 3 | flex-start |
| 4 | flex-end |
| 5 | center |
| 6 | stretch |
| 7 | space-between |
| 8 | space-evenly |
| 9 | space-around |

Grid placement and tracks keep Rive's own records in both modes (Rive-native):

- `GridItemPlacement` (1068): line, and span per axis.
- `GridTrack` (1058): per entry, its list (template columns, template rows, auto columns, auto rows) and a size of auto, points, percent or fr, with an optional max.

The compiler expands `repeat(<integer>, ...)` into entries.

### 1.4 Refused in step 1

The compiler reports these as unsupported instead of writing them:

- `display` inline, inline-block, inline-flex, inline-grid, contents, any table or list-item value.
- `position` fixed and sticky. `float` and `clear`.
- `width` and `height` `stretch`.
- `min-*` and `max-*` keywords other than auto and none. Taffy's minimum and maximum take only lengths, percentages and `calc()`.
- Alignment with `safe`, `unsafe`, `first baseline`, `last baseline`, `left`, `right`.
- Grid:
  - `subgrid`, `masonry`;
  - named lines and areas;
  - `repeat(auto-fill)`, `repeat(auto-fit)`;
  - tracks sized `min-content`, `max-content` or `fit-content()`.
- `overflow` values beyond the five above; `scrollbar-gutter`; `overflow-clip-margin`.
- The `calc()` forms in 1.2, and in step 1 any length-percentage with both parts non-zero (refused at load).
- Enum values outside the ranges in 1.3 (refused at load).

## 2. CSS mode or translated mode

### 2.1 The switch

A box, or a participant, is in CSS mode exactly when its parent relationship gives it a `LayoutCssStyle`: the record is a child of the box, or of the participant's host. Otherwise it is in translated mode. The choice is per node: a CSS box can sit inside a translated box and the other way round, because Taffy reads each node's style on its own.

In CSS mode the runtime builds the node's whole Taffy style from the record (fields left out take their CSS initial value). It ignores the layout fields of the box's `LayoutComponentStyle`, `LayoutComponent` width, height and fractional sizes, and `LayoutComponent.clip`. These Rive keys still apply in CSS mode:

- the `LayoutComponentStyle` corner radii in points (paint, section 4);
- its layout animation settings (animation style, interpolation, interpolator and time);
- `GridTrack` and `GridItemPlacement`.

On a top-level `Artboard`, its own width and height define the root box, with its existing intrinsic sizing behaviour. Its record contributes container properties: display, padding, border, gap, direction, container alignment, wrap, overflow and grid flow. Its item sizes, limits, margins, insets and aspect ratio do not apply.

A hosted artboard with a record can instead be a CSS box in its host's layout:

- An `ArtboardComponentList` row takes both container and item properties from its own artboard's record.
- A `NestedArtboardLayout` with a child `LayoutCssStyle`, hosting an artboard with its own record, takes container properties from the artboard's record and item properties from the host's child record. Each occurrence has its own item record. Display comes from the artboard's record.

Item properties are box-sizing, position, insets, size kinds, minimum and maximum sizes, margins, flex-grow, flex-shrink, flex-basis, align-self, justify-self and aspect-ratio. Omitted fields take their CSS initial values, including on a nested copy's item record. These hosted roots size from CSS and their content, ignoring stored artboard width and height and Rive instance widths, heights, units and scale types. Grid placement records still apply. Lists estimate rows not yet built from stored artboard sizes.

A CSS-hosted `NestedArtboardLayout` places the mounted artboard's top-left at the solved slot. Its normalized transform pivot is the artboard's own `originX` and `originY`, or the host's child `ComponentOrigin`, which overrides them, as upstream's does. For an artboard with its own record the pivot is a pivot only, as CSS's `transform-origin` is: it pivots the artboard's own turn and scale and the host's, whether the host's own transform or a constraint turns it, and never moves where content starts. The box and its contents draw as `translate(slot) * translate(pivot) * rotate/scale * translate(-pivot)`, like an inline `LayoutComponent`. Emit `(0.5, 0.5)` for CSS's default `transform-origin: 50% 50%`, or `(0, 0)` for the top left; the native records' default remains zero. An artboard without its own record keeps upstream's origin, which also sets its content's local zero. A bare `NestedArtboard` has no solved layout slot; a CSS artboard's top-left sits at its position.

An artboard placed by such a host with that host's child record is a CSS box of the host's flow, so it also draws its own x and y as a CSS translate, outside its turn and scale: `translate(x, y) * rotate * scale` about the pivot, as an inline box draws its own. Load zeroes an artboard's x and y, so only a timeline, a binding or a script moves them. Every other hosted artboard keeps upstream's turn and scale only, and its x and y are not drawn: a list row (a Screen included), an artboard without its own record, and an artboard in a host without a child record. One of these with its own record still turns and scales about its pivot, with its content in its top-left frame; one without keeps upstream's.

A hosted artboard without its own record, or a `NestedArtboardLayout` without a child record, keeps its existing sizing. A CSS artboard hosted by a `NestedArtboardLayout` without that child record still contributes only container properties.

During an active live move, a Layout-mode copy keeps its parent's layout and lays its inside out at the flight size (`docs/live-moves.md`, The layout hold). A flight never pushes content. When a transferring unit moves between two component placements, transport clears the old native host sizing cache and reuses ordinary hosting setup, so the arriving placement's item record applies whole; a unit leaving a CSS carrier rebuilds its item style from its new host.

On a participant the record contributes only item properties: display none, position, insets, size, minimum, maximum, aspect ratio, margins, flex-grow, flex-shrink, flex-basis, align-self and justify-self. A picture participant also uses box-sizing, padding and border widths to resolve its content box. Participants have no children to lay out.

What the file must hold:

- Every box keeps its `LayoutComponentStyle` (its `styleId`), as today: a `LayoutComponent` without one does not lay out, in either mode.
- A record comes after its parent in the file, as every child does.
- `position` is CSS's: a `static` box ignores its insets and is not the containing block of an absolute descendant, which is placed against its nearest positioned ancestor (or the artboard).
- `position: viewport` (3) is not a CSS keyword. It is what a replaced element with its own coordinate space is in a browser (an inline `<svg>`): in flow, ignoring its own insets as a static box does, and the containing block of its absolute descendants as a relative box is. Layout treats it as relative with its insets auto. For painting it is not positioned (4.4). The compiler writes it; an author never does.

At run time (animation, binding, scripts) values are stored as written. An enum outside its range reads as its initial value, and a length-percentage made mixed uses its percentage alone, until mixed values arrive (1.2).

### 2.2 Translation for files made in Rive

A box without a record gets this CSS. The runtime builds it in memory and runs the same CSS-to-Taffy code as CSS mode. Nothing is written back.

| Rive | CSS it becomes |
|---|---|
| any box | `box-sizing: border-box` (how Rive sizes boxes) |
| `displayValue` none | `display: none` |
| `layoutTypeValue` flex, grid | `display: flex`, `display: grid` |
| `layoutTypeValue` stack | Rive's stack as today: a one-cell grid. Rive-only, no CSS form |
| Fixed, either axis | `width` (or `height`) from `LayoutComponent` width with its units (points or percent) |
| Hug, either axis | `width: fit-content`, or `max-content` when `hugUnbounded` is set |
| Legacy hug: Fixed on both axes, `intrinsicallySized`, and a leaf | Hug on both axes |
| Fill on the main axis | `flex: <fraction> 1 0%`: flex-grow is the fractional size, flex-shrink 1, flex-basis 0%; size auto. Siblings share the space by fraction, whatever their content |
| Fill on the cross axis | `align-self: stretch`, size auto |
| Fixed or Hug on the main axis | flex-grow 0, flex-shrink 1, flex-basis auto |
| `flexBasis` authored as points or percent, on a Fill | that `flex-basis` in place of 0%, as Rive reads it only for Fill; Fixed and Hug keep `flex-basis: auto` (the Rive editor writes 0 points on every style) |
| min and max sizes | `min-*` and `max-*` with their units; an unset minimum is `auto`, the browser's automatic minimum (no longer Yoga's zero) |
| `layoutAlignmentType` | `justify-content` and `align-items` (and `align-content` from the cross value). Main axis: start, center, end or space-between. Cross axis: flex-start, center or flex-end. As today's mapping |
| a grid parent | its items keep flex-grow 0 and flex-shrink 0, `justify-self` from `justifySelfValue`, and stretch when the item Fills, as today |
| absolute position | `position: absolute`; Fixed and Fill keep their stored units, Hug stays content-sized |
| margin, padding, border, gap, insets, aspect ratio, direction, wrap, flex direction | the same values and units |
| `overflowValue` hidden, scroll | `overflow: hidden`, `scroll` |
| visible with `LayoutComponent.clip` | `overflow: clip`; a clip is not a scroll container, so the content minimum stays |
| a `ScrollConstraint` viewport | `overflow: scroll` on its axes (and visible becomes auto on the other axis, as CSS computes) |
| a `ScrollConstraint`'s content box | on each scroll axis where the content box Fills, `min-height: 0` (or `min-width: 0`) in place of the automatic minimum; an authored minimum stays. A Rive author who Fills scroll content means "as big as the viewport, the items scroll", and a zero minimum is how CSS says that there: without it the content's own minimum grows the box past its viewport, as `min-height: auto` does to a flex item in a scroll container, and a virtualized list realizes more items than Rive does. A Hug or Fixed content box keeps its automatic minimum, so it is never shrunk below its content. CSS-mode boxes keep `min-*: auto` |
| `LayoutComponent.clip` | the clip itself stays Rive's: the outer edge of the box |

The box sizes used:

- A Fixed axis uses `LayoutComponent` width and height.
- A Fill axis uses the box's `fractionalWidth` or `fractionalHeight`.
- An artboard override replaces both, as today.
- Participants translate the same way from their `LayoutNodeStyle` width, height and fractional sizes.

## 3. Taffy features

Switched on, beside today's `std`, `taffy_tree`, `flexbox`, `grid` and `detailed_layout_info`:

| Feature | Why |
|---|---|
| `block_layout` | `display: block` and `flow-root`, the browser default for a `div`, with margin collapsing |
| `content_size` | a node's scrollable overflow rectangle, `scroll_width` and `scroll_height`, for scroll ranges; the local Taffy fork counts in-flow children's margin boxes (see [taffy-fork.md](taffy-fork.md)) |

Left off: `float_layout` (floats are refused), `flexbox_balance` and `parse` (the compiler encodes values; the runtime never parses CSS), and, in step 1, `calc`.

`calc` waits for mixed length-percentages (1.2). `TaffyTree::resolve_calc_value` always returns 0, so that later change implements Taffy's layout traits over the runtime's own tree for the solve:

- keeping the node storage and styles it has today;
- keeping a cache and the unrounded layouts in each node's context;
- calling Taffy's compute functions for each display mode.

It changes no part of the file format.

**Block flow.** A CSS box with `display: block` lays its layout children out in Taffy's block flow, and its leaf content is measured as section 5 says. Translated boxes never use block flow.

**Scroll containers.**

- A viewport box with `overflow` hidden, scroll or auto is a Taffy scroll container. It gets no automatic minimum, and its scrollbar width is 0.
- Rive's `ScrollConstraint` keeps moving one content box inside it.
- Scroll mode is fixed when the constraint's viewport is mounted during load. A CSS viewport without virtualization or infinite scrolling uses the CSS scroll axis; every other viewport uses native scrolling. Later `virtualize` and `infinite` writes on a loaded CSS viewport are ignored with a debug-build log, including when it loaded in native mode. Translated viewports keep native flag changes. Size changes, including zero size, never change the decided mode. The CSS scroll rules below apply to the fixed CSS scroll axis.
- In CSS mode the compiler gives that content box CSS that does not shrink to the viewport: `display: block` for a vertical list, or a row with `width: max-content` (or `flex: none`) and items at `flex-shrink: 0` for a horizontal one.
- The scroll range of a CSS viewport is Taffy's `scroll_width` and `scroll_height` of that viewport, replacing the content size minus viewport size minus end padding used today.
- Taffy is a local fork ([taffy-fork.md](taffy-fork.md)) whose scrollable overflow counts in-flow children's margin boxes at their in-flow position (block flow counts its end after the trailing collapsed margins), so a last item's end margin extends the range as Chrome's does, through the content box too. The scroller's end padding extends those margin boxes only, as in Chrome: a descendant that overflows its item gets none. The content box is marked (`Style::scroll_content`) so its items count as the scroller's own.
- A right-to-left CSS viewport starts at its right edge: its horizontal offset is 0 there and negative toward the end, and moves the content right, as a browser's RTL scroll position does. Indexed scrolling counts its items from that edge, and the host's scrolled layout bounds move content as it is drawn.
- Snap and indexed scrolling share one CSS scroll axis: an item's logical start is measured from the viewport's padding-box start edge, including the content box's solved position. This works whether padding lives on the viewport or the content box. Horizontal starts mirror in RTL. Steps follow solved item starts and use the CSS record's axis gap, resolved against the content box, for the last item's end.
- Each item's snap position is its logical start clamped into the scroll range. `scroll-index` keeps original item indices and interpolates between these positions in either direction, including reversed rows and columns. After the final item's index, fractional travel uses its size plus the resolved gap, as in Rive. If that interval reaches the scroll range's end, the end reads as its fraction; if the final item's start is beyond the range, its clamped snap position reads as its integer index. Indices at or beyond the item count target the scroll range's end. When several items share a clamped position, it reads the last index at that position.
- A CSS viewport with mandatory snap (`ScrollConstraint.snap`) settles after its first solved layout to the snap position nearest its initial offset. Leading padding therefore settles to the first item's start with index 0.
- Bound `scroll-x` and `scroll-y` properties use Rive's authored offsets, with negative values toward the end, in CSS and translated viewports alike. Offset bindings use push delivery through the ordinary property setters. Writes apply directly, including while the viewport is zero-sized.
- A `ScrollBarConstraint` thumb on a CSS viewport shows its visible share of the scrollable extent: the viewport's padding box over the padding box plus the scroll range. In RTL it rests at the right, its progress, track clicks, drags and overscroll shrink mirror horizontally, and its movement accounts for the thumb's solved position even when the track itself inherits RTL.
- Focus scroll-into-view converts physical movement into logical offsets in RTL. It reveals items inside the viewport's padding-box clip, using its border inset and its width and height, independent of the content box's solved position.
- A host's semantic capture lists each interactive scroller as a scroll region (`semantic_scroll_regions.rs`, read through `nux_semantic_snapshot_scroll_region`). A CSS viewport's region is its padding box; a translated viewport's region is its own box. Both are mapped to root space as node bounds are. A region's `can_scroll` bits come from the constraint's own clamp test, named for the direction the content moves on screen, so a right-to-left viewport or a turned or mirrored host reports physical directions. Each region names the region it is inside, and each semantic node names its innermost region. A capture holds at most 256 regions. Each region also reports how far its content has moved from its start and its range on each axis, in the scroller's own points, from the effective offset (the target while it settles); a looping axis has an infinite range.
- A screen reader reads CSS-mode content in the order it is written, as a browser reads the DOM, whatever alignment, a reversed row or column, absolute placement or a transform do to where it sits (`SemanticManager::sort_nodes`). Each sibling list asks whether the artboard holding it is CSS-mode: a record is placed by its index in its artboard's objects, a used component by its host's index, and a list row by its list's index, then its place in the list's order. A list read this way is never sorted again when bounds change; a change of a list's rows, a keyed move included, marks a structure change that sorts it again. Rive-made content keeps upstream's visual order, top edge then left edge, so a Rive-made artboard nested in a CSS-mode one sorts its inside by position and takes its written place among its host's siblings, and the reverse the same way.
- A host brings a semantic node into view with `nux_player_reveal_semantic_node` (`semantic_reveal.rs`). It runs focus scroll-into-view from the node's `SemanticData` instead of a `FocusData`, through every scroller above it and the used components and list rows hosting it, and focuses nothing: CSS content has no `FocusData`, and a screen reader's focus is not keyboard focus. The node must be in the tree and not hidden; a clipped, transparent or disabled node is still revealed. Each scroller's move is worked out from where the node is drawn before the scrollers inside it move, so a node in a nested scroller can need a second reveal once the first settles, and a reveal made while a scroller settles overshoots, as focus reveal does. A reveal moves a clamped-physics scroller at once, which focus reveal does not move, and on a static player every scroller moves at once.
- A host moves a region's content with `nux_player_scroll_region_by`, by an amount in the scroller's own points in a scroll wheel's sense (a negative `dy` shows content below; a negative `dx` shows content to the right, also right to left). It starts from the effective offset, is clamped to the range, and moves through `host_scroll_to_position`: animated with elastic physics, at once with none or with clamped physics, whose `scroll_to_position` moves nothing. A move the clamp cancels reports no move. Only a state-machine player lists regions.
- The compiler writes `threshold` 10 on every CSS viewport's `ScrollConstraint`, the CSS default: a press moves 10 points before it becomes a scroll, about the slop a browser and iOS give a touch, so a tap that moves a little stays a tap. A scroll that starts cancels the press's clicks (4.5). A translated viewport keeps its authored threshold.
- Nested scroll boxes: which one takes a drag is decided once, as the drag starts (the press first passing the threshold), and is never handed over during the touch, as in a browser and on iOS. A CSS scroll that cannot move by the drag in its direction at that moment, being at its end that way or having nothing to scroll, does not start, and the CSS scroll around it takes the whole drag, also across the used components and list rows that host it. Each scroll around it is asked with the drag as its own state machine hears it, through the transform of each host between them, so a scaled or turned component is asked in the host's space. One that can move some of the way keeps the whole drag, stops at its end and stretches past it there, and the one around it does not move until the next drag. When no scroll under the finger can move that way, the outermost one takes the drag, stretches and springs back as a lone scroll does, so the press's clicks are still cancelled. The test is the constraint's clamp test, scaled as a drag is and measured from where the content rests, so a stretch past an end counts as resting on it; it adds no distance or speed. Translated scrolls keep upstream's drag, where every scroll under a press follows it (4.5).
- A translated viewport keeps today's range, snap, index, thumb, focus and bound offset behavior.
- Viewports loaded with virtualization or infinite scrolling keep native viewport metrics, content-origin adjustment, extents and scroll coordinates for their lifetime, including inside a CSS viewport.

**Grid.** `display: grid` in CSS mode selects Taffy's grid, with the box's `GridTrack` and `GridItemPlacement` records, `gridAutoFlow`, the gaps and the alignment from the record. `layoutTypeValue` is ignored in CSS mode: a style left as a Rive stack does not make a CSS box a stack.

## 4. Box paint

A box paints itself at the size layout gives it: its border box, a rounded rectangle, unless a `BoxPaint` gives its paint another size (4.2). Its paint never counts towards any size. An artboard with a record paints its own fills and strokes the same way (CSS radii, `BoxBorder`, `BoxShadow` and `BoxGradient`), in its own drawing space, which starts at its top-left (2.1). A box or artboard hidden by `display: none` paints none of its own paint, whatever its `BoxPaint`'s size and whether or not it clips, and is no visible geometry.

### 4.1 What the compiler writes on the box (Rive-native)

| CSS | Written as |
|---|---|
| `background-color` | a `Fill` child of the box with a `SolidColor` |
| `background-image: linear-gradient()` or `radial-gradient()` | a `Fill` with a `LinearGradient` or `RadialGradient` and its `GradientStop`s, plus a `BoxGradient` (4.2) so its geometry follows the box |
| uniform solid `border` (one width and one color on all four sides) | a `Stroke` child, `position` 0 (inside), `thickness` the width. An inside stroke of the border box covers exactly the CSS border ring, inner radii included. The four border widths are also written in the record, because they take part in layout |
| `border-radius` in points, circular | `LayoutComponentStyle` `cornerRadiusTL` (640), `TR` (641), `BL` (642), `BR` (643), with `linkCornerRadius` (639) false when they differ |
| `box-shadow` | a `Fill` with a `SolidColor` (the shadow color), written before the background `Fill` so it draws below it. Its `Feather` child has `strength` equal to the CSS blur radius (both are two standard deviations), `offsetX` and `offsetY` equal to the CSS offsets, `spaceValue` 1 (local, so the shadow moves with its box as in CSS), and `inner` true for `inset`. Inset shadows go after the background. Every shadow also gets a `BoxShadow` (4.2), spread 0 when it has none: it gives the shadow CSS's clipping |
| several backgrounds or shadows | several fills, in CSS's paint order (the first CSS layer is drawn last) |

### 4.2 Our additions

| Addition | Keys | Values | What the runtime does |
|---|---|---|---|
| Percent radii | `LayoutCssStyle` 61079 to 61082 | CSS percentage per corner | The corner's horizontal radius is its point radius plus that percentage of the box width, and its vertical radius is the same with the height, so a non-square box gets elliptical corners, as CSS. Overlapping radii scale down by CSS's rule. A flying box's corners can come from its flight record ([live-moves.md](live-moves.md)): they replace its point and percent radii until the step ends |
| Per-side borders | `BoxBorder` 61083 `sides`, uint8 bit mask: 1 top, 2 right, 4 bottom, 8 left; default 15 | | Its `Stroke` draws its paint over the CSS border ring of the given sides: between the border box and the padding box, from the record's four border widths, with inner radii reduced by those widths, and adjacent sides meeting on the line from each outer corner through the matching inner corner, continued to the end of the corner's curve, as CSS, so a rounded ring is shared between its two sides. The stroke's own thickness and position are ignored. A different color per side is one `Stroke` and `BoxBorder` per color |
| Border styles | `BoxBorder` 61103 `style`, uint8: 0 solid, 1 dashed, 2 dotted; default 0 | | Applies to the record's sides, drawn as Chrome 155 draws them (Blink's border painter), inside the same ring and corner joins. On a box without radii each side is a line down its middle across its whole outer length: dashes two widths long with one-width gaps (three and two widths below 3 points), dots up to 3 points wide square and wider ones round, fitted to the side's length at every layout so a resize keeps them even: dashed gaps stretch to the dash count closest to the base gap, a dash at each end; thin dots keep whole dots at both ends; round dots are evenly spread end to end. A side too short for two dashes is solid, and so is a side whose marks would number more than 65,536 (a hairline border's), which look solid and stay within memory. On a rounded box a side whose inner corners are rounded follows the whole centre line instead (the border box inset by half the widths, from the top side's left end, clockwise), with dashes or dots fitted to its length as Skia measures it, cut to the ring. A uniform dashed or dotted border is one `BoxBorder` with all four sides, since a plain inside `Stroke` cannot fit dashes per side. Rive's own `DashPath` is not used: its dashes are fixed lengths or fractions of the whole contour, with no per-side fit or round dots |
| Box-relative gradients | `BoxGradient`, see the table below | | Recomputes its gradient's start and end (and, for an ellipse, the shader's scale) from the box's padding box at each layout, as CSS's background positioning area |
| Shadow spread and CSS shadow clipping | `BoxShadow` 61096 `spread`, double, points; default 0 | | The shadow fill's path is the border box grown by the spread (an inset shadow: the padding box shrunk by it), corner radii grown or shrunk by CSS's rule. An outer shadow draws only outside the border box, and an inset one only inside the padding box, as CSS |
| Paint size | `BoxPaint` 61097 `width` and 61101 `widthPercent`, 61098 `height` and 61102 `heightPercent`, doubles; points default 0, percentages default 100; keyable and bindable | each axis a length-percentage of the border box: points plus that percentage of the border box's size on the axis. Mixed values are allowed, since BoxPaint never goes through Taffy | While a box (or CSS artboard) has a `BoxPaint`, its own paint uses a rectangle of that size, centred on its border box and recomputed at each layout, in place of the border box: its fills and strokes, `BoxBorder` rings, `BoxShadow` paths (spread grows from that rectangle), `BoxGradient` positioning area (that rectangle's padding box), and its corner radii, with percentages resolved against it. At rest (0 points, 100%) the paint is the border box and follows it through any resize. An animation interpolates the points and the percentage separately, so (0, 100%) to (120, 0%) moves smoothly from the box's size to 120 points, as CSS interpolates a mixed length-percentage. A negative or non-finite result counts as 0. Layout, the content clip (still the padding box), an artboard's own clip, the box's hit testing and its semantics ignore it, so animating it reflows nothing; the box's painted bounds are that rectangle. In translated mode it has no effect |
| Padding-box clip | none: implied by CSS mode | | A CSS box whose computed `overflow-x` or `overflow-y` is not visible clips its children to its padding box, with inner radii when both axes clip. As CSS computes, `hidden`, `scroll` or `auto` on one axis turns `visible` on the other into `auto` (and `clip` into `hidden`), so both axes clip; `clip` with `visible` clips only its own axis, without radii. The clip is for the content: the box's own fills, borders and shadows draw before it. A hit on a child, and a child's semantic visibility, pass through the same clip; the box itself is hit anywhere in its border box. On an artboard, the record's overflow clips the artboard's content the same way, inside the artboard's own clip and after its own paints. A translated box keeps Rive's clip at its outer edge from `LayoutComponent.clip`, which also clips its own paints |

`BoxGradient` keys:

| Key | Name | Type | Values | Default |
|---|---|---|---|---|
| 61084 | `angle` | double | linear only: CSS degrees, 0 to top, clockwise | 180 (to bottom) |
| 61085 | `shape` | uint8 | radial only: 0 ellipse, 1 circle | 0 |
| 61086 | `size` | uint8 | radial only: 0 farthest-corner, 1 farthest-side, 2 closest-corner, 3 closest-side, 4 explicit | 0 |
| 61087, 61088 | `centerX`, `centerXPercent` | double, double | radial `at` position, length-percentage | 0 and 50 |
| 61089, 61090 | `centerY`, `centerYPercent` | double, double | as centerX | 0 and 50 |
| 61091, 61092 | `radiusX`, `radiusXPercent` | double, double | explicit size; a circle uses only radiusX | 0 and 0 |
| 61093, 61094 | `radiusY`, `radiusYPercent` | double, double | explicit size, ellipse only | 0 and 0 |
| 61095 | `toCorner` | uint8 | linear only: 0 none (use angle), 1 to top right, 2 to bottom right, 3 to bottom left, 4 to top left (CSS's corner angle, which depends on the box's shape) | 0 |

Stops keep Rive's `GradientStop` positions (0 to 1) and colors.

### 4.3 Checked against Chrome

The runtime's box paint is compared with Chrome 155's pixels for the same CSS
(`crates/nuxie-renderer/src/deferred/gm/css_box_paint.rs`, references in
`fixtures/css_layout/chrome/` from `tools/css-layout/chrome-references.sh`).
Every check draws its scene in both native Metal modes, raster-ordering (which
every iPhone uses) and clockwise-atomic, and each bound below holds in both:

- Shadows: a blur alone, offsets with spread, outer-only clipping, an inset shadow
  inside a border, and a rounded box. With `strength` equal to the CSS blur
  radius the mean difference is under half a level (of 255) in every case, and
  half or double that strength is clearly worse, so Rive's feather is two
  standard deviations, as CSS's blur radius is. Straight edges differ by at most
  8 levels; the rounded knock-out's corner arcs are anti-aliased less than
  Chrome's on under a hundred edge pixels.
- Gradients: an angle, a corner, a farthest-corner ellipse and a closest-side
  circle at a position, all within 2 levels.
- Dashed and dotted borders (`fixtures/css_layout/chrome/border_dashed_*` and
  `border_dotted_*`): thin and thick dashes, square and round dots, a rounded
  box and two colors, each within a mean of half a level; straight dashes
  and square dots are pixel-exact or within a few edge pixels, and round dots
  and curves differ only in their anti-aliasing.
- Per-side borders with two colors and a radius: a mean difference of 0.27
  levels; only pixels on the diagonal joins and curved edges differ.

Known differences in step 1:

- A gradient fills the border box with its end colors past the padding box,
  where CSS repeats the background image (its initial `background-repeat`).
  They differ only under a transparent border.
- Shadows and per-side borders drawn by a `ForegroundLayoutDrawable` keep
  Rive's own geometry.

Refused in step 1:

- stop positions in lengths;
- repeating gradients;
- `background-size`, `background-position`, `background-repeat` and `background-clip` values other than their initial ones;
- border styles other than solid, dashed and dotted (double, groove, ridge, inset and outset);
- `border-image`;
- radii with the slash syntax (separate horizontal and vertical values).

### 4.4 Painting order

Rive draws a box's children in reverse file order, so its first child draws on top. A CSS stacking context paints its descendants in CSS's order instead (CSS 2.1 Appendix E), bottom first:

1. the context's own paint (fills, strokes, shadows, borders), then its content clip;
2. descendant stacking contexts with a negative `z-index`, ascending, ties in tree order;
3. in-flow descendants and drawing content in tree order, each non-context box's paint before its in-flow content; flex and grid items paint as units while their positioned descendants join the real context;
4. positioned descendants with `z-index` auto and stacking contexts with `z-index` auto or 0, in tree order across the context; a positioned non-context box paints its own paint and in-flow content as a unit;
5. descendant stacking contexts with a positive `z-index`, ascending, ties in tree order.

A flex or grid item's `z-index` applies when it is not positioned too, as CSS says. A `viewport` box (2.1) is not positioned here: it paints in step 3 as one unit at its place in tree order, as a browser paints replaced content atomically, so a positioned sibling with `z-index` auto paints over it wherever that sibling is in tree order, and its `z-index` applies only as a flex or grid item's. Its own opacity, transform or an applying `z-index` still make it a context, as for any box. A participant (a shape, image or text hosting a `LayoutParticipant`) orders by its host's record, as a box does. A translated child of a CSS box is positioned, with `z-index` auto, when layout places it absolutely. The order is computed by the runtime when the draw order is sorted, and again when `position`, `z-index`, `display` or `overflow` change at run time (a binding, an animation, a script), so the compiler writes no order of its own. Hit testing follows the same order: the topmost painted box is hit first, and the event then bubbles to the CSS boxes it is in (4.5). A state machine takes a changed order into its hits at the start of its next advance, as upstream's does, so a pointer event dispatched before that advance still tests the order before the change.

A context's own paint stays below its descendants, and a non-context box's paint stays below its in-flow content, however its drawables arrive: children materialized after other objects (a text input's hint and value) or re-created by a retained remount reach the draw list after the box's own drawables.

Positioned descendants and descendant stacking contexts escape non-clipping CSS boxes to join their nearest stacking context. The CSS artboard is a context. A CSS box creates a context when it is positioned with an integer `z-index`, is a flex or grid item with an integer `z-index`, has its own opacity below 1, or has translation, rotation or scale authored by a timeline or a binding that writes to the target, including a held identity transform. An unkeyed, unbound transform also creates a context while its current value is not identity. Authored transform targets are recorded once at load; opacity crossing 1 and unkeyed transforms reaching or leaving identity request a re-sort, without sorting on every animation frame. Descendant collection stops at nested contexts and atomic hosts. Translated (Rive) boxes, nested-artboard hosts, component lists and participant hosts stay atomic, and an artboard with draw rules keeps Rive's order throughout. A `NestedArtboardLayout` with a child record takes the layer of the artboard it places: it creates a context when its own opacity is below 1, or when that artboard is a CSS box of its flow (2.1) whose own effects would make an inline box a context, by the same rules. It stays atomic, and its opacity crossing 1, its artboard's effects changing, and its artboard moving to another host request a re-sort. A `viewport` box keeps its subtree together whether or not it clips: its positioned descendants and nested contexts order inside it, in its own context order, and never leave it. A CSS box whose computed overflow clips its content also keeps its subtree together, including positioned descendants, until per-drawable clip state replaces the content clip's save and restore bracket. A CSS box covered by a layer mask, or used as a layer mask source, also keeps its subtree together until masking supports noncontiguous members.

**Group opacity.** A CSS artboard hosted by a nested artboard, a Screen, and a CSS box fade as one picture, as Chrome does ([UNIV-7958](https://universe.basis.dev/issue/UNIV-7958)): a box at an own opacity below 1 whatever its overflow, and a box whose computed overflow clips both axes at any own opacity. While an element's effective fade, its own opacity (a hosted artboard's is its host's) times the `modulate_opacity` scope it draws under, is below 1, it draws whole into one canvas, composited once at its own opacity under that scope. So an element at its own opacity of 1 under a scope takes its picture too, and doesn't step when its own fade reaches 1 while the fade around it runs; for a box only when it clips both axes, since a box at its own 1 that doesn't clip adds nothing to the draw. Its children keep their own opacity, and an opacity of 0 still hides it. A canvas's renderer starts at 1, so an element inside a picture does not count that picture's fade. The canvas is sized in device pixels against the renderer's real limit, not the 2048 cap that bitmap caches and layer masks keep.

A picture needs a box, which comes only from clips and from own paints with an exact bound, and for a CSS box that doesn't clip both axes from the exact bounds of what it draws or, failing those, the clip in force at it (below). The artboard has one when its content is bounded by its own overflow clip or frame clip, by its one root box's overflow clip, or a root box that holds nothing, or by the one component it hosts when that component meets this rule, or when it draws nothing besides its own paints. A clip on one axis counts as no clip. With no box, past the limit, on a host with no canvases or under a draw visitor, the element fades paint by paint through a scope. So does a lone picture, an artboard whose draw list is its own paints plus one image: its paints take the fade one at a time, as an image copy does. A video is not one. A hosted artboard's enabled bitmap cache is one picture already, and composites under that scope. A Screen's serves it at rest only: while the Screen's effective fade is below 1 the cache sits out and the Screen fades as one picture drawn fresh, as an uncached Screen does, since a raster would keep one frame's split between its picture and what draws outside it. A Screen at 0 draws only what draws at its own strength there, its flights and what is marked to, straight onto the renderer, and makes no canvas of its own. A Rive-made artboard has no record and keeps Rive's per-paint fade.

A box's picture holds its run, which the sort keeps whole because the box clips, or because its own opacity below 1 makes it a stacking context: its own paints, its clip and its content. The sort keeps that run whole only where it runs, so a box in an artboard with draw rules, which keeps Rive's order, keeps its per-paint fade and takes no picture. A box that clips both axes has its overflow clip as its box, joined with its own paints when their bound is exact. A box that doesn't takes the bounds of what its run draws: each entry that will draw, its own paints included, joined by its exact painted bounds, so overflow, a child's shadow and a child's stroke past its edges are in its picture. Clip and mask entries, a box's closing entry, entries an empty clip hides, what a flight draws elsewhere and a box's paint that draws nothing (no shape paints or `visibility: hidden`), or a shape or foreground drawable with no shape paints add nothing; a masked group's inner drawables still contribute their bounds. A hosted artboard's bound includes its own content transform. An entry whose bound is not exact (a text whose style or background paint carries path effects such as `TrimPath` or `DashPath` or has non-finite bounds, a `TextInput`, a nested artboard that doesn't clip, a mesh or a video), a shape, box proxy or foreground layout drawable that paints and answers exact with an empty box (because their `painted_world_bounds` returns empty exact before adding paint outsets when geometry collapses to zero width or height, as for a horizontal or vertical stroked line, a single-point path, or a zero-scaled box with an unscaled stroke), and a list, whose own bound is its box and not the rows it draws, leave the run with no exact bound. By contrast, an empty exact bound from `Text::ink_world_bounds` (which already includes all paint outsets, as for empty or whitespace-only text) or from a non-mesh `Image` (which carries no shape paints, as for a zero-scaled image) means the entry draws nothing and adds nothing to the run. A `Text` without paint path effects reports the exact world-space union of what it draws (glyph outlines, strokes, feathers, decorations, backgrounds, selection highlight, color glyphs, modifiers, and overflow clip). In the ordinary pass on the main surface (not inside any kept offscreen raster and not inside any lift pass), a non-clipping box borrows the clip in force above it: every clip above it that the hit test reads (a box's overflow clip, a frame clip, a hosting component's clip, a clipping shape, across hosts up to the root), its own left out, overlapped into one bound. An exact bound is cut to that clip too, since nothing past it shows, and a run with no exact bound takes the clip in force alone. That area never cuts what shows. Inside any kept offscreen raster (a bitmap cache, a nested artboard mesh host, an artboard paint source, or a layer mask's content or source canvas) and inside any lift pass (any pass of a lifted Screen, or a flight), the picture takes no crop from above: an exact bound within the canvas limit still takes its tight picture, and an unknown bound or one over the limit takes no picture and fades paint by paint. In the ordinary pass on the main surface, a run with no exact bound and no clip bounding both axes above it up to the root also takes no picture and fades paint by paint, since the surface it draws into is sized by the host and the recording does not know it. A leaving box draws in its place, under the clips above it, and follows the same rule. The bounds and the clip are read as the draw walks the run, each frame the box takes its picture, and nothing is kept. While its own opacity is strictly between 0 and 1, whatever its overflow, the box keeps that opacity out of what it and its descendants render at, and its draw applies it: to the picture, or, when it takes none, as a scope around its own paints and around its content, so each paint takes it on its own. With no clip the save that opens its content carries only that scope. Its `overflow` changing at run time moves the picture of a box at its own 1 under a scope, and the bounds of a box below 1, with no opacity write. A box whose run, own paints aside, is one image and nothing that draws besides is a lone picture, and keeps the per-paint fade. So does a box past the limit, on a host with no canvases or under a draw visitor. A flight's pose takes back the fades the boxes around its element hold (`docs/live-moves.md`).

A Screen is a CSS list row with no clip of its own, its `clip` off and its record's overflow clipping neither axis, in a list on an artboard that clips and has no host, as a published page's root does. A list row anywhere else, or one with a clip of its own, hands its opacity down as before. A Screen's box is that artboard's frame, mapped into the row by the transform the list draws it at, and takes no guard pixels, so a full Screen's canvas is its device size rounded up. While its own opacity is below 1, zero included, the Screen keeps it out of what it and its content render at, and its draw applies it. The split reads the row's `clip`, its record's overflow and the list it is attached to, so a change to any of them at run time moves it, with no opacity write.

A Screen's flights stay outside its picture, and so does an element marked 2 or 3 by its record's `fadeOutside` (61106, `docs/live-moves.md`): 1 in the picture below the Screen's first flight, in its place in paint order as an unmarked element is, and outside at its own strength above it, 2 outside at its own strength, and 3 above every row of its list, at its own strength, ordered by its record's `aboveRank` (61107). Every pass of the Screen leaves a mark of 3 out, as a picture's content (a box's own paint saves only its clip), and the Screen's draw hands the list what it left; after all rows the list draws those entries again, one pass per row and rank, lowest rank first and then in row order, with that row's transform, skipping their ancestors' box clips, which the visibility walk skips too. At a fade of 1 a Screen splits only while its page has a step running and it holds a mark of 3, drawing everything else once as a plain draw would (marks 1 and 2 split nothing there, so a fading box's picture holds all its run but what is marked 3), past its bitmap cache. A mark applies to the element and all under it, and a mark under a marked element adds nothing. The Screen's draw reads the sorted draw list live, once a frame. What is unmarked or marked 1 and draws before the first flight goes in the picture, in paint order, after the Screen's own paints, and the picture composites once at the Screen's fade. A second pass then draws the list on the real renderer, without the Screen's own paints or what went in the picture: a flight, with all it draws, what is marked 2, and what is marked 1 after the first flight, at its own strength; what is unmarked after the first flight, under a scope at the Screen's fade, opened and closed for each draw so clip brackets stay balanced. A picture never holds a descendant that draws outside the Screen's picture. A box whose picture left one out is entered again after its composite, on the real renderer: its own paints skipped, its clip saved and its held fade on as a scope, so the marked descendant draws clipped and faded as in place, and what the picture holds is skipped up to the box, which restores the clip. A box that went into the Screen's picture saves its clip in the second pass the same way. A layer mask's run stays whole, so a mark inside it doesn't count: the run draws by the marks on what the mask sits on and above it. When nothing draws outside the picture there is no second pass. A Screen that takes no picture (past the limit, on a host with no canvases, under a draw visitor, or a lone picture) draws once: what draws at its own strength as it would, and its own paints and everything else one draw at a time under a scope at its fade. At a fade of 0 no canvas is made for the Screen. The second pass still draws what draws at its own strength, so its flights stay visible, and leaves out what rides the fade, in its picture or under its scope, saving only a box's clip for what draws outside under it, so nothing that rides the fade makes a canvas. Visibility reads the same split. At a Screen whose own opacity is at or below 0, which its draw reads as a fade of 0, an element is visible when what holds it on the Screen draws at its own strength there, so a video in a flight or marked 2 stays visible and a plain video on the Screen does not.

**Flights.** During a live move (`docs/live-moves.md`), each flight paints where its matched element paints at rest on the upper Screen, the Screen that holds the step's flight records: the incoming Screen going forward, the outgoing one on Back. The flight is a lift entry of that Screen's draw list, and that Screen's own copy of the element is the flight's anchor. After the sort, the flight goes directly under the first drawable painted after its anchor that draws something and covers the anchor, and on top, under the root's own top items, when nothing does:

- a drawable draws something when it will draw and is not a box's own layout drawable, a box's paint with no shape paint, a lift entry, what a lift draws elsewhere, or a placement whose instance is away. Opacity is not read, so a box fading in counts from its first frame;
- two drawables cover when their resting boxes overlap by more than 0.01 on both axes, so boxes that only touch do not;
- a resting box is a box's laid-out box composed up to the Screen root. Each level's own transform is applied with each property a timeline keys (x, y, turn, either scale) at identity, since keyed motion ends at rest, and every other property as it is now. Bindings are read live, so a level with a bound scale and a keyed turn rests at that scale, unturned. A slot's box is its layout box under the transform of the frame at rest in it, below. Paint outside a box (shadows, overflow, scroll offsets) is not part of it;
- a drawable covers whatever its geometry when a level on its chain to the Screen root holds keyed layout, can be moved by a sibling in flow that holds keyed layout, or is not CSS (a translated layout or a plain node). A box holds keyed layout when a key layout reads for its size or place, on its CSS record or on a `GridItemPlacement` or `GridTrack` beside it, marked at import, or when a box in flow inside it holds keyed layout, because an auto-sized box takes its size from what is in flow inside it. Inside a box means layout's own children, not the object tree: layout sees through plain nodes and Solo, a list gives its rows, and a slot gives the artboard it hosts. A hosted frame counts by both records (2.1): the host's child record and its own. A list row counts by its own record. A translated box has no record and counts by what is in flow inside it; its own layout keys are not marked, so what one pushes is read by its geometry. A child is in flow by the position in the style layout builds its node from, whatever wrote it: the host's child record for a hosted frame, its own record for a row or a box, its own style for a translated box. An empty slot gives the placeholder it keeps, so what a frame keys in flight reaches nothing through its anchor. An absolute child's size does not reach its parent. A sibling can move a level that is in flow, or an absolute level with both insets auto on an axis, which sits at its static position; an absolute level with an inset on each axis stays where its insets put it. The Screen root's box is the Screen's, so what is inside it does not move it: the root counts only when its own record is keyed. When the anchor's own chain has one of these, everything after it that draws something covers it.

Flights keep their anchors' order among themselves, and flights that share an anchor (the two versions of an element) keep their file order: the compiler writes the upper Screen's version later. A flight never goes inside a layer mask's run, nor a clipping box's bracket that doesn't hold its anchor: one whose anchor is inside a mask's run paints just above it, any other just under it. A clipping box whose bracket holds the anchor keeps the flight in its place there, under what covers the anchor inside the box, and the flight draws out of the box's clip: its draw restores each such box's clip, innermost first, and saves it again after, outermost first, with the box's held fade. A fading box that doesn't clip cuts nothing, so it keeps a flight wherever its anchor puts it, and the flight draws out of the fade the box holds the same way. A box that fades as one picture draws entry by entry while a flight sits in its run, so its picture never holds the flight. A Screen with draw rules keeps file order, and so does a draw list with no placed flight.

**The frame at rest in a slot.** A slot's layer and its drawn box come from one reader (`css_layout/hosted_frame.rs`), which takes each value from whoever sets it:

- what the host sets (the layout box and size, the origin, the pivot-only flag and the CSS-slot gate) comes from the slot: as its hosting set them on its frame, or, while its instance is away on a live move, as the slot kept them when it left;
- what the element sets (its own x, y, turn, scale, opacity and transform marks) comes live from the frame at rest in the slot: the slot's own, or for a placement a transfer left the frame in the placement that now holds its instance. Any other empty slot reads no frame, as before.

So in flight an anchor keeps the layer and the drawn box it has at rest. Its drawn box is its layout box under its frame's offset (when the gate is set), turn and scale, each at identity when a timeline keys it, at no stretch, about the pivot the slot places it by.

**When it is read.** The follower reads each flight's placement every frame after the poses are applied: every anchor's context first, sorting the Screen once when any changed, then what covers each anchor, on that sorted list. So the list sorts again at take-off, at landing, and when a coverer or an anchor's context changes, never every frame. Every way a flight ends (landing or a cancel) removes its lift entry.

### 4.5 Host geometry

A CSS box or CSS artboard whose own paints include a visible one is host geometry, as a painted shape is:

- visible geometry: its painted area (the border box, or its `BoxPaint`'s rectangle) with its paints' outsets (strokes, feathers, shadow spread), clipped as it draws by its clipping shapes and its ancestors' clips through nested artboards' hosts into the root artboard: their paths, rounded corners and a CSS artboard's padding-box clip included, but not its own content clip. A box clipped away is left out. A `BoxBorder` counts as visible whatever its `Stroke`'s thickness, as it draws, and a paint that does not draw (hidden, say) adds nothing. A CSS artboard's visible geometry is its painted area inside its own frame clip and its hosts' clip chains, leaving out its own overflow and the ClippingShapes attached directly to it, which clip its content after its own paints;
- visible-geometry selection (the host's geometry hit query, which an editor selects with): a point selects the box only where one of its paints draws, inside the same clips through its hosts, in the painting order of 4.4. A fill draws in its rounded border box (or its `BoxPaint` rectangle), a `BoxBorder` or a `Stroke` on its painted ring (a `BoxBorder` on its own sides, between the rounded border box and the padding box with its inner radii, and a dashed or dotted one only on its marks, not in the gaps between them; a `Stroke` by its thickness and position), and a shadow is not selectable. So a box painted only by its top border is selected on that side and not in its unpainted middle, which matches the bounds it reports;
- interaction hit testing (taps, listeners, scrolling, the state machine): the box itself is hit in its rounded border box (CSS radii, percentages included, elliptical where they are), whatever it paints and whatever its `BoxPaint`, as a browser hits it, when its render opacity is above 0. A child is hit only inside each clipping ancestor's padding box with its inner radii, read as the radii are at that frame, so a tap in a viewport's rounded-off corner reaches what is behind it, and an animated radius clips as it changes;
- pointer events bubble, as a browser's do: an event reaches the topmost hit and then the CSS boxes that hit is in, whose pointer listeners hear it deepest first, since a box's own paint is the bottom of its stack (4.4), and whatever the boxes' own geometry, so a field placed outside its box still clicks the box, and a box that listens for the pointer entering stays entered while the pointer is over a child outside it. An opaque hit blocks everything else behind it: a sibling box under it, and translated (Rive) layouts, including those between it and the CSS boxes. A text input is opaque, and the compiler writes the opaque flag on every target of a press listener (down, up, click or a drag), so a control keeps its tap from what is under it, and the boxes it is in still hear the tap. A text run's hit sits where its Text draws, so a link lying on a button takes the tap from it, and a link inside a clickable box hears the tap before the box does. A plain box and a box with only hover listeners stay see-through: a tap passes them, as it passes a UIKit image view and unlike a browser's plain box, and a button is how to ask for a blocker. The button query hosts route a press by (whether a listener answers a button at a point) follows the same rule, and so does the wheel: past an opaque hit it reaches only the CSS boxes that hit is in, so a wheel over a control in a scroll box scrolls that box, and a wheel over a control lying on a scroll box it is not in does not. A scroll box itself is never opaque to the wheel, so one with its own click listener still scrolls;
- a cover, an opaque hit drawn above an element it is not inside, takes hover and new presses, never a gesture already held. The element under it leaves hover, its Exit listeners fire, its move and up listeners do not run, and a press that goes down or lifts there fails. A press already down stays down, so sliding back and lifting clicks. A drag, a scroll and a field's selection go on, and end when the finger lifts. An element that took the press hears its drag's start and end under a cover while the finger is over it, and past its edge it does not. An element under a cover that never took the press hears neither, so a drag that starts on the cover leaves it silent. A nested artboard or a list row under a cover misses the pointer, as one past its mesh does, so its machine's hover clears and it keeps what it holds, and all of this holds at any depth. Collapsed content is gone, not covered: it still cancels a press;
- a pointer's drag goes to the innermost drag handler under it, as on a phone. The drag handlers are a `ScrollConstraint`'s scroll, a scroll bar's thumb and track, an authored drag listener, and a focused text input, which selects. An unfocused field, a button or a card with only click listeners is no drag handler: a drag that starts on it scrolls the CSS scroll box around it. A scroll bar's thumb and track, and a focused field, take the drag as the press goes down; a scroll takes it when it starts to scroll, past its `threshold` (3), so a drag across an inner scroll box goes to the one around it, and one along it stays in the inner one unless the inner one cannot move that way as the drag starts (3, "Nested scroll boxes"). Once a drag handler takes the drag, the others let the press go, and once a scroll starts, the press's clicks and a field's tap are cancelled. A handler inside a nested artboard that takes the press's gesture, a field say, holds the drag for the host's CSS drag handlers too, and when a host handler takes the drag, the nested artboard's drag handlers let it go. A field's tap belongs to its own pointer, so another finger's scroll does not cancel it. An unfocused field focuses on a tap's release, with its caret there, so a scroll that starts on it focuses nothing;
- translated content keeps Rive's hit testing and gestures, as upstream has them: an opaque child blocks its parents' listeners and the wheel, a nested artboard under an opaque hit hears an exit that forgets what it holds, a drag's start and end do not run under one, a field takes a drag whether it is focused or not and focuses on the press, and every scroll under a press tracks it, clicking what is under the release;
- retained geometry: every CSS box with paints.

Translated boxes keep today's catalogue, which counts painted shapes, text and text fields.

### 4.6 A leaving element

A box dropped with an exit (docs/PORTING.md, "Exits") leaves before it goes. From the batch that starts the exit:

- layout: it is out of its parent's layout children, as a dropped box is, so its siblings reflow on the next layout and the parent sizes without it. For as long as it leaves, nothing lays it or any box in it out again, a box of an artboard it mounts included (a nested artboard's, a list row's): no solve, no commit, and a layout transition in flight stops where it is drawn. Each keeps the frame it is drawn at, so a width or height its exit keys, or that the mounted artboard's own animation or binding changes, changes no frame (the sized exit is left for later). What it mounts plays on otherwise: its animations and state machines run, only their layout holds. Under a scroll it is no scroll item, so the scroll extent and snap points are the tree's without it, but it still scrolls with its siblings;
- paint: it stays in the tree, where it was. It keeps the place in paint order (4.4) a box that stays would have, and draws at its kept frames under its parent's transform, so it moves when its parent moves. What the exit keys (opacity, transform) draws as it plays, and an opacity below 1 makes it a stacking context as for any box;
- input: it is not hit (4.5), takes no focus, and is not in the semantic tree, as a box that is not there;
- the end: when the exit ends, the box is dropped.

### 4.7 `visibility: hidden`

`visibility` (61109) is CSS's: an element at `visibility: hidden` keeps its place in layout, since layout never reads the key, but it is not drawn, not hit and not read. A box draws none of its own paints, a shape or a text draws nothing, interaction hit testing and the host's visible geometry pass it, and its semantics leave the reading order, with focus. Retained geometry still counts it, as it counts a box under `display: none`. Unlike `display: none`, the element keeps updating, laying out and advancing while hidden, so it shows again where it would be.

It inherits, as CSS's does. An element's value is its own record's, and an element with no record (a shape, a plain group, a text without a participant record) takes its parent's; the root is visible. So a child whose record says visible shows under a hidden parent. A record that does not write the key reads 0, visible, so the compiler writes every element's computed value on its record, as CSS computes it, and keys every box that inherits a keyed value ([UNIV-7883](https://universe.basis.dev/issue/UNIV-7883)). In the reading order a hidden node is not read but its visible children are, under the hidden node's parent, as a screen reader reads a visible child of a hidden element.

`Drawable::is_hidden` is the one answer to whether a drawable is shown now: the draw list, hit testing, the host's geometry, the island's draw check and the reading order all ask it. The record resolves its value and its parent's into a propagated bit on each drawable under its element when it loads, when it is written (a setter, a binding, or a key), and when a batch of commands rebuilds the tree; the draw reads that bit without borrowing anything. A nested artboard or a list under a hidden element is hidden as a drawable, so its content is not drawn, hit or read. `is_hidden` answers for one drawable; a walk through ancestors does not count an ancestor's `visibility: hidden`, since it does not hide a subtree: a hit on a visible child passes through its hidden parent (and reaches the parent's listener, as a click bubbles in a browser), focus passes it, and a hidden box goes on sizing its content. A listener's hit component asks its own resolved value, so a shape or a text run under a hidden box is not hit. A leaving element (4.6) is out of the tree whatever its visibility: nothing under it is read, even a child that sets itself visible.

A key on `visibility` always holds: `KeyFrameUint` interpolates only the keys upstream lists, so an animation keying 0, 1, 0 shows, hides and shows the element at those frames, never in between.

A box at `visibility: hidden` keeps its scope for what it holds, as CSS's `overflow` and `opacity` apply to an element's visible descendants whatever its own visibility. Its proxy still draws: it saves the box's clip and puts on the fade the box holds (4.4), with none of the box's own paints, and the box's own entry restores them. A box that fades as a picture draws one holding its content and none of its paints. The box keeps its paths up to date while hidden, so the clip follows it, and the host's geometry and a flight's clips count that clip. This is the only thing that tells a box at `visibility: hidden` apart from one hidden otherwise; hits, bounds, covering a flight and the reading order ask `is_hidden`. A visible descendant is hit only inside the clip, and drawn only inside it too.

The island's and semantic provider's ancestor walk still counts a hidden ancestor box as hiding a visible child, and a nested artboard or list at `visibility: hidden` is skipped whole, so a visible element inside it is not drawn ([UNIV-7298](https://universe.basis.dev/issue/UNIV-7298)). A scroller at `visibility: hidden` is not dragged through a visible child ([UNIV-7904](https://universe.basis.dev/issue/UNIV-7904)). Translated (Rive-made) layout boxes have no such field; keeping their place while hidden is parked as [UNIV-7881](https://universe.basis.dev/issue/UNIV-7881).

### 4.8 A pressable element

`pressable` (61110) makes an element take presses with no listener object. It is Nuxie's, with no CSS property behind it: the record of an element whose presses its host handles says 1. It is not keyable or bindable, unlike the record's other enums, and layout never reads it. A host writes it by a batch `Set`, never by a driver's direct write.

A state machine instance bound to the element's artboard derives a press group for each element whose record says pressable, with its tree part, and keeps it by its element when it follows a batch (docs/PORTING.md, "Building an instance's tree by command"). The group sits on the hit a pointer listener on the element would have, opaque as the compiler makes every press target, so a press reaches it, bubbles from it and is blocked by the rules of 4.5, and its hit is the listener's: a hidden element (4.7) is not hit, and a leaving one (4.6) takes no press. A pressable text input's group sits on the field's own hit. The machine reports, by the element's name as a command names it:

- a tap, when a primary press ends over the element as a tap: a press lifted elsewhere, or one a scroll took (4.5), is no tap. A pressable element nested in another reports its tap and then the outer one's, deepest first, as a listener's click bubbles;
- a screen reader's tap on the element's `SemanticData`, as the same tap. A disabled or hidden semantic node, on the element or above it, takes neither, as it takes a listener's press;
- for a pressable text input, a change with its whole text whenever an edit leaves the text other than it last reported, and a submit with its text on Return pressed with no modifier in a single-line field, which the submit claims.

A page with no state machine of its own routes its pointers, keys and text through an empty instance the engine binds to its artboard the first time its tree holds a pressable element, and from then on refuses a drop that would start an exit (4.6) as a machine's page does; a page whose tree never holds one makes none and takes its pointers as it always has. Files made in Rive carry no `pressable`, so nothing in them changes.

A pressable CSS box may also carry `pressBackgroundColor` (61111), `pressOpacity` (61112) and `pressScale` (61113) on its `LayoutCssStyle` record for its pressed look (`:active`). Each property is unset by default, and an unset property leaves that part of the draw unchanged. While the box's press group holds a primary pointer (the innermost pressable that took the press, until pointer up, cancel, exit, reset or a scroll taking the pointer), the box eases a held amount from 0 to 1 over 120 ms with `cubic-bezier(0.16, 1, 0.3, 1)` and back over 120 ms on release, regardless of Reduce Motion. Nothing is written to the element's own properties: `pressBackgroundColor` mixes in the engine's color-transition space with the box's background fill (or transparent when it has none), `pressOpacity` multiplies the box's fade through CSS group opacity, and `pressScale` multiplies the drawn scale about the box's center without changing layout. Static pages advance while any pressed look is easing and settle once it finishes.

## 5. Leaf measurement

A box with layout children lays them out. Its non-layout children do not take part in its layout; they draw where they are authored. A box without layout children measures its content. In CSS mode the compiler makes each `<img>`, `<svg>` or text run that must sit in flow among siblings its own box or participant. A picture participant whose host is an Image or Video is a CSS replaced element: an auto width in block flow keeps its natural width, even past its container, and absolute placement does not stretch an auto size between opposing insets. Flex items still stretch on the cross axis under the default alignment, with the other axis following their ratio. Authored sizes, minimums and maximums still apply. Text and Shape participants are not replaced; inline SVG is outside this rule. Translated participants keep their existing behavior.

**Where a CSS leaf puts its content.** A CSS box without layout children lays its measured content out as one anonymous item of its own display. Its Taffy node has one synthetic child with CSS's initial item properties: auto size, flex `0 1 auto`, and auto self alignment. That child measures the content, so the box keeps its intrinsic sizes and automatic minimum through it. An empty box, or content without a measurable natural size, gets no synthetic child. Text is measured content even though it reflows rather than having a fixed natural size.

Flex, grid and block alignment apply to that item, including block `align-content`. The runtime places content at the item's solved position, which already includes the box's border and padding, and gives text the item's size. A row flex leaf therefore keeps a short anonymous item at its intrinsic width: `text-align: center` has no extra width to centre within unless container alignment moves the item. Block, column flex and grid normally stretch its inline size. The compiler authors content at (0, 0); the runtime adds the item's position before each content object's own transform. An artboard's content starts at its top-left like any box's; its origin is only a pivot (2.1), so nothing steps back by it. Padding, border and alignment written at run time move the content at the next layout. During layout interpolation, the anonymous item interpolates its position and size with the box at the same factor. Retargeting carries the item endpoints through the same smoothing as the box. A leaf without an anonymous item falls back to the content-box origin. A translated box, and a CSS box with layout children, leave their content where it was authored, as Rive does.

| Content | Natural size | Does layout resize it? |
|---|---|---|
| Text | Translated text uses Rive's `Text::measure` and `Text::measure_layout`, unchanged. Text a CSS box lays out uses CSS line boxes: hhea ascent, descent and line gap are each scaled to the font size and rounded to whole points, regardless of USE_TYPO_METRICS. `normal` is their sum; an authored line height is used as given. Each run's box is that line height tall, with its baseline at ascent plus `floor((line-height - ascent - descent) / 2)` from the top, including negative leading. Each line is the union of its runs' boxes and the paragraph strut (the element's own font and line height), aligned on their shared baseline; the first baseline includes this leading too. Measurement, drawing, selection, carets and bounds use these same boxes. max-content is the unwrapped width; min-content is the longest word (the fit-content work already on main). In CSS mode these intrinsic sizes stay the same for Hidden, Clipped, Ellipsis, Fit and FitFontSize text; nowrap min-content is the whole unwrapped line. Only the box's own CSS overflow controls its zero automatic minimum and grid minimum contribution through Taffy's scroll-container rules. Translated text keeps its zero minimum for those text overflow modes | Yes, in both modes: layout gives text its inline size so it can reflow. In CSS mode the text is given the anonymous item's size and is placed at its solved position (above); translated boxes give their border box, as Rive does |
| Image, Video | In CSS mode, an Image's natural size is its asset's declared width and height when both are positive, before and after decode; without a declared size it uses decoded pixels. Drawing scales decoded pixels into that declared size. Video uses its declared size until a frame is known, then its frame size. One replaced-element sizing function handles definite, min-content, max-content and automatic-minimum queries. The natural ratio describes the content box; an authored aspect-ratio is preferred and describes the box selected by box-sizing. The resolver converts dimensions and limits into that ratio's box, transfers a definite axis to an auto axis, and resolves both auto axes with their minimums and maximums together before Taffy's leaf layout. Padding and border remain outside a natural ratio, including with border-box sizing | CSS mode: as content it keeps its natural size, past its box if the box is smaller, and its overflow counts towards a scroll container's range; as a direct or wrapped participant, it is a replaced element whose CSS sizes it and whose fit and position use its content box, inset by padding and border. Translated mode keeps upstream's decoded-pixel measurement and drawing |
| Shape (CSS mode) | the union of its paths' geometry at their authored sizes, through each path's transforms; an empty shape adds nothing. Like an `<svg width="24">`. Its minimum is the same size | No |
| Shape resized by layout (translated mode: a box's direct shape child, which Rive resizes to the box) | the box's paint: it gives a size only to a box that hugs it, through Rive's own measure (the path's authored size), and adds nothing to any other box's automatic minimum | Yes, as Rive does |
| Drawing group | the union of its content, each child placed by its local transform (a path's transform composed through any nodes inside its shape; images and joysticks about their origin, joysticks at their position). A child without a natural size of its own (a text inside the group) adds nothing | No |
| N-slice, joystick | its authored width and height | As today |
| Mounted artboard (a component-list item) or nested artboard | A list row with an artboard record, or a `NestedArtboardLayout` with both an artboard record and a host child record, is a CSS layout box: its content supplies its natural size and its item record supplies sizes, limits and margins (2.1). Other mounted or nested artboards use their artboard's own size, like an image: a box hugs to it, and on an axis where it has a definite size that size is its automatic minimum, clamped by a length maximum or by a percentage of a parent's definite length, with no minimum on a scroll-container axis | CSS hosted roots reflow to their CSS item size. A `NestedArtboardLeaf` keeps its fit and alignment; in a CSS sizing box it fits to the physical content-box dimensions, independent of the anonymous item's size. In a leaf box the content placement is already applied, so the fit starts at local (0, 0). With layout children, content is not moved and the fit starts at the content box's border-and-padding origin. Changes to these fitting bounds recompute the leaf's transform, even when the outer box and content placement stay fixed. A translated sizing box fits the leaf to its whole local bounds. Other cases keep existing sizing |
| Text input, scripted layout, artboard without an instance | zero | |

A CSS box's automatic minimum is the largest of its contents' own: content with a zero minimum (the rows above that say so) adds nothing, and the rest still count. A translated box keeps a zero automatic minimum when any of its measured content has none, as today.

A CSS picture box with a single Image or Video participant filling both axes is itself a replaced element. The box owns the authored CSS, paint and clip; the participant fills its content box and applies Rive's fit. Both a wrapper and a direct picture participant use the same sizing function. Min-content and max-content both transfer a definite opposite size through the preferred ratio. In Chrome, a natural 480 by 270 picture with height 540 in a 600-wide flex row remains 960 by 540 under the automatic minimum; min-width: 0 permits it to shrink to 600 by 540. This supersedes round 5's cap of the minimum at the untransferred natural size, on both axes. Pictures fit and draw inside their content box for direct participants and wrappers alike. The Taffy fork measures a replaced wrapper before laying out its filling child. A container around child layout boxes keeps ordinary container sizing. During a flex ContentSize query, the requested main axis excludes its own min and max so Taffy starts from an unclamped flex base; opposite-axis bounds still affect ratio transfer. Taffy applies main-axis bounds when resolving the hypothetical and final item sizes. Two natural 100 by 100 pictures with flex: 1 1 auto in a 600-point row share 300 each even if the first has min-width: 200px; a column follows the same rule. The Chrome table includes both axes, maximums, and flex: 0 1 auto.

Picture layout mode is recorded once on the Component base, including Shape groups and Video's embedded Image. After dirty attachment has resolved every parent and attached every CSS record, initialization finds each picture's nearest box or participant context. This reads record presence before style appliers register, so clean callback order does not affect the result. Measurement, drawing, bounds, hit testing and scale calculation read the cache without looking up an owning box or participant. Attachment work and fitted geometry updates complete after the enclosing arena or runtime-artboard receiver borrows end. Later attachment debug-asserts the same mode and never walks descendants. A participant without layout data returns before collecting any host work. Hosted artboard roots keep their own record's mode through list recycling and nested replacement; fresh copies build fresh caches during initialization. Box propagation still carries its mode where it decides which content can resize and how Text is laid out; size control no longer passes a separate mode argument.

The [Chrome sizing table](../crates/nuxie-runtime/tests/fixtures/css_picture_sizing_chrome.json) records border-box rectangles measured with getBoundingClientRect on the [local oracle page](../crates/nuxie-runtime/tests/fixtures/css_picture_sizing.html), with a rule named per case. It covers natural sizes and constraints, authored ratios and box sizing, padding and borders, flex stretch and shrink, intrinsic keywords and a declared size larger than its decode. Regenerate it offline from the repository root with `python3 crates/nuxie-runtime/tests/fixtures/regenerate_css_picture_sizing.py --chrome /path/to/chrome`. Without --chrome, the script uses CHROME or an installed headless Chrome. It loads only the local page and embedded raster PNGs, reads the measured rectangles and browser version, and writes the JSON. The layout tests allow 0.02 pixels for Chrome's 1/64-pixel quantization.

A CSS Video participant shares Image's natural-size measurement. Its decoded frame supplies the natural size once known. Before that, the size comes from the VideoAsset's inherited `DrawableAsset.width` (208) and `height` (207) fields; the compiler writes 300 by 150, Chrome's default object size, when it does not know a frame size.

A frame-size change invalidates the CSS participant and its owning layout box directly. The next solve measures the current dimensions, including when the box has layout children; no style pass or measured-content comparison is needed to refresh a stored ratio.

**The update-pass check stays.** It keeps these natural sizes current. The component graph's update loop queues the measured host of each member that recomputes:

- a local transform (Transform dirt);
- a path or its vertices (Path and Vertices dirt);
- an n-slice (NSlicer dirt).

Joysticks (size, origin, position) and images (origin, new decoded image) hand themselves to the same queue.

At the end of each update step, each queued host's natural size is compared with the size its box last measured (within 16 ULPs). A change marks the box, which lays out one frame later.

Only a box that measures content is checked:

- in CSS mode, a leaf box;
- in translated mode, a box that hugs, or any leaf box but an artboard.

A shape that layout resizes as paint is never measured, so it needs no check. Layout's own write-back never registers, because the natural size is the authored one, kept on the generated bases of parametric paths, n-slices and joysticks.

### 5.1 CSS text processing

`TextStyleCssText` is a child of each participating `TextStylePaint`. The compiler writes the inherited values on each style. Both properties are bindable uint8 values, default to 0 and do not animate:

| CSS | Key | Values |
|---|---|---|
| `text-transform` | 61104 `textTransform` | 0 none, 1 uppercase, 2 lowercase, 3 capitalize |
| `white-space` | 61105 `whiteSpace` | 0 normal, 1 pre, 2 pre-wrap (unsupported, behaves as normal), 3 pre-line, 4 nowrap |

Only text owned by a CSS box uses these records. Runs without a record keep their source unchanged. `TextInput` keeps its editable value unchanged. The runtime derives one display string after reading authored and bound values, before shaping or modifiers. Full Unicode default case mapping can expand characters, including `ß` to `SS`; language tailoring is unavailable until the element carries a language. `capitalize` puts a word's first lowercase letter into full default Unicode titlecase (`ǳ` to `ǲ`, `ß` to `Ss`), preserving uppercase and titlecase initials. Capitalization and whitespace state cross run boundaries. Normal and nowrap collapse spaces, tabs and segment breaks; pre-line collapses spaces and tabs but keeps segment breaks; pre preserves spaces and segment breaks. The pre-wrap value is not supported yet and behaves as normal, collapsing spaces, tabs and segment breaks while allowing lines to wrap. CRLF and CR normalize to LF. Preserved tabs are shaped as spaces and given one fixed advance of eight space widths in the tab's font and size. They do not align to tab stops yet. They draw no glyph and keep their source boundary. Wrapping remains on Rive's `Text.wrap` (683), set by the compiler. Paragraph-edge collapsible spaces are removed while building the display, and soft-line edge spaces are excluded from each broken line before measuring, aligning and drawing it. Preserved spaces are never trimmed by this pass.

One source-to-display code-point boundary table covers expansions and removed whitespace. Run offsets, lengths and modifier ranges use display indices. Regular-text selection ranges, hit offsets, copied source text, and host caret, hit and selection rectangle queries use source indices (the host methods retain their UTF-8 byte offset API). Hits within an expanded character compare the pointer with source-boundary caret geometry, so rounding to an intermediate display offset does not move the hit threshold. Boundaries removed by collapsing resolve to the end of the collapsed source span. Record writes, style changes and bound value changes dirty the shape and layout. A text without a CSS owner or without any participating record follows the translated path unchanged.

## 6. What the compiler stops writing

As far as the runtime is concerned, a CSS file carries no compile-time layout result. The runtime ignores, or no longer needs:

- `LayoutComponent` width, height and fractional sizes on a CSS box, and any size the compiler worked out for a box;
- separate paint shapes for backgrounds, borders and shadows, their parametric path sizes, and the extra boxes that made them follow (border centreline, padding clip, one per shadow);
- the Responsive Border and Responsive Gradient scripts, and gradient ends in points for box backgrounds (`BoxGradient` replaces them);
- dash runs worked out from a box's perimeter (dashed borders are refused in step 1);
- wrapper insets worked out at compile time;
- scroll extents and content sizes for a `ScrollConstraint`, which come from Taffy's scrollable area;
- text box sizes estimated from a box (layout sizes the text).

What it does write: the record as authored (section 1), the Rive-native paint in 4.1 with our additions in 4.2, and Rive's objects for everything that is not layout or box paint (text, images, shapes as content, animations, state machines, data binding).
