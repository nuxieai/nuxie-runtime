//! Text field looks and texts through the C edge, on pages written by hand
//! here, each field shaped as the compiler shapes an `input`: a box holding
//! a placeholder holder (a text, its style, its fill and its runs) and a
//! `words` box holding the field (its focus, its style with a `wght` axis,
//! its text drawable with a solid fill, its selection and its caret), with
//! the semantic record on the box.
//!
//! Oracle: each fixture's records. Every expected value below is one the
//! fixture writes: the field's text, font size, letter spacing, weight,
//! font asset index, colors, alignment, limit and flags, and the
//! placeholder's runs and color.
use super::*;
use nuxie::page_player::command_buffer::encode_commands;
use nuxie::page_player::{Command, CommandValue, ObjectRef};
use nuxie_schema::definition_by_name;
use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::rc::Rc;

/// One property value as the file writes it.
#[derive(Clone, Copy)]
enum V {
    U(u64),
    F(f32),
    S(&'static str),
    C(u32),
    B(&'static [u8]),
}

fn var(b: &mut Vec<u8>, mut n: u64) {
    while n >= 128 {
        b.push((n as u8 & 127) | 128);
        n >>= 7;
    }
    b.push(n as u8);
}

/// The key of `kind`'s property `name`, its own or an ancestor's.
fn key(kind: &str, name: &str) -> u16 {
    let definition = definition_by_name(kind).unwrap_or_else(|| panic!("type {kind}"));
    std::iter::once(definition.name)
        .chain(definition.ancestors.iter().copied())
        .filter_map(definition_by_name)
        .flat_map(|definition| definition.properties)
        .find(|property| property.name == name)
        .unwrap_or_else(|| panic!("{kind}.{name}"))
        .key
        .int
}

/// One object of `kind` with `props`, then its terminator.
fn obj(b: &mut Vec<u8>, kind: &str, props: &[(&str, V)]) {
    let kind_key = definition_by_name(kind)
        .unwrap_or_else(|| panic!("type {kind}"))
        .type_key
        .int;
    var(b, kind_key.into());
    for (name, value) in props {
        var(b, key(kind, name).into());
        match value {
            V::U(n) => var(b, *n),
            V::F(v) => b.extend(v.to_le_bytes()),
            V::S(s) => {
                var(b, s.len() as u64);
                b.extend(s.as_bytes());
            }
            V::C(c) => b.extend(c.to_le_bytes()),
            V::B(bytes) => {
                var(b, bytes.len() as u64);
                b.extend(*bytes);
            }
        }
    }
    var(b, 0);
}

const FONT: &[u8] = include_bytes!("../../../fixtures/fonts/roboto-input.ttf");

/// The page's file-global artboard id: the Backboard is record 0 and the
/// two fonts, each an asset and its contents, are records 1 to 4, in a
/// file with no view model.
const PAGE_GLOBAL_ID: u32 = 5;

/// The field's text paint, the placeholder's (the same gray at a third of
/// its strength) and the selection's.
const INK: u32 = 0xff1d_1d1f;
const HINT: u32 = 0x551d_1d1f;
const SELECTION: u32 = 0x331d_1d1f;

/// A field as a fixture writes it.
#[derive(Clone, Copy)]
struct Spec {
    text: &'static str,
    /// Whether it has a placeholder: "Your " and "name", in two runs.
    placeholder: bool,
    /// Its style's `wght`, when it sets one.
    weight: Option<f32>,
    /// The index of its font in the file's assets, when it names one.
    font: Option<u64>,
    obscured: bool,
    /// Whether its semantic record is disabled, as the compiler marks a
    /// disabled `input`.
    disabled: bool,
    /// Its FocusData's flags: 7 can focus, be touched and be reached in
    /// order; 6 cannot focus.
    focus_flags: u64,
    /// Whether its style's font is bound to the view model's `font`, which
    /// names the file's first font.
    font_bound: bool,
    /// The most characters it takes; 0 is no limit.
    max_characters: u64,
}

/// "Ada" in the second font at 17 points, spaced 0.5, weight 600,
/// centered, at most 20 characters, with its placeholder.
const AT_REST: Spec = Spec {
    text: "Ada",
    placeholder: true,
    weight: Some(600.0),
    font: Some(1),
    obscured: false,
    disabled: false,
    focus_flags: 7,
    font_bound: false,
    max_characters: 20,
};

fn size(width: f32, height: f32) -> Vec<(&'static str, V)> {
    use V::*;
    vec![
        ("widthKind", U(1)),
        ("width", F(width)),
        ("heightKind", U(1)),
        ("height", F(height)),
    ]
}

/// Absolute, at (`left`, `top`) in its containing block.
fn at(left: f32, top: f32, width: f32, height: f32) -> Vec<(&'static str, V)> {
    use V::*;
    let mut css = vec![
        ("position", U(2)),
        ("insetLeftKind", U(1)),
        ("insetLeft", F(left)),
        ("insetTopKind", U(1)),
        ("insetTop", F(top)),
    ];
    css.extend(size(width, height));
    css
}

/// One artboard's objects, its local ids counted as they are written.
struct Board {
    b: Vec<u8>,
    count: usize,
    style_base: usize,
    styled: Vec<usize>,
    ids: Vec<(&'static str, usize)>,
}

impl Board {
    fn add(&mut self, kind: &str, props: &[(&str, V)]) -> usize {
        obj(&mut self.b, kind, props);
        self.count += 1;
        self.count - 1
    }

    fn named(&mut self, name: &'static str, kind: &str, props: &[(&str, V)]) -> usize {
        let id = self.add(kind, props);
        self.ids.push((name, id));
        id
    }

    fn next_style(&mut self, owner: usize) -> u64 {
        self.styled.push(owner);
        (self.style_base + self.styled.len() - 1) as u64
    }

    /// A CSS box under `parent`: a LayoutComponent and its record.
    fn boxed(&mut self, name: &'static str, parent: usize, css: Vec<(&'static str, V)>) -> usize {
        use V::*;
        let id = self.count;
        let style = self.next_style(id);
        self.named(
            name,
            "LayoutComponent",
            &[
                ("name", S(name)),
                ("parentId", U(parent as u64)),
                ("styleId", U(style)),
            ],
        );
        let mut record = vec![("parentId", U(id as u64))];
        record.extend(css);
        self.add("LayoutCssStyle", &record);
        id
    }

    /// A solid fill of `color` under `parent`; the color is named `name`.
    fn fill(&mut self, name: &'static str, parent: usize, color: u32) {
        use V::*;
        let fill = self.add("Fill", &[("parentId", U(parent as u64))]);
        self.named(
            name,
            "SolidColor",
            &[("parentId", U(fill as u64)), ("colorValue", C(color))],
        );
    }

    /// A field as `spec` writes it, under `parent`, its box at (16, 100).
    fn field(&mut self, parent: usize, spec: Spec) {
        use V::*;
        let font = spec.font.map(|index| ("fontAssetId", U(index)));
        let field = self.boxed("Field", parent, at(16.0, 100.0, 200.0, 44.0));
        let mut record = vec![
            ("parentId", U(field as u64)),
            // A text field, which can be disabled.
            ("role", U(6)),
            ("traitFlags", U(1 << 5)),
        ];
        if spec.disabled {
            record.push(("stateFlags", U(1 << 6)));
        }
        self.add("SemanticData", &record);
        if spec.placeholder {
            let holder = self.boxed("Placeholder", field, at(0.0, 0.0, 200.0, 44.0));
            let hint = self.named("Hint", "Text", &[("parentId", U(holder as u64))]);
            let mut paint = vec![("parentId", U(hint as u64)), ("fontSize", F(17.0))];
            paint.extend(font);
            let style = self.add("TextStylePaint", &paint);
            self.fill("Hint color", style, HINT);
            for words in ["Your ", "name"] {
                self.add(
                    "TextValueRun",
                    &[
                        ("parentId", U(hint as u64)),
                        ("styleId", U(style as u64)),
                        ("text", S(words)),
                    ],
                );
            }
        }
        let words = self.boxed("Words", field, size(200.0, 44.0));
        let input = self.named(
            "Input",
            "TextInput",
            &[
                ("name", S("Input")),
                ("parentId", U(words as u64)),
                ("text", S(spec.text)),
                ("multiline", U(0)),
                ("maxCharacters", U(spec.max_characters)),
                ("alignValue", U(2)),
                ("obscured", U(u64::from(spec.obscured))),
            ],
        );
        self.add(
            "FocusData",
            &[
                ("parentId", U(input as u64)),
                ("focusFlags", U(spec.focus_flags)),
            ],
        );
        let mut paint = vec![
            ("parentId", U(input as u64)),
            ("fontSize", F(17.0)),
            ("letterSpacing", F(0.5)),
        ];
        paint.extend(font);
        let style = self.named("Input style", "TextStylePaint", &paint);
        if spec.font_bound {
            // The style's font, bound to property 0 of view model 0. A
            // binding is not one of the artboard's objects and takes no id.
            obj(
                &mut self.b,
                "DataBindContext",
                &[
                    (
                        "propertyKey",
                        U(u64::from(key("TextStylePaint", "fontAssetId"))),
                    ),
                    ("sourcePathIds", B(&[0, 0])),
                ],
            );
        }
        if let Some(weight) = spec.weight {
            self.named(
                "Weight",
                "TextStyleAxis",
                &[
                    ("parentId", U(style as u64)),
                    ("tag", U(u64::from(u32::from_be_bytes(*b"wght")))),
                    ("axisValue", F(weight)),
                ],
            );
        }
        let text = self.add("TextInputText", &[("parentId", U(input as u64))]);
        self.fill("Input color", text, INK);
        let selection = self.add("TextInputSelection", &[("parentId", U(input as u64))]);
        self.fill("Selection color", selection, SELECTION);
        let caret = self.add("TextInputCursor", &[("parentId", U(input as u64))]);
        self.fill("Caret color", caret, INK);
    }
}

/// What an artboard holds.
enum Holds {
    /// A field.
    Field(Spec),
    /// A keyed list, "Cards", whose rows are the artboard at this index.
    Rows(u64),
    /// A use of the artboard at this index, "Used", 400 by 200, then a
    /// keyed list of it, "Cards".
    UsedAndRows(u64),
    /// Nothing but its own record.
    Nothing,
}

/// One artboard: its name, its size and what it holds.
struct Artboard {
    name: &'static str,
    size: (f32, f32),
    holds: Holds,
}

/// Whether `artboard` holds a field whose font is bound.
fn binds_font(artboard: &Artboard) -> bool {
    matches!(artboard.holds, Holds::Field(spec) if spec.font_bound)
}

fn board(artboard: &Artboard, style_base: usize) -> Board {
    use V::*;
    let mut board = Board {
        b: Vec::new(),
        count: 0,
        style_base,
        styled: Vec::new(),
        ids: Vec::new(),
    };
    let style = board.next_style(0);
    let mut record = vec![
        ("name", S(artboard.name)),
        ("width", F(artboard.size.0)),
        ("height", F(artboard.size.1)),
        ("styleId", U(style)),
        ("clip", U(0)),
    ];
    if binds_font(artboard) {
        record.push(("viewModelId", U(0)));
    }
    board.add("Artboard", &record);
    board.add("LayoutCssStyle", &[("parentId", U(0))]);
    match artboard.holds {
        Holds::Field(spec) => board.field(0, spec),
        Holds::Rows(rows) => {
            board.named(
                "Cards",
                "ArtboardComponentList",
                &[
                    ("name", S("Cards")),
                    ("parentId", U(0)),
                    ("rowArtboardId", U(rows)),
                ],
            );
        }
        Holds::UsedAndRows(card) => {
            let used = board.named(
                "Used",
                "NestedArtboardLayout",
                &[
                    ("name", S("Used")),
                    ("parentId", U(0)),
                    ("artboardId", U(card)),
                ],
            );
            let mut record = vec![("parentId", U(used as u64))];
            record.extend(size(400.0, 200.0));
            board.add("LayoutCssStyle", &record);
            board.named(
                "Cards",
                "ArtboardComponentList",
                &[
                    ("name", S("Cards")),
                    ("parentId", U(0)),
                    ("rowArtboardId", U(card)),
                ],
            );
        }
        Holds::Nothing => {}
    }
    board
}

/// A file of two fonts and `artboards`, the first with a state machine,
/// and the local ids of each artboard's named objects.
fn file(artboards: &[Artboard]) -> (Vec<u8>, Vec<Vec<(&'static str, usize)>>) {
    let mut b = b"RIVE".to_vec();
    for n in [7, 3, 0, 0] {
        var(&mut b, n);
    }
    obj(&mut b, "Backboard", &[]);
    for asset in 0..2 {
        obj(&mut b, "FontAsset", &[("assetId", V::U(asset))]);
        obj(&mut b, "FileAssetContents", &[("bytes", V::B(FONT))]);
    }
    if artboards.iter().any(binds_font) {
        // A view model whose `font` names the file's first font.
        obj(&mut b, "ViewModel", &[("name", V::S("Field"))]);
        obj(
            &mut b,
            "ViewModelPropertyAssetFont",
            &[("name", V::S("font"))],
        );
        obj(&mut b, "ViewModelInstance", &[("viewModelId", V::U(0))]);
        obj(
            &mut b,
            "ViewModelInstanceAssetFont",
            &[("viewModelPropertyId", V::U(0)), ("propertyValue", V::U(0))],
        );
    }
    let mut ids = Vec::new();
    for (index, artboard) in artboards.iter().enumerate() {
        // The styles follow every other object; count those first.
        let objects = board(artboard, 0).count;
        let mut written = board(artboard, objects);
        for owner in written.styled.clone() {
            written.add("LayoutComponentStyle", &[("parentId", V::U(owner as u64))]);
        }
        b.extend(written.b);
        if index == 0 {
            // A state machine with one empty layer, so the player takes
            // focus, and a text listener on the field, so typing reaches
            // it: a field takes text only when a text listener opts it in.
            obj(&mut b, "StateMachine", &[("name", V::S("machine"))]);
            if let Some(&(_, input)) = written.ids.iter().find(|(name, _)| *name == "Input") {
                obj(
                    &mut b,
                    "StateMachineListenerSingle",
                    &[
                        ("targetId", V::U(input as u64)),
                        ("listenerTypeValue", V::U(8)),
                    ],
                );
            }
            obj(&mut b, "StateMachineLayer", &[("name", V::S("layer"))]);
            for state in ["EntryState", "AnyState", "ExitState"] {
                obj(&mut b, state, &[]);
            }
        }
        ids.push(written.ids);
    }
    (b, ids)
}

fn page(spec: Spec) -> Artboard {
    Artboard {
        name: "Page",
        size: (400.0, 600.0),
        holds: Holds::Field(spec),
    }
}

fn sized<T>() -> u32 {
    std::mem::size_of::<T>() as u32
}

fn bytes(key: &'static str) -> NuxByteView {
    NuxByteView {
        data: key.as_ptr(),
        len: key.len(),
    }
}

/// An object to name, owning the path and row keys that name it.
struct Object {
    local_id: usize,
    /// The id a batch gave the object, which names it in place of
    /// `local_id` when set.
    created: Option<u64>,
    path: Vec<NuxScenePathSegment>,
    keys: Vec<NuxSceneRowKey>,
}

impl Object {
    /// An object of the player's own artboard.
    fn root(local_id: usize) -> Self {
        Self {
            local_id,
            created: None,
            path: Vec::new(),
            keys: Vec::new(),
        }
    }

    /// An object of the artboard the page's object `host` uses.
    fn nested(host: usize, local_id: usize) -> Self {
        Self {
            path: vec![NuxScenePathSegment {
                artboard_global_id: PAGE_GLOBAL_ID,
                local_id: host,
            }],
            ..Self::root(local_id)
        }
    }

    /// The object a batch created with `id`, in the instance this one's
    /// path and rows lead to.
    fn created(self, id: u64) -> Self {
        Self {
            created: Some(id),
            ..self
        }
    }

    /// An object of the row `key` of the page's list `list`.
    fn in_row(list: usize, key: &'static str, local_id: usize) -> Self {
        Self {
            local_id,
            created: None,
            path: vec![NuxScenePathSegment {
                artboard_global_id: PAGE_GLOBAL_ID,
                local_id: list,
            }],
            keys: vec![NuxSceneRowKey {
                artboard_global_id: PAGE_GLOBAL_ID,
                host_local_id: list,
                key: bytes(key),
            }],
        }
    }

    fn raw(&self) -> NuxSceneObject {
        NuxSceneObject {
            struct_size: sized::<NuxSceneObject>(),
            local_id: self.local_id,
            path: if self.path.is_empty() {
                ptr::null()
            } else {
                self.path.as_ptr()
            },
            path_len: self.path.len(),
            row_keys: if self.keys.is_empty() {
                ptr::null()
            } else {
                self.keys.as_ptr()
            },
            row_key_count: self.keys.len(),
            object_kind: if self.created.is_some() {
                NUX_SCENE_COMMAND_OBJECT_ID
            } else {
                NUX_SCENE_COMMAND_OBJECT_LOADED
            },
            created_id: self.created.unwrap_or(0),
        }
    }
}

/// A record naming `field` and, when given, `placeholder`.
fn record(field: &Object, placeholder: Option<&Object>) -> NuxTextFieldObjects {
    NuxTextFieldObjects {
        struct_size: sized::<NuxTextFieldObjects>(),
        field: field.raw(),
        has_placeholder: u32::from(placeholder.is_some()),
        placeholder: placeholder.map_or_else(|| Object::root(0).raw(), Object::raw),
    }
}

/// One write a driver makes in the next step's first round.
type Write = Box<dyn FnOnce(*mut NuxSceneWriter) -> NuxStatus>;

/// What a driver does in the next step's first round: rows it mounts in
/// the list, then writes.
#[derive(Default)]
struct Drive {
    list: Cell<usize>,
    mount: RefCell<Vec<&'static str>>,
    writes: RefCell<Vec<Write>>,
}

unsafe extern "C" fn drive(
    context: *mut c_void,
    round: *const NuxPlayerDriverRound,
    writer: *mut NuxSceneWriter,
) -> NuxStatus {
    let drive = unsafe { &*context.cast::<Drive>() };
    if unsafe { (*round).index } != 0 {
        return NuxStatus::Ok;
    }
    let list = Object::root(drive.list.get()).raw();
    for key in drive.mount.take() {
        let status =
            unsafe { nux_scene_writer_mount_row(writer, &list, bytes(key), ptr::null_mut()) };
        if status != NuxStatus::Ok {
            return status;
        }
    }
    for write in drive.writes.take() {
        let status = write(writer);
        if status != NuxStatus::Ok {
            return status;
        }
    }
    NuxStatus::Ok
}

/// `object`'s text written as `text`.
fn write_text(object: Object, text: &'static str) -> Write {
    Box::new(move |writer: *mut NuxSceneWriter| unsafe {
        nux_scene_writer_set_text(
            writer,
            &object.raw(),
            key("TextInput", "text"),
            NuxStringView {
                data: text.as_ptr().cast(),
                len: text.len(),
            },
            ptr::null_mut(),
        )
    })
}

/// `object`'s number property `key` written as `value`.
fn write_number(object: Object, key: u16, value: f32) -> Write {
    Box::new(move |writer: *mut NuxSceneWriter| unsafe {
        nux_scene_writer_set_number(writer, &object.raw(), key, value, ptr::null_mut())
    })
}

/// `object`'s color written as `value`.
fn write_color(object: Object, value: u32) -> Write {
    Box::new(move |writer: *mut NuxSceneWriter| unsafe {
        nux_scene_writer_set_color(
            writer,
            &object.raw(),
            key("SolidColor", "colorValue"),
            value,
            ptr::null_mut(),
        )
    })
}

/// The default player on artboard 0 of a file, with a driver.
struct Played {
    file: *mut NuxFile,
    instance: *mut NuxArtboardInstance,
    /// The view model bound to the page, when a field's font is bound.
    model: *mut NuxViewModelInstance,
    player: *mut NuxPlayer,
    drive: Box<Drive>,
    ids: Vec<Vec<(&'static str, usize)>>,
}

impl Played {
    fn new(artboards: &[Artboard]) -> Self {
        let (bytes, ids) = file(artboards);
        let mut file = ptr::null_mut();
        let mut instance = ptr::null_mut();
        let mut model = ptr::null_mut();
        let mut player = ptr::null_mut();
        let driving = Box::new(Drive::default());
        unsafe {
            assert_eq!(
                nux_file_import(
                    bytes.as_ptr(),
                    bytes.len(),
                    &NuxRenderCallbacks::default(),
                    &mut file
                ),
                NuxStatus::Ok
            );
            assert_eq!(
                nux_artboard_instance_new(file, 0, &mut instance),
                NuxStatus::Ok
            );
            if artboards.iter().any(binds_font) {
                assert_eq!(
                    nux_view_model_instance_new_default(instance, &mut model),
                    NuxStatus::Ok
                );
                assert_eq!(
                    nux_artboard_instance_bind_view_model(instance, model),
                    NuxStatus::Ok
                );
            }
            assert_eq!(nux_player_new_default(instance, &mut player), NuxStatus::Ok);
            let driver = NuxPlayerDriver {
                struct_size: sized::<NuxPlayerDriver>(),
                context: (&raw const *driving).cast_mut().cast(),
                drive: Some(drive),
                release: None,
            };
            assert_eq!(nux_player_driver_set(player, &driver), NuxStatus::Ok);
        }
        Self {
            file,
            instance,
            model,
            player,
            drive: driving,
            ids,
        }
    }

    /// The local id of the object `name` in artboard `index`.
    fn id(&self, index: usize, name: &str) -> usize {
        self.ids[index]
            .iter()
            .find(|(item, _)| *item == name)
            .unwrap_or_else(|| panic!("no object {name}"))
            .1
    }

    /// The object `name` of the page.
    fn object(&self, name: &str) -> Object {
        Object::root(self.id(0, name))
    }

    /// Writes the next step's driver makes.
    fn write(&self, write: Write) {
        self.drive.writes.borrow_mut().push(write);
    }

    /// Steps until the scene settles, presenting each, and returns the last.
    fn settle(&self) -> Step {
        for _ in 0..4 {
            self.step(&[]).present(self.player);
        }
        self.step(&[])
    }

    fn step(&self, focus: &[NuxPlayerFocusInput]) -> Step {
        let step = NuxPlayerStep {
            elapsed_seconds: 1.0 / 60.0,
            focus_inputs: if focus.is_empty() {
                ptr::null()
            } else {
                focus.as_ptr()
            },
            focus_input_count: focus.len(),
            ..NuxPlayerStep::default()
        };
        let mut result = ptr::null_mut();
        assert_eq!(
            unsafe { nux_player_step(self.player, &step, &mut result) },
            NuxStatus::Ok
        );
        Step(result)
    }

    fn read(
        &self,
        step: &Step,
        fields: &[NuxTextFieldObjects],
    ) -> Result<Vec<NuxTextFieldLook>, NuxStatus> {
        let mut out = vec![
            NuxTextFieldLook {
                struct_size: sized::<NuxTextFieldLook>(),
                ..Default::default()
            };
            fields.len()
        ];
        let status = unsafe {
            nux_player_text_fields(
                self.player,
                step.0,
                fields.as_ptr(),
                fields.len(),
                out.as_mut_ptr(),
            )
        };
        if status == NuxStatus::Ok {
            Ok(out)
        } else {
            Err(status)
        }
    }

    /// The page's field's look, with its placeholder when it has one.
    fn look(&self, step: &Step) -> NuxTextFieldLook {
        let field = self.object("Input");
        let hint = self.ids[0]
            .iter()
            .any(|(name, _)| *name == "Hint")
            .then(|| self.object("Hint"));
        self.read(step, &[record(&field, hint.as_ref())])
            .unwrap_or_else(|status| panic!("the field: {status:?}"))[0]
    }

    /// `object`'s text, copied through a buffer of exactly its length.
    fn copy(&self, step: &Step, object: &Object) -> Result<String, NuxStatus> {
        let raw = object.raw();
        let mut length = 0;
        let status = unsafe {
            nux_player_scene_text_copy(self.player, step.0, &raw, ptr::null_mut(), 0, &mut length)
        };
        if status != NuxStatus::Ok {
            return Err(status);
        }
        let mut buffer = vec![0u8; length];
        let status = unsafe {
            nux_player_scene_text_copy(
                self.player,
                step.0,
                &raw,
                buffer.as_mut_ptr(),
                buffer.len(),
                &mut length,
            )
        };
        if status != NuxStatus::Ok {
            return Err(status);
        }
        assert_eq!(length, buffer.len());
        Ok(String::from_utf8(buffer).expect("UTF-8"))
    }
}

impl Drop for Played {
    fn drop(&mut self) {
        unsafe {
            assert_eq!(nux_player_free(self.player), NuxStatus::Ok);
            if !self.model.is_null() {
                assert_eq!(nux_view_model_instance_free(self.model), NuxStatus::Ok);
            }
            assert_eq!(nux_artboard_instance_free(self.instance), NuxStatus::Ok);
            assert_eq!(nux_file_free(self.file), NuxStatus::Ok);
        }
    }
}

struct Step(*mut NuxPlayerStepResult);

impl Step {
    fn present(&self, player: *mut NuxPlayer) {
        unsafe {
            assert_eq!(
                nux_player_acknowledge_presented(player, self.revision()),
                NuxStatus::Ok
            );
        }
    }

    fn revision(&self) -> u64 {
        let mut scheduling = NuxPlayerSchedulingInfo {
            struct_size: sized::<NuxPlayerSchedulingInfo>(),
            ..Default::default()
        };
        assert_eq!(
            unsafe { nux_player_step_result_scheduling(self.0, &mut scheduling) },
            NuxStatus::Ok
        );
        scheduling.render_revision
    }
}

impl Drop for Step {
    fn drop(&mut self) {
        assert_eq!(
            unsafe { nux_player_step_result_free(self.0) },
            NuxStatus::Ok
        );
    }
}

/// The field at rest reads what the fixture writes: "Ada", 3 bytes, in
/// font 1 of the two at 17 points, spaced 0.5, weight 600, in INK,
/// centered (2), at most 20 characters, shown in the clear and enabled;
/// its placeholder "Your " + "name", 9 bytes, in HINT.
#[test]
fn a_field_at_rest_reads_its_look() {
    let scene = Played::new(&[page(AT_REST)]);
    let step = scene.settle();
    let look = scene.look(&step);
    assert_eq!(
        look,
        NuxTextFieldLook {
            struct_size: sized::<NuxTextFieldLook>(),
            render_revision: step.revision(),
            font_asset: 1,
            font_from_host: 0,
            font_size: 17.0,
            has_weight: 1,
            weight: 600.0,
            letter_spacing: 0.5,
            color: INK,
            has_placeholder: 1,
            placeholder_color: HINT,
            align: 2,
            obscured: 0,
            max_characters: 20,
            disabled: 0,
            value_length: 3,
            placeholder_length: 9,
        }
    );
    assert_eq!(
        scene.copy(&step, &scene.object("Input")).as_deref(),
        Ok("Ada")
    );
    assert_eq!(
        scene.copy(&step, &scene.object("Hint")).as_deref(),
        Ok("Your name")
    );
}

/// A field with no placeholder, no `wght` and no font reads none of them.
#[test]
fn a_field_without_a_placeholder_weight_or_font_reads_none() {
    let scene = Played::new(&[page(Spec {
        placeholder: false,
        weight: None,
        font: None,
        ..AT_REST
    })]);
    let step = scene.settle();
    let look = scene.look(&step);
    assert_eq!(look.has_placeholder, 0);
    assert_eq!(look.placeholder_color, 0);
    assert_eq!(look.placeholder_length, 0);
    assert_eq!(look.has_weight, 0);
    assert_eq!(look.weight, 0.0);
    assert_eq!(look.font_asset, u32::MAX);
    assert_eq!(look.font_from_host, 0);
    assert_eq!(look.font_size, 17.0);
    assert_eq!(look.value_length, 3);
}

/// After a step that writes the field's text, its text color, its font
/// size and its weight, the read gives each new value, and the step
/// before the writes is stale.
#[test]
fn the_read_follows_writes_to_the_scene() {
    let scene = Played::new(&[page(AT_REST)]);
    let before = scene.settle();
    assert_eq!(scene.look(&before).font_size, 17.0);
    scene.write(write_text(scene.object("Input"), "Grace"));
    scene.write(write_color(scene.object("Input color"), 0xff0a_84ff));
    scene.write(write_number(
        scene.object("Input style"),
        key("TextStyle", "fontSize"),
        21.0,
    ));
    scene.write(write_number(
        scene.object("Weight"),
        key("TextStyleAxis", "axisValue"),
        700.0,
    ));
    let step = scene.settle();
    let field = scene.object("Input");
    assert_eq!(
        scene.read(&before, &[record(&field, None)]),
        Err(NuxStatus::HandleMismatch)
    );
    let look = scene.look(&step);
    assert_eq!(look.render_revision, step.revision());
    assert_eq!(look.value_length, 5);
    assert_eq!(look.color, 0xff0a_84ff);
    assert_eq!(look.font_size, 21.0);
    assert_eq!((look.has_weight, look.weight), (1, 700.0));
    assert_eq!(scene.copy(&step, &field).as_deref(), Ok("Grace"));
}

/// `typed` typed through the engine's own input into the page's field,
/// which starts empty and takes focus first. The scene, settled after.
fn typed_into_empty(typed: &str) -> (Played, Step) {
    let scene = Played::new(&[page(Spec {
        text: "",
        ..AT_REST
    })]);
    scene.settle().present(scene.player);
    let focus = |kind| NuxPlayerFocusInput {
        kind,
        ..NuxPlayerFocusInput::default()
    };
    scene
        .step(&[focus(NUX_PLAYER_FOCUS_KIND_NEXT)])
        .present(scene.player);
    let mut state = NuxPlayerFocusState::default();
    assert_eq!(
        unsafe { nux_player_focus_state(scene.player, &mut state) },
        NuxStatus::Ok
    );
    assert_eq!(state.has_focus, 1, "the field takes focus");
    scene
        .step(&[NuxPlayerFocusInput {
            text: NuxStringView {
                data: typed.as_ptr().cast(),
                len: typed.len(),
            },
            ..focus(NUX_PLAYER_FOCUS_KIND_TEXT)
        }])
        .present(scene.player);
    let step = scene.settle();
    (scene, step)
}

/// Text typed through the engine's own input into an empty field is its
/// value after the step.
#[test]
fn typed_text_reads_as_the_value() {
    let (scene, step) = typed_into_empty("Bob");
    assert_eq!(scene.look(&step).value_length, 3);
    assert_eq!(
        scene.copy(&step, &scene.object("Input")).as_deref(),
        Ok("Bob")
    );
}

/// The field is in CSS content, so its `maxCharacters` of 20 counts UTF-16
/// code units, as the web's `maxlength` does: twelve emoji are 24, and it
/// keeps ten.
#[test]
fn a_css_field_counts_an_emoji_as_two() {
    let (scene, step) = typed_into_empty(&"\u{1F600}".repeat(12));
    assert_eq!(scene.look(&step).max_characters, 20);
    assert_eq!(
        scene.copy(&step, &scene.object("Input")).as_deref(),
        Ok("\u{1F600}".repeat(10).as_str())
    );
}

/// A font binding's choice is the font that draws, and the read names it:
/// the file's first font, though the style names the second. A font the
/// host gives through the binding has no index in the file's assets, and
/// the read says so.
#[test]
fn a_bound_font_reads_as_the_font_that_draws() {
    use nuxie::runtime::{
        text::font_hb::HbFont,
        viewmodel::{
            viewmodel_instance::ViewModelInstance,
            viewmodel_instance_asset_font::ViewModelInstanceAssetFont,
        },
    };
    let scene = Played::new(&[page(Spec {
        font_bound: true,
        ..AT_REST
    })]);
    let step = scene.settle();
    let look = scene.look(&step);
    assert_eq!((look.font_asset, look.font_from_host), (0, 0));
    drop(step);

    // The C API sets no font in a view model; a host on the Rust API does,
    // as this does.
    let font = HbFont::decode(FONT).expect("the fixture's font");
    unsafe { &*scene.model }
        .instance
        .native_handle()
        .with_downcast::<ViewModelInstance, _>(|model| model.property_value_named("font"))
        .flatten()
        .expect("the view model's font")
        .with_downcast_mut::<ViewModelInstanceAssetFont, _>(|font_value| {
            font_value.set_value(Some(font))
        })
        .expect("a font value");
    let step = scene.settle();
    let look = scene.look(&step);
    assert_eq!((look.font_asset, look.font_from_host), (u32::MAX, 1));
}

/// A field that hides its text reads obscured, and the copy gives the
/// text in the clear.
#[test]
fn a_password_reads_obscured_and_copies_its_text() {
    let scene = Played::new(&[page(Spec {
        text: "s3cret",
        obscured: true,
        ..AT_REST
    })]);
    let step = scene.settle();
    let look = scene.look(&step);
    assert_eq!(look.obscured, 1);
    assert_eq!(look.value_length, 6);
    assert_eq!(
        scene.copy(&step, &scene.object("Input")).as_deref(),
        Ok("s3cret")
    );
}

/// A field marked disabled as the compiler marks a disabled `input` (its
/// semantic record disabled, its FocusData unable to focus) reads
/// disabled. A FocusData unable to focus with no disabled mark reads
/// enabled.
#[test]
fn disabled_comes_from_the_semantic_record_not_the_focus() {
    let marked = Played::new(&[page(Spec {
        disabled: true,
        focus_flags: 6,
        ..AT_REST
    })]);
    let step = marked.settle();
    assert_eq!(marked.look(&step).disabled, 1);

    let unfocusable = Played::new(&[page(Spec {
        focus_flags: 6,
        ..AT_REST
    })]);
    let step = unfocusable.settle();
    assert_eq!(unfocusable.look(&step).disabled, 0);
}

/// The copy asks for its length with a null buffer, refuses a short
/// buffer without copying and copies into an exact one; a text copies
/// its runs joined; a box is refused; a step before a change is stale.
#[test]
fn the_copy_keeps_its_contract() {
    let scene = Played::new(&[page(AT_REST)]);
    let step = scene.settle();
    let field = scene.object("Input").raw();
    let copy = |step: &Step, object: &NuxSceneObject, buffer: &mut [u8], length: &mut usize| unsafe {
        nux_player_scene_text_copy(
            scene.player,
            step.0,
            object,
            if buffer.is_empty() {
                ptr::null_mut()
            } else {
                buffer.as_mut_ptr()
            },
            buffer.len(),
            length,
        )
    };

    let mut length = 7;
    assert_eq!(copy(&step, &field, &mut [], &mut length), NuxStatus::Ok);
    assert_eq!(length, 3);

    let mut short = [b'x'; 2];
    let mut length = 0;
    assert_eq!(
        copy(&step, &field, &mut short, &mut length),
        NuxStatus::LimitExceeded
    );
    assert_eq!(short, [b'x'; 2], "nothing is copied");
    assert_eq!(length, 3);

    let mut exact = [0u8; 3];
    assert_eq!(copy(&step, &field, &mut exact, &mut length), NuxStatus::Ok);
    assert_eq!(&exact, b"Ada");
    assert_eq!(length, 3);

    assert_eq!(
        scene.copy(&step, &scene.object("Hint")).as_deref(),
        Ok("Your name")
    );
    assert_eq!(
        scene.copy(&step, &scene.object("Field")),
        Err(NuxStatus::InvalidArgument)
    );
    assert_eq!(
        scene.copy(&step, &Object::root(9_999)),
        Err(NuxStatus::NotFound)
    );

    scene.write(write_text(scene.object("Input"), "Ann"));
    let after = scene.settle();
    assert_eq!(
        copy(&step, &field, &mut exact, &mut length),
        NuxStatus::HandleMismatch
    );
    assert_eq!(length, 0);
    assert_eq!(
        scene.copy(&after, &scene.object("Input")).as_deref(),
        Ok("Ann")
    );
}

/// The same field in two keyed rows reads each row's own text: row b's
/// is written "Bea", row a's stays "Ada".
#[test]
fn each_row_reads_its_own_field() {
    let scene = Played::new(&[
        Artboard {
            name: "Page",
            size: (400.0, 600.0),
            holds: Holds::Rows(1),
        },
        Artboard {
            name: "Card",
            size: (400.0, 200.0),
            holds: Holds::Field(AT_REST),
        },
    ]);
    let list = scene.id(0, "Cards");
    scene.drive.list.set(list);
    scene.drive.mount.replace(vec!["a", "b"]);
    scene.settle().present(scene.player);
    let (input, hint) = (scene.id(1, "Input"), scene.id(1, "Hint"));
    scene.write(write_text(Object::in_row(list, "b", input), "Bea"));
    let step = scene.settle();
    let row = |key| {
        (
            Object::in_row(list, key, input),
            Object::in_row(list, key, hint),
        )
    };
    let ((a, a_hint), (b, b_hint)) = (row("a"), row("b"));
    let looks = scene
        .read(
            &step,
            &[record(&a, Some(&a_hint)), record(&b, Some(&b_hint))],
        )
        .expect("both rows");
    assert_eq!(looks[0].value_length, 3);
    assert_eq!(looks[1].value_length, 3);
    assert_eq!(looks[0].placeholder_length, 9);
    assert_eq!(scene.copy(&step, &a).as_deref(), Ok("Ada"));
    assert_eq!(scene.copy(&step, &b).as_deref(), Ok("Bea"));
}

/// The read's contract: a stale step, a record of the wrong size, a box
/// as a field or as a placeholder, a placeholder flag that is not 0 or 1,
/// a missing object, no fields, and a batch with one bad field, which
/// writes nothing.
#[test]
fn the_read_keeps_its_contract() {
    let scene = Played::new(&[page(AT_REST)]);
    let step = scene.settle();
    let (field, hint, field_box) = (
        scene.object("Input"),
        scene.object("Hint"),
        scene.object("Field"),
    );
    let missing = Object::root(9_999);
    let good = record(&field, Some(&hint));
    let sentinel = NuxTextFieldLook {
        struct_size: sized::<NuxTextFieldLook>(),
        font_size: 7.0,
        ..Default::default()
    };
    let read = |step: &Step, fields: &[NuxTextFieldObjects], out: &mut [NuxTextFieldLook]| unsafe {
        nux_player_text_fields(
            scene.player,
            step.0,
            fields.as_ptr(),
            fields.len(),
            out.as_mut_ptr(),
        )
    };

    assert_eq!(read(&step, &[], &mut []), NuxStatus::Ok, "count 0");
    let mut out = [sentinel];
    assert_eq!(
        read(&step, &[record(&field_box, None)], &mut out),
        NuxStatus::InvalidArgument,
        "a box as the field"
    );
    assert_eq!(
        read(&step, &[record(&field, Some(&field_box))], &mut out),
        NuxStatus::InvalidArgument,
        "a box as the placeholder"
    );
    assert_eq!(
        read(
            &step,
            &[NuxTextFieldObjects {
                has_placeholder: 2,
                ..good
            }],
            &mut out
        ),
        NuxStatus::InvalidArgument,
        "a placeholder flag of 2"
    );
    assert_eq!(
        read(&step, &[record(&missing, None)], &mut out),
        NuxStatus::NotFound
    );
    assert_eq!(
        read(&step, &[record(&field, Some(&missing))], &mut out),
        NuxStatus::NotFound
    );
    assert_eq!(out, [sentinel]);

    // A record is as long as the scene objects it holds make it, so a
    // record of another size is refused; a look below the first size it had
    // is refused.
    let short = NuxTextFieldObjects {
        struct_size: sized::<NuxTextFieldObjects>() - 8,
        ..good
    };
    let long = NuxTextFieldObjects {
        struct_size: sized::<NuxTextFieldObjects>() + 8,
        ..good
    };
    for fields in [short, long] {
        assert_eq!(
            read(&step, &[fields], &mut out),
            NuxStatus::InvalidStructSize
        );
    }
    let mut odd = [NuxTextFieldLook {
        struct_size: 8,
        ..sentinel
    }];
    assert_eq!(read(&step, &[good], &mut odd), NuxStatus::InvalidStructSize);
    assert_eq!(odd[0].font_size, 7.0);
    assert_eq!(out, [sentinel]);

    let mut out = [sentinel; 3];
    assert_eq!(
        read(&step, &[good, record(&field_box, None), good], &mut out),
        NuxStatus::InvalidArgument
    );
    assert_eq!(out, [sentinel; 3], "one bad field writes nothing");
    assert_eq!(read(&step, &[good, good], &mut out[..2]), NuxStatus::Ok);
    assert_eq!(out[0], out[1]);
    assert_eq!(out[0].value_length, 3);

    scene.write(write_text(scene.object("Input"), "Ann"));
    let _after = scene.settle();
    let mut out = [sentinel];
    assert_eq!(read(&step, &[good], &mut out), NuxStatus::HandleMismatch);
    assert_eq!(out, [sentinel]);
}

/// `NuxSceneObject` as a host built before it could name a created object
/// lays it out: it ends after `row_key_count`.
#[repr(C)]
#[derive(Clone, Copy)]
struct RowsSceneObject {
    struct_size: u32,
    local_id: usize,
    path: *const NuxScenePathSegment,
    path_len: usize,
    row_keys: *const NuxSceneRowKey,
    row_key_count: usize,
}

/// `NuxTextFieldObjects` as the same host lays it out, around the
/// `NuxSceneObject` it knew.
#[repr(C)]
#[derive(Clone, Copy)]
struct RowsTextFieldObjects {
    struct_size: u32,
    field: RowsSceneObject,
    has_placeholder: u32,
    placeholder: RowsSceneObject,
}

impl From<NuxTextFieldObjects> for RowsTextFieldObjects {
    fn from(record: NuxTextFieldObjects) -> Self {
        let older = |object: NuxSceneObject| RowsSceneObject {
            struct_size: sized::<RowsSceneObject>(),
            local_id: object.local_id,
            path: object.path,
            path_len: object.path_len,
            row_keys: object.row_keys,
            row_key_count: object.row_key_count,
        };
        Self {
            struct_size: sized::<Self>(),
            field: older(record.field),
            has_placeholder: record.has_placeholder,
            placeholder: older(record.placeholder),
        }
    }
}

/// A host built before `NuxSceneObject` could name a created object hands
/// its fields as an array of the record it knew, around the scene object
/// it knew, which steps by that record's size. The read steps by it too,
/// finds each object where that record holds it, and reads the same looks
/// as from the current record. Every record must carry the first record's
/// size.
#[test]
fn a_host_built_before_created_ids_reads_fields_by_its_own_size() {
    let scene = Played::new(&[page(AT_REST)]);
    let step = scene.settle();
    let (field, hint) = (scene.object("Input"), scene.object("Hint"));
    let current = [record(&field, Some(&hint)), record(&field, None)];
    let older = current.map(RowsTextFieldObjects::from);
    let read = |fields: *const NuxTextFieldObjects, count: usize| {
        let mut out = vec![
            NuxTextFieldLook {
                struct_size: sized::<NuxTextFieldLook>(),
                ..Default::default()
            };
            count
        ];
        let status = unsafe {
            nux_player_text_fields(scene.player, step.0, fields, count, out.as_mut_ptr())
        };
        (status, out)
    };

    let (status, looks) = read(older.as_ptr().cast(), older.len());
    assert_eq!(status, NuxStatus::Ok);
    assert_eq!(
        (status, looks.clone()),
        read(current.as_ptr(), current.len())
    );
    assert_eq!(looks[0].has_placeholder, 1, "the placeholder is read");
    assert_eq!(looks[1].has_placeholder, 0);

    let mut mixed = older;
    mixed[1].struct_size = sized::<NuxTextFieldObjects>();
    assert_eq!(
        read(mixed.as_ptr().cast(), mixed.len()).0,
        NuxStatus::InvalidStructSize
    );
    let mut short = older;
    for record in &mut short {
        record.struct_size = 8;
    }
    assert_eq!(
        read(short.as_ptr().cast(), short.len()).0,
        NuxStatus::InvalidStructSize,
        "below the first size a record had"
    );

    // A host built after a field is appended to `NuxSceneObject` holds the
    // longer struct in its record, which moves every part after it: the
    // read finds them by the size the field gives. Its longer look is
    // written up to this runtime's, the tail left as the host's.
    let later = current.map(|record| LaterTextFieldObjects {
        struct_size: sized::<LaterTextFieldObjects>(),
        field: LaterSceneObject::from(record.field),
        has_placeholder: record.has_placeholder,
        placeholder: LaterSceneObject::from(record.placeholder),
    });
    let mut out = [LaterLook {
        look: NuxTextFieldLook {
            struct_size: sized::<LaterLook>(),
            ..Default::default()
        },
        appended: u64::MAX,
    }; 2];
    let status = unsafe {
        nux_player_text_fields(
            scene.player,
            step.0,
            later.as_ptr().cast(),
            later.len(),
            out.as_mut_ptr().cast(),
        )
    };
    assert_eq!(status, NuxStatus::Ok);
    for (later, look) in out.iter().zip(&looks) {
        assert_eq!(
            NuxTextFieldLook {
                struct_size: look.struct_size,
                ..later.look
            },
            *look
        );
        assert_eq!(later.appended, u64::MAX, "the tail is the host's");
    }
    // The read wrote this runtime's size into each look.
    out[0].look.struct_size = sized::<LaterLook>();
    out[1].look.struct_size = sized::<NuxTextFieldLook>();
    let status = unsafe {
        nux_player_text_fields(
            scene.player,
            step.0,
            later.as_ptr().cast(),
            later.len(),
            out.as_mut_ptr().cast(),
        )
    };
    assert_eq!(status, NuxStatus::InvalidStructSize, "mixed look sizes");
}

/// A record whose field gives a size that does not lay it out is refused
/// before anything in it is read: a size below the first one a scene
/// object had, one past the record, one that lays the record out longer
/// or shorter than it says, and a placeholder of another size than its
/// field.
#[test]
fn a_record_whose_field_lies_about_its_size_is_refused() {
    let scene = Played::new(&[page(AT_REST)]);
    let step = scene.settle();
    let good = record(&scene.object("Input"), Some(&scene.object("Hint")));
    let read = |record: NuxTextFieldObjects| {
        let mut out = [NuxTextFieldLook {
            struct_size: sized::<NuxTextFieldLook>(),
            font_size: 7.0,
            ..Default::default()
        }];
        let status =
            unsafe { nux_player_text_fields(scene.player, step.0, &record, 1, out.as_mut_ptr()) };
        if status != NuxStatus::Ok {
            assert_eq!(out[0].font_size, 7.0, "nothing is written");
        }
        status
    };
    let rows = sized::<RowsSceneObject>();
    let current = sized::<NuxSceneObject>();
    for size in [0, 8, rows, current - 4, current + 8, 4096, u32::MAX] {
        let mut lying = good;
        lying.field.struct_size = size;
        assert_eq!(read(lying), NuxStatus::InvalidStructSize, "field {size}");
    }
    for size in [0, rows, current + 8, u32::MAX] {
        let mut lying = good;
        lying.placeholder.struct_size = size;
        assert_eq!(
            read(lying),
            NuxStatus::InvalidStructSize,
            "placeholder {size}"
        );
    }
    let mut unread = good;
    unread.has_placeholder = 0;
    unread.placeholder.struct_size = 0;
    assert_eq!(
        read(unread),
        NuxStatus::Ok,
        "a placeholder not named is not read"
    );
}

/// The table of `NuxSceneObject`'s fields makes the whole struct, so a field
/// appended without a place in it fails here. The record layout the read
/// finds from a scene object's size puts each part where C puts it: around
/// the struct a host built before created ids knew, today's, and one with a
/// field appended.
#[test]
fn a_record_is_laid_out_as_c_lays_it_out() {
    use crate::player_driver::NUX_SCENE_OBJECT_FIELDS;
    use crate::text_fields::RecordLayout;
    use std::mem::{align_of, offset_of, size_of};
    let mut end: usize = 0;
    for field in NUX_SCENE_OBJECT_FIELDS {
        assert_eq!(field.offset, end.next_multiple_of(field.align), "{field:?}");
        end = field.offset + field.size;
    }
    let align = NUX_SCENE_OBJECT_FIELDS
        .iter()
        .map(|field| field.align)
        .max()
        .expect("fields");
    assert_eq!(align, align_of::<NuxSceneObject>());
    assert_eq!(end.next_multiple_of(align), size_of::<NuxSceneObject>());

    macro_rules! layout_of {
        ($record:ty, $object:ty) => {
            (
                RecordLayout::of(size_of::<$object>()),
                Some(RecordLayout {
                    field: offset_of!($record, field),
                    has_placeholder: offset_of!($record, has_placeholder),
                    placeholder: offset_of!($record, placeholder),
                    size: size_of::<$record>(),
                }),
            )
        };
    }
    for (derived, c) in [
        layout_of!(RowsTextFieldObjects, RowsSceneObject),
        layout_of!(NuxTextFieldObjects, NuxSceneObject),
        layout_of!(LaterTextFieldObjects, LaterSceneObject),
    ] {
        assert_eq!(derived, c);
    }
}

/// A record's layout comes from its size alone, before any byte of it is
/// read. For every record size up to four times the largest a target's
/// header gives, at most one place for its field gives a layout of that
/// size, on this target and on each kind of target a host builds for:
/// 64-bit, 32-bit with a u64 aligned to 8, and 32-bit with a u64 aligned to
/// 4. Each size a scene object has had in a header (its first size, with a
/// path, with row keys, and with a created id) gives a record whose size
/// finds that scene object, and every scene object size the layout takes is
/// found again from its record's size. No size has two layouts.
#[test]
fn a_record_s_layout_is_known_from_its_size_alone() {
    use crate::player_driver::{
        NUX_SCENE_OBJECT_FIELDS, NUX_SCENE_OBJECT_MIN_SIZE, SceneObjectFieldPlace,
    };
    use crate::text_fields::RecordLayout;
    use std::mem::size_of;

    // `NuxSceneObject`'s fields, each (size, align), laid out as C does.
    let lay_out = |shape: [(usize, usize); 8]| {
        let mut end: usize = 0;
        shape.map(|(size, align)| {
            let offset = end.next_multiple_of(align);
            end = offset + size;
            SceneObjectFieldPlace {
                offset,
                size,
                align,
            }
        })
    };
    let targets = [
        ("this target", NUX_SCENE_OBJECT_FIELDS),
        (
            "64-bit",
            lay_out([
                (4, 4),
                (8, 8),
                (8, 8),
                (8, 8),
                (8, 8),
                (8, 8),
                (8, 8),
                (4, 4),
            ]),
        ),
        (
            "32-bit, u64 aligned to 8",
            lay_out([
                (4, 4),
                (4, 4),
                (4, 4),
                (4, 4),
                (4, 4),
                (4, 4),
                (8, 8),
                (4, 4),
            ]),
        ),
        (
            "32-bit, u64 aligned to 4",
            lay_out([
                (4, 4),
                (4, 4),
                (4, 4),
                (4, 4),
                (4, 4),
                (4, 4),
                (8, 4),
                (4, 4),
            ]),
        ),
    ];
    let mut two_layouts = Vec::new();
    for (target, fields) in targets {
        let first_size = fields[1].offset + fields[1].size;
        if target == "this target" {
            assert_eq!(first_size, NUX_SCENE_OBJECT_MIN_SIZE);
        }
        let layouts = |size: usize| {
            RecordLayout::candidates_in(&fields, first_size, size).collect::<Vec<_>>()
        };
        // A header's scene object ends after its last field, at a whole
        // number of the largest alignment among its fields.
        let header_sizes = [1, 3, 5, 7].map(|last| {
            let align = fields[..=last].iter().map(|field| field.align).max();
            (fields[last].offset + fields[last].size).next_multiple_of(align.unwrap_or(1))
        });
        let mut largest = 0;
        for object_size in header_sizes {
            let layout = RecordLayout::of_in(&fields, first_size, object_size)
                .unwrap_or_else(|| panic!("{target}: a {object_size}-byte scene object"));
            assert_eq!(
                layouts(layout.size),
                [(layout, object_size)],
                "{target}: the record around a {object_size}-byte scene object"
            );
            largest = largest.max(layout.size);
        }
        for size in 0..=4 * largest {
            let found = layouts(size);
            if found.len() > 1 {
                two_layouts.push((target, size, found));
            }
        }
        for object_size in 0..=4 * largest {
            if let Some(layout) = RecordLayout::of_in(&fields, first_size, object_size) {
                assert!(
                    layouts(layout.size).contains(&(layout, object_size)),
                    "{target}: a {object_size}-byte scene object is found from its record"
                );
            }
        }
    }
    assert!(
        two_layouts.is_empty(),
        "sizes with two layouts: {two_layouts:?}"
    );
    let current = size_of::<NuxTextFieldObjects>();
    assert_eq!(
        RecordLayout::of_record(current),
        Some((
            RecordLayout::of(size_of::<NuxSceneObject>()).expect("layout"),
            size_of::<NuxSceneObject>()
        ))
    );
}

/// A host that fills its record field by field leaves the padding between
/// the fields as it found it. The read reads only fields, so whatever the
/// padding holds, the record reads the same.
#[test]
fn a_record_reads_the_same_whatever_its_padding_holds() {
    use crate::player_driver::NUX_SCENE_OBJECT_FIELDS;
    use std::mem::{offset_of, size_of};
    let scene = Played::new(&[page(AT_REST)]);
    let step = scene.settle();
    let good = record(&scene.object("Input"), Some(&scene.object("Hint")));
    let size = size_of::<NuxTextFieldObjects>();
    let mut in_a_field = vec![false; size];
    let mut cover = |start: usize, len: usize| in_a_field[start..start + len].fill(true);
    cover(0, size_of::<u32>());
    cover(
        offset_of!(NuxTextFieldObjects, has_placeholder),
        size_of::<u32>(),
    );
    for object in [
        offset_of!(NuxTextFieldObjects, field),
        offset_of!(NuxTextFieldObjects, placeholder),
    ] {
        for place in NUX_SCENE_OBJECT_FIELDS {
            cover(object + place.offset, place.size);
        }
    }
    let padding: Vec<usize> = (0..size).filter(|&at| !in_a_field[at]).collect();
    assert!(!padding.is_empty(), "the record has padding on this target");

    // Each padding byte takes its byte of `fill`, by its place in a u32, so
    // a u32 read from padding reads `fill` itself.
    let read = |fill: u32| {
        let mut buffer = vec![0_u64; size.div_ceil(size_of::<u64>())];
        let bytes = buffer.as_mut_ptr().cast::<u8>();
        unsafe { bytes.cast::<NuxTextFieldObjects>().write(good) };
        for &at in &padding {
            unsafe {
                bytes
                    .add(at)
                    .write(fill.to_le_bytes()[at % size_of::<u32>()])
            };
        }
        let mut out = [NuxTextFieldLook {
            struct_size: sized::<NuxTextFieldLook>(),
            ..Default::default()
        }];
        let status = unsafe {
            nux_player_text_fields(
                scene.player,
                step.0,
                buffer.as_ptr().cast(),
                1,
                out.as_mut_ptr(),
            )
        };
        (status, out[0])
    };
    let clean = read(0);
    assert_eq!(clean.0, NuxStatus::Ok);
    assert_eq!(clean.1.has_placeholder, 1, "the placeholder is read");
    for fill in [
        u32::MAX,
        sized::<NuxSceneObject>(),
        sized::<RowsSceneObject>(),
        sized::<LaterSceneObject>(),
        sized::<NuxTextFieldObjects>(),
        8,
        1,
        0x8000_0000,
    ] {
        assert_eq!(read(fill), clean, "padding filled with {fill:#x}");
    }
}

/// `LaterSceneObject` in a record laid out as the same host lays it out.
#[repr(C)]
#[derive(Clone, Copy)]
struct LaterTextFieldObjects {
    struct_size: u32,
    field: LaterSceneObject,
    has_placeholder: u32,
    placeholder: LaterSceneObject,
}

/// `NuxSceneObject` as a host built after a field is appended lays it out.
#[repr(C)]
#[derive(Clone, Copy)]
struct LaterSceneObject {
    object: NuxSceneObject,
    appended: u64,
}

impl From<NuxSceneObject> for LaterSceneObject {
    fn from(object: NuxSceneObject) -> Self {
        Self {
            object: NuxSceneObject {
                struct_size: sized::<Self>(),
                ..object
            },
            appended: u64::MAX,
        }
    }
}

/// `NuxTextFieldLook` as a host built after a field is appended lays it out.
#[repr(C)]
#[derive(Clone, Copy)]
struct LaterLook {
    look: NuxTextFieldLook,
    appended: u64,
}

// Objects a batch of commands created, named by the id the batch gave them
// (UNIV-7604).

/// The field with no placeholder, no weight, no font and no limit, which a
/// batch can make whole. A batch cannot set a limit: the registry names no
/// owner for TextInput's `maxCharacters` (489), so a `Set` of it is refused
/// as `PropertyNotOnKind`.
const PLAIN: Spec = Spec {
    placeholder: false,
    weight: None,
    font: None,
    max_characters: 0,
    ..AT_REST
};

fn type_key(name: &str) -> u16 {
    definition_by_name(name)
        .unwrap_or_else(|| panic!("type {name}"))
        .type_key
        .int
}

/// The commands that make, under the root of the instance they apply to,
/// the field `Board::field` writes for `PLAIN`, in the same order: the box
/// `id` (its style `id + 1`, its record `id + 2`, its semantic record
/// `id + 3`), the `words` box `id + 4` (style `id + 5`, record `id + 6`),
/// the input `id + 7`, its focus `id + 8`, its style `id + 9`, its text
/// `id + 10`, selection `id + 13` and caret `id + 16`, each of those three
/// with a fill and a color after it.
fn field_commands(id: u64) -> Vec<Command> {
    use CommandValue::{Bool, Color, Number, Text, Unsigned};
    let create = |made: u64, kind: &str, parent: u64, after: Option<u64>| Command::Create {
        id: made,
        kind: type_key(kind),
        parent: Some(ObjectRef::Id(parent)),
        after: after.map(ObjectRef::Id),
    };
    let set = |object: u64, kind: &str, name: &str, value: CommandValue| Command::Set {
        object: ObjectRef::Id(object),
        property: key(kind, name),
        value,
    };
    // A box `made` with its style `made + 1` and its record `made + 2`.
    let css_box = |made: u64, parent: Option<u64>, after: Option<u64>, css: Vec<(&str, V)>| {
        let mut commands = vec![
            Command::Create {
                id: made,
                kind: type_key("LayoutComponent"),
                parent: Some(parent.map_or(ObjectRef::Loaded(0), ObjectRef::Id)),
                after: after.map(ObjectRef::Id),
            },
            create(made + 1, "LayoutComponentStyle", made, None),
            set(
                made,
                "LayoutComponent",
                "styleId",
                CommandValue::Id(ObjectRef::Id(made + 1)),
            ),
            create(made + 2, "LayoutCssStyle", made, Some(made + 1)),
        ];
        for (name, value) in css {
            let value = match value {
                V::U(number) => Unsigned(u32::try_from(number).expect("a 32-bit value")),
                V::F(number) => Number(number),
                _ => panic!("{name}: a CSS record takes numbers"),
            };
            commands.push(set(made + 2, "LayoutCssStyle", name, value));
        }
        commands
    };
    let mut commands = css_box(id, None, None, at(16.0, 100.0, 200.0, 44.0));
    commands.extend([
        create(id + 3, "SemanticData", id, Some(id + 2)),
        set(id + 3, "SemanticData", "role", Unsigned(6)),
        set(id + 3, "SemanticData", "traitFlags", Unsigned(1 << 5)),
    ]);
    commands.extend(css_box(id + 4, Some(id), Some(id + 3), size(200.0, 44.0)));
    commands.extend([
        create(id + 7, "TextInput", id + 4, Some(id + 6)),
        set(id + 7, "TextInput", "text", Text(PLAIN.text.into())),
        set(id + 7, "TextInput", "multiline", Bool(false)),
        set(id + 7, "TextInput", "alignValue", Unsigned(2)),
        set(id + 7, "TextInput", "obscured", Bool(PLAIN.obscured)),
        create(id + 8, "FocusData", id + 7, None),
        set(id + 8, "FocusData", "focusFlags", Unsigned(7)),
        create(id + 9, "TextStylePaint", id + 7, Some(id + 8)),
        set(id + 9, "TextStylePaint", "fontSize", Number(17.0)),
        set(id + 9, "TextStylePaint", "letterSpacing", Number(0.5)),
    ]);
    let mut after = id + 9;
    for (part, kind, color) in [
        (id + 10, "TextInputText", INK),
        (id + 13, "TextInputSelection", SELECTION),
        (id + 16, "TextInputCursor", INK),
    ] {
        commands.extend([
            create(part, kind, id + 7, Some(after)),
            create(part + 1, "Fill", part, None),
            create(part + 2, "SolidColor", part + 1, None),
            set(part + 2, "SolidColor", "colorValue", Color(color)),
        ]);
        after = part;
    }
    commands
}

/// What a batch applied by `apply` answered: its status and its problem.
type Answers = Rc<RefCell<Vec<(NuxStatus, u32)>>>;

/// `commands` applied to the instance `target` names, the answer kept.
fn apply(target: Object, commands: &[Command], answers: &Answers) -> Write {
    let bytes = encode_commands(commands).expect("the batch encodes");
    let answers = answers.clone();
    Box::new(move |writer: *mut NuxSceneWriter| {
        let mut outcome = NuxSceneCommandOutcome {
            struct_size: sized::<NuxSceneCommandOutcome>(),
            refusal: u32::MAX,
            problem: 0,
            has_command_index: false,
            command_index: 0,
            has_byte_offset: false,
            byte_offset: 0,
            reason: NuxStringView::default(),
            revision: 0,
            rebuilt: false,
            created: ptr::null(),
            created_count: 0,
            dropped: ptr::null(),
            dropped_count: 0,
            moved: ptr::null(),
            moved_count: 0,
            played: ptr::null(),
            played_count: 0,
            ended: ptr::null(),
            ended_count: 0,
        };
        let status = unsafe {
            nux_scene_writer_apply_commands(
                writer,
                &target.raw(),
                bytes.as_ptr(),
                bytes.len(),
                &mut outcome,
            )
        };
        if status != NuxStatus::Ok {
            let reason = unsafe {
                std::slice::from_raw_parts(outcome.reason.data.cast::<u8>(), outcome.reason.len)
            };
            eprintln!(
                "refused at command {:?}: {}",
                outcome.has_command_index.then_some(outcome.command_index),
                String::from_utf8_lossy(reason)
            );
        }
        answers.borrow_mut().push((status, outcome.problem));
        NuxStatus::Ok
    })
}

/// What the four reads give for a field: its box's island frame, its
/// box's semantic node, its look and its text. The look's revision is left
/// out, since two players count their own, and so is the node's id, which
/// a capture gives each node in the order it first saw it.
#[derive(Debug, PartialEq)]
struct FieldReads {
    frame: NuxIslandFrame,
    /// The node's parent, place, role, flags, bounds and actions.
    node: (i32, u32, u32, u32, u32, [f32; 4], u32),
    look: NuxTextFieldLook,
    text: String,
}

impl Played {
    /// The island frame of `object`, with no clip buffer.
    fn island_frame(&self, step: &Step, object: &Object) -> Result<NuxIslandFrame, NuxStatus> {
        let mut frame = NuxIslandFrame {
            struct_size: sized::<NuxIslandFrame>(),
            ..Default::default()
        };
        let mut clips = 0;
        let status = unsafe {
            nux_player_island_frames(
                self.player,
                step.0,
                &object.raw(),
                1,
                &mut frame,
                ptr::null_mut(),
                0,
                &mut clips,
            )
        };
        (status == NuxStatus::Ok).then_some(frame).ok_or(status)
    }

    /// The semantic node `raw` owns in what the player last presented.
    fn node(&self, raw: &NuxSceneObject) -> Result<NuxSemanticNodeView, NuxStatus> {
        let mut snapshot = ptr::null_mut();
        assert_eq!(
            unsafe { nux_player_semantic_snapshot(self.player, &mut snapshot) },
            NuxStatus::Ok
        );
        let mut id = u32::MAX;
        let status =
            unsafe { nux_player_semantic_node_for_object(self.player, snapshot, raw, &mut id) };
        let mut info = NuxSemanticSnapshotInfo {
            struct_size: sized::<NuxSemanticSnapshotInfo>(),
            ..Default::default()
        };
        assert_eq!(
            unsafe { nux_semantic_snapshot_info(snapshot, &mut info) },
            NuxStatus::Ok
        );
        let node = (0..info.node_count)
            .map(|index| {
                let mut node = NuxSemanticNodeView {
                    struct_size: sized::<NuxSemanticNodeView>(),
                    ..Default::default()
                };
                assert_eq!(
                    unsafe { nux_semantic_snapshot_node(snapshot, index, &mut node) },
                    NuxStatus::Ok
                );
                node
            })
            .find(|node| node.id == id);
        assert_eq!(
            unsafe { nux_semantic_snapshot_free(snapshot) },
            NuxStatus::Ok
        );
        match status {
            NuxStatus::Ok => Ok(node.expect("the node is in the capture")),
            status => Err(status),
        }
    }

    /// The four reads of the field whose box is `field` and whose input is
    /// `input`, in the step the player last presented.
    fn field_reads(&self, step: &Step, field: &Object, input: &Object) -> FieldReads {
        let node = self.node(&field.raw()).expect("the field's node");
        let look = self
            .read(step, &[record(input, None)])
            .expect("the field's look")[0];
        FieldReads {
            frame: self.island_frame(step, field).expect("the field's frame"),
            node: (
                node.parent_id,
                node.sibling_index,
                node.role,
                node.state_flags,
                node.trait_flags,
                [node.min_x, node.min_y, node.max_x, node.max_y],
                node.actions,
            ),
            look: NuxTextFieldLook {
                render_revision: 0,
                ..look
            },
            text: self.copy(step, input).expect("the field's text"),
        }
    }

    /// Steps until the scene settles and presents the last step.
    fn presented(&self) -> Step {
        let step = self.settle();
        step.present(self.player);
        step
    }
}

/// A page with a used card and a keyed list of cards, the card holding
/// `card`; its list's row "a" mounted in the first step.
fn used_and_rows(card: Holds) -> Played {
    let scene = Played::new(&[
        Artboard {
            name: "Page",
            size: (400.0, 600.0),
            holds: Holds::UsedAndRows(1),
        },
        Artboard {
            name: "Card",
            size: (400.0, 200.0),
            holds: card,
        },
    ]);
    assert_eq!(
        unsafe { nux_player_enable_semantics(scene.player) },
        NuxStatus::Ok
    );
    scene.drive.list.set(scene.id(0, "Cards"));
    scene.drive.mount.replace(vec!["a"]);
    scene
}

/// A field a batch makes in a card, in the used card and in a keyed row,
/// read by the id the batch gave it, reads in all four reads (island
/// frames, text field looks, text copy and semantic node lookup) as the
/// same field loaded from the file reads by its local id. The used card's
/// ids are past `u32::MAX`. Dropped from the used card, a created field
/// names nothing: each read is NOT_FOUND. The mark keeps the dropped ids: a
/// batch that gives one again is refused. A caller whose `NuxSceneObject`
/// ends before the id still names a loaded object; one whose size ends
/// inside the id, or that names a kind of object there is not, is refused.
#[test]
fn a_created_field_reads_by_its_id_as_the_loaded_one_by_its_local_id() {
    let loaded = used_and_rows(Holds::Field(PLAIN));
    let created = used_and_rows(Holds::Nothing);
    let (used, cards) = (created.id(0, "Used"), created.id(0, "Cards"));
    let wide: u64 = (1 << 32) + 100;
    let answers = Answers::default();
    created.write(apply(
        Object::nested(used, 0),
        &field_commands(wide),
        &answers,
    ));
    created.write(apply(
        Object::in_row(cards, "a", 0),
        &field_commands(100),
        &answers,
    ));
    let made = created.presented();
    assert_eq!(*answers.borrow(), [(NuxStatus::Ok, 0); 2]);
    let step = loaded.presented();

    let (field, input) = (loaded.id(1, "Field"), loaded.id(1, "Input"));
    let in_used = (
        Object::nested(used, field),
        Object::nested(used, input),
        Object::nested(used, 0).created(wide),
        Object::nested(used, 0).created(wide + 7),
    );
    let in_row = (
        Object::in_row(cards, "a", field),
        Object::in_row(cards, "a", input),
        Object::in_row(cards, "a", 0).created(100),
        Object::in_row(cards, "a", 0).created(107),
    );
    for (field, input, made_field, made_input) in [&in_used, &in_row] {
        let file_s = loaded.field_reads(&step, field, input);
        assert_eq!(file_s.text, "Ada");
        assert_eq!(created.field_reads(&made, made_field, made_input), file_s);
    }

    // An older caller's struct ends before the id: it names the loaded
    // field by its local id, and reads as the whole struct does.
    let short = |object: &Object| NuxSceneObject {
        struct_size: u32::try_from(NUX_SCENE_OBJECT_ROWS_SIZE).unwrap(),
        ..object.raw()
    };
    // So does a whole struct whose kind is left 0.
    let zeroed = NuxSceneObject {
        object_kind: 0,
        ..in_row.0.raw()
    };
    for object in [short(&in_row.0), zeroed] {
        assert_eq!(
            loaded.node(&object).map(|node| node.id),
            loaded.node(&in_row.0.raw()).map(|node| node.id)
        );
    }
    let copy = |scene: &Played, step: &Step, raw: &NuxSceneObject| {
        let mut length = 0;
        unsafe {
            nux_player_scene_text_copy(scene.player, step.0, raw, ptr::null_mut(), 0, &mut length)
        }
    };
    assert_eq!(copy(&loaded, &step, &short(&in_row.1)), NuxStatus::Ok);
    let cut = NuxSceneObject {
        struct_size: u32::try_from(NUX_SCENE_OBJECT_ROWS_SIZE + 4).unwrap(),
        ..in_row.3.raw()
    };
    assert_eq!(
        copy(&created, &made, &cut),
        NuxStatus::InvalidStructSize,
        "a size that ends inside the id"
    );
    // A header's struct ends after its padding, so no header gives a size
    // that ends between the kind and the end of the struct.
    let kind_end = std::mem::offset_of!(NuxSceneObject, object_kind) + std::mem::size_of::<u32>();
    for size in kind_end..std::mem::size_of::<NuxSceneObject>() {
        let padded = NuxSceneObject {
            struct_size: u32::try_from(size).unwrap(),
            ..in_row.3.raw()
        };
        assert_eq!(
            copy(&created, &made, &padded),
            NuxStatus::InvalidStructSize,
            "size {size} ends inside the struct's trailing padding"
        );
    }
    let unknown = NuxSceneObject {
        object_kind: 3,
        ..in_row.3.raw()
    };
    assert_eq!(copy(&created, &made, &unknown), NuxStatus::InvalidArgument);
    drop((step, made));

    // Dropped, the used card's created field names nothing. The keyed
    // list's machine is bound to its row, so a drop there is refused (until
    // stage 2) and the row's field still reads.
    created.write(apply(
        Object::nested(used, 0),
        &[Command::Drop {
            element: ObjectRef::Id(wide),
            exit: None,
        }],
        &answers,
    ));
    created.write(apply(
        Object::in_row(cards, "a", 0),
        &[Command::Drop {
            element: ObjectRef::Id(100),
            exit: None,
        }],
        &answers,
    ));
    let after = created.presented();
    assert_eq!(
        created
            .island_frame(&after, &in_row.2)
            .map(|frame| frame.visible),
        Ok(1)
    );
    let (_, _, made_field, made_input) = &in_used;
    assert_eq!(
        created.island_frame(&after, made_field),
        Err(NuxStatus::NotFound)
    );
    assert_eq!(
        created.node(&made_field.raw()).map(|node| node.id),
        Err(NuxStatus::NotFound)
    );
    assert_eq!(
        created.read(&after, &[record(made_input, None)]),
        Err(NuxStatus::NotFound)
    );
    assert_eq!(created.copy(&after, made_input), Err(NuxStatus::NotFound));

    // The mark keeps the used card's last id: the same batch again is
    // refused.
    created.write(apply(
        Object::nested(used, 0),
        &field_commands(wide),
        &answers,
    ));
    drop(after);
    drop(created.presented());
    let code = |problem| nuxie::page_player::command_buffer::batch_problem_code(&problem);
    assert_eq!(
        answers.borrow()[2..],
        [
            (NuxStatus::Ok, 0),
            (
                NuxStatus::InvalidArgument,
                code(nuxie::page_player::BatchProblem::DropWhileStateMachineBound)
            ),
            (
                NuxStatus::InvalidArgument,
                code(nuxie::page_player::BatchProblem::IdNotAboveMark {
                    id: wide,
                    mark: wide + 18,
                })
            )
        ]
    );
}

/// The commands that make a one-second fade `id` at 60 fps, keying the
/// opacity of its slot 0 from 1 to 0: its keyed object `id + 1`, keyed
/// property `id + 2` and key frames `id + 3` and `id + 4`.
fn fade_commands(id: u64) -> Vec<Command> {
    use CommandValue::{Number, Unsigned};
    let part = |made: u64, kind: &str| Command::Create {
        id: made,
        kind: type_key(kind),
        parent: None,
        after: None,
    };
    let set = |object: u64, kind: &str, name: &str, value: CommandValue| Command::Set {
        object: ObjectRef::Id(object),
        property: key(kind, name),
        value,
    };
    let mut commands = vec![
        part(id, "LinearAnimation"),
        set(id, "LinearAnimation", "fps", Unsigned(60)),
        set(id, "LinearAnimation", "duration", Unsigned(60)),
        part(id + 1, "KeyedObject"),
        set(id + 1, "KeyedObject", "objectId", Unsigned(0)),
        part(id + 2, "KeyedProperty"),
        set(
            id + 2,
            "KeyedProperty",
            "propertyKey",
            Unsigned(key("WorldTransformComponent", "opacity").into()),
        ),
    ];
    for (at, frame, value) in [(id + 3, 0, 1.0), (id + 4, 60, 0.0)] {
        commands.extend([
            part(at, "KeyFrameDouble"),
            set(at, "KeyFrameDouble", "frame", Unsigned(frame)),
            set(at, "KeyFrameDouble", "interpolationType", Unsigned(1)),
            set(at, "KeyFrameDouble", "value", Number(value)),
        ]);
    }
    commands
}

/// A fade made in the instance `target` names and played as the exit of a
/// `Drop` of `element`, handed as values (`apply_commands_as_values`): a
/// buffer carries no exit until stage 3e.
fn fade_out(target: Object, fade: u64, element: ObjectRef) -> Write {
    let mut commands = fade_commands(fade);
    commands.push(Command::Drop {
        element,
        exit: Some((ObjectRef::Id(fade), vec![Some(element)])),
    });
    Box::new(move |writer: *mut NuxSceneWriter| {
        crate::player_driver::apply_commands_as_values(writer, &target.raw(), &commands)
            .expect("the box starts to leave");
        NuxStatus::Ok
    })
}

/// What a host reads of a field while its box leaves: its box's island
/// frame and semantic node, its input's look and its text.
#[derive(Debug, PartialEq)]
struct LeavingReads {
    frame: Result<NuxIslandFrame, NuxStatus>,
    node: Result<u32, NuxStatus>,
    look: Result<NuxTextFieldLook, NuxStatus>,
    text: Result<String, NuxStatus>,
}

impl Played {
    /// The reads of the field whose box is `field` and whose input is
    /// `input`, with the revisions a player counts for itself left out.
    fn leaving_reads(&self, step: &Step, field: &Object, input: &Object) -> LeavingReads {
        LeavingReads {
            frame: self.island_frame(step, field).map(|frame| NuxIslandFrame {
                render_revision: 0,
                ..frame
            }),
            node: self.node(&field.raw()).map(|node| node.role),
            look: self
                .read(step, &[record(input, None)])
                .map(|looks| NuxTextFieldLook {
                    render_revision: 0,
                    ..looks[0]
                }),
            text: self.copy(step, input),
        }
    }
}

/// A created box that leaves, and a field within it, answer a host as the
/// same loaded box leaving does, named by id as that one is by local id:
/// the box's island frame is the frame it is drawn at, held where it stood
/// when it began to leave, with its exit's opacity; the box has no semantic
/// node (NOT_FOUND), since a leaving box is out of the semantic tree; the
/// field within it keeps its look and its text, as it is still drawn.
#[test]
fn a_created_field_in_a_leaving_box_reads_as_a_loaded_one_leaving() {
    let loaded = used_and_rows(Holds::Field(PLAIN));
    let created = used_and_rows(Holds::Nothing);
    let used = created.id(0, "Used");
    let wide: u64 = (1 << 32) + 100;
    let answers = Answers::default();
    created.write(apply(
        Object::nested(used, 0),
        &field_commands(wide),
        &answers,
    ));
    let made = created.presented();
    assert_eq!(*answers.borrow(), [(NuxStatus::Ok, 0)]);
    let step = loaded.presented();
    let (field, input) = (loaded.id(1, "Field"), loaded.id(1, "Input"));
    let (file_field, file_input) = (Object::nested(used, field), Object::nested(used, input));
    let (made_field, made_input) = (
        Object::nested(used, 0).created(wide),
        Object::nested(used, 0).created(wide + 7),
    );
    let at_rest = loaded.leaving_reads(&step, &file_field, &file_input);
    assert_eq!(
        created.leaving_reads(&made, &made_field, &made_input),
        at_rest
    );
    drop((step, made));

    loaded.write(fade_out(
        Object::nested(used, 0),
        1000,
        ObjectRef::Loaded(u32::try_from(field).unwrap()),
    ));
    created.write(fade_out(
        Object::nested(used, 0),
        wide + 1000,
        ObjectRef::Id(wide),
    ));
    let (step, made) = (loaded.presented(), created.presented());
    let leaving = loaded.leaving_reads(&step, &file_field, &file_input);
    assert_eq!(
        created.leaving_reads(&made, &made_field, &made_input),
        leaving
    );
    let (frame, before) = (
        leaving.frame.expect("a leaving box has a frame"),
        at_rest.frame.expect("a box at rest has a frame"),
    );
    assert_eq!(
        (
            frame.frame_min_x,
            frame.frame_min_y,
            frame.frame_max_x,
            frame.frame_max_y
        ),
        (
            before.frame_min_x,
            before.frame_min_y,
            before.frame_max_x,
            before.frame_max_y
        ),
        "held where it stood"
    );
    assert!(
        frame.opacity < before.opacity,
        "faded: {} from {}",
        frame.opacity,
        before.opacity
    );
    assert_eq!(leaving.node, Err(NuxStatus::NotFound), "out of the tree");
    assert_eq!(leaving.look, at_rest.look, "the field keeps its look");
    assert_eq!(leaving.text, Ok("Ada".to_owned()));
}

/// A created box written `visibility: hidden`, and a field within it,
/// answer a host as the same loaded box hidden does, named by id as that
/// one is by local id, in each of the four reads.
#[test]
fn a_created_hidden_box_reads_as_a_loaded_one_hidden() {
    let loaded = used_and_rows(Holds::Field(PLAIN));
    let created = used_and_rows(Holds::Nothing);
    let used = created.id(0, "Used");
    let wide: u64 = (1 << 32) + 100;
    let answers = Answers::default();
    created.write(apply(
        Object::nested(used, 0),
        &field_commands(wide),
        &answers,
    ));
    drop(created.presented());
    let (field, input) = (loaded.id(1, "Field"), loaded.id(1, "Input"));
    let step = loaded.presented();
    let at_rest = loaded.leaving_reads(
        &step,
        &Object::nested(used, field),
        &Object::nested(used, input),
    );
    drop(step);
    let hide = |record: ObjectRef| {
        [Command::Set {
            object: record,
            property: key("LayoutCssStyle", "visibility"),
            value: CommandValue::Unsigned(1),
        }]
    };
    // The field's record follows its box in the file, and is the box's id
    // plus two in the batch.
    loaded.write(apply(
        Object::nested(used, 0),
        &hide(ObjectRef::Loaded(u32::try_from(field + 1).unwrap())),
        &answers,
    ));
    created.write(apply(
        Object::nested(used, 0),
        &hide(ObjectRef::Id(wide + 2)),
        &answers,
    ));
    let (step, made) = (loaded.presented(), created.presented());
    assert_eq!(*answers.borrow(), [(NuxStatus::Ok, 0); 3]);
    let hidden = loaded.leaving_reads(
        &step,
        &Object::nested(used, field),
        &Object::nested(used, input),
    );
    assert_eq!(
        created.leaving_reads(
            &made,
            &Object::nested(used, 0).created(wide),
            &Object::nested(used, 0).created(wide + 7),
        ),
        hidden
    );
    assert_ne!(hidden, at_rest, "hiding the box changes what a host reads");
}
