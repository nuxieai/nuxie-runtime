//! Our layer (UNIV-7604): `Artboard::rebuild_derived_lists` on loaded
//! content changes nothing, and the order list is what a rebuild walks.
use super::*;
use crate::mechanical_port::source::{
    component::ComponentOccurrenceHandle, generated::core_registry::CoreCapabilities,
    layer_mask::LayerMask,
};
use crate::{File, RuntimeFactoryHandle, RuntimeFileHandle};
use nuxie_render_api::{PersistentFactory, RecordingFactory};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};

/// A file's default artboard, instanced as a player would, drawn into a
/// recording.
struct Live {
    factory: PersistentFactory<RecordingFactory>,
    // Keeps the file's definitions alive while the instance plays.
    _file: RuntimeFileHandle,
    instance: RuntimeArtboardInstanceHandle,
    root: CoreHandle,
}

impl Live {
    fn load(bytes: &[u8]) -> Option<Self> {
        let mut factory = PersistentFactory::new(RecordingFactory::new());
        let file = File::import(
            bytes,
            RuntimeFactoryHandle::from_factory(&mut factory)?,
            None,
            None,
            None,
        )?;
        let instance = file.with_file(File::artboard_default)?;
        let root = instance.core_handle();
        Some(Self {
            factory,
            _file: file,
            instance,
            root,
        })
    }

    /// Advance by `seconds`, then draw one frame into a fresh recording.
    fn frame(&self, seconds: f32) -> String {
        self.instance.advance_default(seconds);
        self.factory.borrow_mut().clear();
        let mut renderer = self.factory.borrow().make_renderer();
        self.instance.draw(&mut renderer);
        self.factory
            .borrow()
            .canonical_recording()
            .stream()
            .to_owned()
    }

    fn rebuild(&self) {
        assert_eq!(Artboard::rebuild_derived_lists(&self.root), StatusCode::Ok);
    }

    fn seed_order(&self) {
        self.root
            .with_downcast_mut::<Artboard, _>(Artboard::seed_object_order)
            .expect("live artboard");
    }

    fn lists(&self) -> Lists {
        Lists::of(&self.root)
    }
}

/// What a rebuild derives, by table id, so two snapshots compare by value.
#[derive(Debug, PartialEq)]
pub(super) struct Lists {
    draw_list: Vec<String>,
    dependency_order: Vec<String>,
    // Per drawable: its table id and how many clipping shapes, layer masks
    // and masks it is a source of are registered on it.
    registrations: Vec<(u32, usize, usize, usize)>,
    // Per clipping shape and layer mask: its table id and how many source
    // shapes or source drawables it collected.
    sources: Vec<(u32, usize)>,
    // The lengths of the lists by kind: nested artboards, component lists,
    // hosts, joysticks, advancing components, data context consumers, draw
    // targets, clipping shapes and layer masks; and the bitmap cache.
    kinds: [usize; 9],
    bitmap_cache: Option<u32>,
    // Per component with dependents: its table id and its dependents in
    // order; a shape's path composer is listed as "composer of" the shape.
    dependents: Vec<(String, Vec<String>)>,
    // The boxes marked as a scroll constraint's or bar's interaction target.
    interaction_targets: Vec<u32>,
    // The components whose collapse is set.
    collapsed: Vec<u32>,
    // Per scroll constraint: its table id and the providers it registered
    // on; per layout box: its table id and the constraints registered on it.
    scroll_registrations: Vec<(u32, Vec<u32>)>,
    box_registrations: Vec<(u32, Vec<u32>)>,
    // The leaving boxes (UNIV-7710): a rebuild neither makes nor ends one.
    leaving: Vec<u32>,
}

impl Lists {
    pub(super) fn of(root: &CoreHandle) -> Self {
        root.with_downcast::<Artboard, _>(|artboard| {
            let ids: HashMap<CoreHandle, u32> = artboard
                .objects
                .iter()
                .enumerate()
                .filter_map(|(index, object)| object.clone().map(|object| (object, index as u32)))
                .collect();
            let id = |handle: &CoreHandle| ids.get(handle).copied().unwrap_or(u32::MAX);
            let draw_list = artboard
                .drawables
                .iter()
                .map(|drawable| match drawable {
                    RuntimeDrawableOccurrence::Authored(handle) => id(handle).to_string(),
                    RuntimeDrawableOccurrence::RuntimeProxy(proxy) => {
                        let owner = id(&proxy.borrow().owner_handle());
                        let end = if drawable.is_clip_start() {
                            " start"
                        } else if drawable.is_clip_end() {
                            " end"
                        } else {
                            ""
                        };
                        format!("proxy of {owner}{end}")
                    }
                })
                .collect();
            let dependency_order = artboard
                .dependency_order
                .iter()
                .map(|entry| match entry {
                    ComponentOccurrenceHandle::Authored(handle) => id(handle).to_string(),
                    ComponentOccurrenceHandle::PathComposer(_) => "composer".to_owned(),
                    ComponentOccurrenceHandle::TextVariationHelper(_) => "helper".to_owned(),
                })
                .collect();
            let mut registrations = Vec::new();
            let mut sources = Vec::new();
            let name = |entry: &ComponentOccurrenceHandle| match entry {
                ComponentOccurrenceHandle::Authored(handle) => id(handle).to_string(),
                ComponentOccurrenceHandle::PathComposer(_) => "composer".to_owned(),
                ComponentOccurrenceHandle::TextVariationHelper(_) => "helper".to_owned(),
            };
            let mut dependents = Vec::new();
            let mut interaction_targets = Vec::new();
            let mut collapsed = Vec::new();
            let mut scroll_registrations = Vec::new();
            let mut box_registrations = Vec::new();
            let mut leaving = Vec::new();
            if let Some(component) = CoreCapabilities::as_component(artboard) {
                if component.is_collapsed() {
                    collapsed.push(0);
                }
                dependents.push((
                    "0".to_owned(),
                    component.dependents().iter().map(name).collect(),
                ));
            }
            for (index, object) in artboard.objects.iter().enumerate() {
                let Some(object) = object else {
                    continue;
                };
                if object == root {
                    continue;
                }
                object.with(|object| {
                    if let Some(component) = object.as_component() {
                        if component.is_collapsed() {
                            collapsed.push(index as u32);
                        }
                        dependents.push((
                            index.to_string(),
                            component.dependents().iter().map(name).collect(),
                        ));
                    }
                    if let Some(shape) = object.as_shape() {
                        let composer = shape
                            .path_builder()
                            .with_component(|composer| {
                                composer.dependents().iter().map(name).collect()
                            })
                            .unwrap_or_default();
                        dependents.push((format!("composer of {index}"), composer));
                    }
                    if let Some(layout) = object.as_layout_component() {
                        let constraints = layout.layout_constraint_handles();
                        if !constraints.is_empty() {
                            box_registrations
                                .push((index as u32, constraints.iter().map(id).collect()));
                        }
                        if layout.is_leaving() {
                            leaving.push(index as u32);
                        }
                    }
                    if let Some(layout) = object.as_layout_component()
                        && layout.has_layout_flag(
                            crate::mechanical_port::source::layout_component::LayoutComponentFlags::InteractionTarget,
                        )
                    {
                        interaction_targets.push(index as u32);
                    }
                });
            }
            for (index, object) in artboard.objects.iter().enumerate() {
                let Some(object) = object else {
                    continue;
                };
                let index = index as u32;
                if object == root {
                    // The root is borrowed here: read it through the borrow.
                    if let Some(drawable) = CoreCapabilities::as_drawable(artboard) {
                        registrations.push((
                            index,
                            drawable.clipping_shapes().len(),
                            drawable.layer_masks().len(),
                            drawable.source_of_layer_masks().len(),
                        ));
                    }
                    continue;
                }
                object.with(|object| {
                    if let Some(drawable) = object.as_drawable() {
                        registrations.push((
                            index,
                            drawable.clipping_shapes().len(),
                            drawable.layer_masks().len(),
                            drawable.source_of_layer_masks().len(),
                        ));
                    }
                    if let Some(clip) = object.as_clipping_shape() {
                        sources.push((index, clip.shapes().len()));
                    }
                });
                object.with_downcast::<LayerMask, _>(|mask| {
                    sources.push((index, mask.source_drawables().len()));
                });
                object.with_downcast::<crate::mechanical_port::source::constraints::scrolling::scroll_constraint::ScrollConstraint, _>(
                    |scroll| {
                        scroll_registrations
                            .push((index, scroll.scroll_children().iter().map(id).collect()));
                    },
                );
            }
            Self {
                draw_list,
                dependency_order,
                registrations,
                sources,
                kinds: [
                    artboard.nested_artboards.size(),
                    artboard.component_lists.size(),
                    artboard.artboard_hosts.len(),
                    artboard.joysticks.size(),
                    artboard.advancing_components.len(),
                    artboard.host_data_context_consumers.len(),
                    artboard.draw_targets.size(),
                    artboard.clipping_shapes.size(),
                    artboard.layer_masks.size(),
                ],
                bitmap_cache: artboard.bitmap_cache.as_ref().map(id),
                dependents,
                interaction_targets,
                collapsed,
                scroll_registrations,
                box_registrations,
                leaving,
            }
        })
        .expect("live artboard")
    }

    fn clip_and_mask_registrations(&self) -> (usize, usize) {
        self.registrations
            .iter()
            .fold((0, 0), |(clips, masks), (_, clip, mask, source)| {
                (clips + clip, masks + mask + source)
            })
    }
}

/// Every `.riv` the tests can reach: the committed fixtures, and the
/// upstream checkout's test files when `RIVE_RUNTIME_DIR` names it. A file
/// whose bytes equal an earlier one's is listed once, so a file reached
/// through both roots counts once: a pool worker stages the upstream
/// checkout under the fixtures, and every host reads the same files.
pub(super) fn corpus() -> Vec<(PathBuf, Vec<u8>)> {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut seen = std::collections::HashSet::new();
    corpus_paths()
        .into_iter()
        .filter_map(|path| {
            let bytes = std::fs::read(&path).ok()?;
            let mut hasher = DefaultHasher::new();
            bytes.hash(&mut hasher);
            seen.insert(hasher.finish()).then_some((path, bytes))
        })
        .collect()
}

fn corpus_paths() -> Vec<PathBuf> {
    let mut roots = vec![
        Path::new(option_env!("BAZEL_CARGO_MANIFEST_DIR").unwrap_or(env!("CARGO_MANIFEST_DIR")))
            .join("../../fixtures"),
    ];
    // All of the checkout's `tests` (the unit test assets and the web
    // scripting fixtures), as a worker reaches through the fixtures.
    if let Some(upstream) = std::env::var_os("RIVE_RUNTIME_DIR") {
        roots.push(PathBuf::from(upstream).join("tests"));
    }
    let mut files = Vec::new();
    for root in roots {
        let before = files.len();
        collect_riv(root.clone(), &mut files);
        eprintln!(
            "[rebuild] {} files under {}",
            files.len() - before,
            root.display()
        );
    }
    files.sort();
    files
}

fn collect_riv(root: PathBuf, files: &mut Vec<PathBuf>) {
    let mut roots = vec![root];
    while let Some(dir) = roots.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            eprintln!("[rebuild] no directory {}", dir.display());
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                roots.push(path);
            } else if path.extension().is_some_and(|extension| extension == "riv") {
                files.push(path);
            }
        }
    }
}

fn name_of(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// What happened to one file of the corpus.
enum Outcome {
    /// Rebuilt twice (table order, then a seeded order list) and equal.
    Same,
    /// Not imported, or no default artboard.
    NotLoaded,
    /// Panicked before any rebuild ran.
    PanicsWithoutRebuild,
    /// Two frames at zero elapsed time differ with no rebuild at all.
    Unsteady,
    /// The rebuild changed something, or panicked.
    Differs(String),
}

fn check_file(bytes: &[u8]) -> Outcome {
    let loaded = catch_unwind(AssertUnwindSafe(|| {
        let live = Live::load(bytes)?;
        live.frame(0.0);
        live.frame(0.1);
        let control = live.frame(0.0);
        let frame = live.frame(0.0);
        let lists = live.lists();
        Some((live, control, frame, lists))
    }));
    let (live, control, frame, lists) = match loaded {
        Ok(Some(loaded)) => loaded,
        Ok(None) => return Outcome::NotLoaded,
        Err(_) => return Outcome::PanicsWithoutRebuild,
    };
    if control != frame {
        return Outcome::Unsteady;
    }
    let rebuilt = catch_unwind(AssertUnwindSafe(|| {
        live.rebuild();
        let table_frame = live.frame(0.0);
        let table_lists = live.lists();
        live.seed_order();
        live.rebuild();
        let ordered_frame = live.frame(0.0);
        let ordered_lists = live.lists();
        [
            ("table order", table_frame, table_lists),
            ("order list", ordered_frame, ordered_lists),
        ]
        .into_iter()
        .find_map(|(pass, after_frame, after_lists)| {
            if after_lists != lists {
                Some(format!(
                    "{pass}: lists differ\n  before {lists:?}\n  after  {after_lists:?}"
                ))
            } else if after_frame != frame {
                let line = frame
                    .lines()
                    .zip(after_frame.lines())
                    .find(|(before, after)| before != after);
                Some(format!("{pass}: frame differs, first line {line:?}"))
            } else {
                None
            }
        })
    }));
    match rebuilt {
        Ok(None) => Outcome::Same,
        Ok(Some(difference)) => Outcome::Differs(difference),
        Err(_) => Outcome::Differs("panicked in or after a rebuild".to_owned()),
    }
}

/// A rebuild of loaded content nobody edited leaves the draw list, the
/// dependency order, every registration (scroll content's too), every
/// object's collapse and the frame as they were, both in table order and
/// with a seeded order list.
#[test]
#[ignore = "oracle: runs in nuxie-runtime__oracle_test"]
fn rebuild_changes_nothing_on_loaded_content() {
    let files: Vec<(String, Vec<u8>)> = corpus()
        .into_iter()
        .map(|(path, bytes)| (name_of(&path), bytes))
        .collect();
    rebuild_oracle("distinct files", &files);
}

/// As `rebuild_changes_nothing_on_loaded_content`, on every CSS scene the
/// command oracles replay. The corpus holds no CSS box: no `display: none`
/// box over layout participants, for one.
#[test]
#[ignore = "oracle: two rebuilds of every CSS scene"]
fn rebuild_changes_nothing_on_css_scenes() {
    rebuild_oracle("css scenes", &super::artboard_commands_tests::css_scenes());
}

fn rebuild_oracle(what: &str, files: &[(String, Vec<u8>)]) {
    let (mut same, mut not_loaded, mut panics, mut unsteady) = (0, 0, Vec::new(), Vec::new());
    let mut differing = Vec::new();
    for (name, bytes) in files {
        match check_file(bytes) {
            Outcome::Same => same += 1,
            Outcome::NotLoaded => not_loaded += 1,
            Outcome::PanicsWithoutRebuild => panics.push(name),
            Outcome::Unsteady => unsteady.push(name),
            Outcome::Differs(difference) => differing.push(format!("{name}: {difference}")),
        }
    }
    eprintln!(
        "[rebuild] {} {what}: {same} the same after two rebuilds, {} differ, {not_loaded} not loaded, {} panic without a rebuild {panics:?}, {} skipped as unsteady without a rebuild {unsteady:?}",
        files.len(),
        differing.len(),
        panics.len(),
        unsteady.len(),
    );
    for line in &differing {
        eprintln!("[rebuild] differs: {line}");
    }
    assert!(same > 0, "no file was checked");
    assert!(differing.is_empty(), "{} files differ", differing.len());
}

/// A Rive artboard with a clipping shape and a layer mask: shapes 1 and 5
/// sit under node 9 ("content"), which shape 11 (under node 10) clips and
/// which shape 16's subtree (node 15) masks.
#[cfg(feature = "test-support")]
fn clipped_and_masked() -> Vec<u8> {
    use crate::live_move_fixture::{V::*, obj, paint_header};
    let mut b = paint_header();
    obj(&mut b, "Backboard", &[]);
    obj(
        &mut b,
        "Artboard",
        &[
            ("name", S("clips")),
            ("width", F(100.0)),
            ("height", F(100.0)),
        ],
    );
    let shape = |b: &mut Vec<u8>, id: u64, parent: u64, at: (f32, f32), color: u32| {
        obj(
            b,
            "Shape",
            &[("parentId", U(parent)), ("x", F(at.0)), ("y", F(at.1))],
        );
        obj(
            b,
            "Rectangle",
            &[("parentId", U(id)), ("width", F(30.0)), ("height", F(30.0))],
        );
        obj(b, "Fill", &[("parentId", U(id))]);
        obj(
            b,
            "SolidColor",
            &[("parentId", U(id + 2)), ("colorValue", Color(color))],
        );
    };
    // 1..=4 and 5..=8: two shapes, then 9: their node.
    shape(&mut b, 1, 9, (10.0, 10.0), 0xffff_0000);
    shape(&mut b, 5, 9, (40.0, 10.0), 0xff00_ff00);
    obj(
        &mut b,
        "Node",
        &[("name", S("content")), ("parentId", U(0))],
    );
    // 10: the clip's source node, with shape 11..=14.
    obj(
        &mut b,
        "Node",
        &[("name", S("clip source")), ("parentId", U(0))],
    );
    shape(&mut b, 11, 10, (20.0, 20.0), 0xff00_00ff);
    // 15: the mask's source node, with shape 16..=19.
    obj(
        &mut b,
        "Node",
        &[("name", S("mask source")), ("parentId", U(0))],
    );
    shape(&mut b, 16, 15, (25.0, 25.0), 0xffff_ffff);
    // 20: the clip, 21: the mask, both on the content node.
    obj(
        &mut b,
        "ClippingShape",
        &[("parentId", U(9)), ("sourceId", U(10))],
    );
    obj(
        &mut b,
        "LayerMask",
        &[("parentId", U(9)), ("sourceId", U(15))],
    );
    b
}

/// Two rebuilds in a row leave each drawable with the clips and masks it
/// had, and draw the same frame.
#[cfg(feature = "test-support")]
#[test]
fn two_rebuilds_in_a_row_keep_clip_and_mask_registrations() {
    let live = Live::load(&clipped_and_masked()).expect("clipped and masked file");
    live.frame(0.0);
    let frame = live.frame(0.0);
    let lists = live.lists();
    let (clips, masks) = lists.clip_and_mask_registrations();
    assert!(clips > 0, "the clip registered: {lists:?}");
    assert!(masks > 0, "the mask registered: {lists:?}");
    live.rebuild();
    live.rebuild();
    assert_eq!(live.frame(0.0), frame);
    assert_eq!(live.lists(), lists);
}

/// The same on corpus files with clips or masks, when the upstream corpus
/// is reachable; the counts are printed.
#[test]
#[ignore = "oracle: runs in nuxie-runtime__oracle_test"]
fn two_rebuilds_in_a_row_keep_corpus_registrations() {
    let (mut with_clips, mut with_masks, mut differing) = (Vec::new(), Vec::new(), Vec::new());
    for (path, bytes) in corpus() {
        let name = name_of(&path);
        let checked = catch_unwind(AssertUnwindSafe(|| {
            let live = Live::load(&bytes)?;
            live.frame(0.0);
            let lists = live.lists();
            let (clips, masks) = lists.clip_and_mask_registrations();
            if clips == 0 && masks == 0 {
                return None;
            }
            live.rebuild();
            live.rebuild();
            live.frame(0.0);
            Some((clips, masks, live.lists() == lists))
        }));
        match checked {
            Ok(Some((clips, masks, same))) => {
                if clips > 0 {
                    with_clips.push(name.clone());
                }
                if masks > 0 {
                    with_masks.push(name.clone());
                }
                if !same {
                    differing.push(name);
                }
            }
            Ok(None) => {}
            Err(_) => differing.push(format!("{name}: panicked")),
        }
    }
    eprintln!(
        "[rebuild] two rebuilds in a row: {} files with clips, {} with masks {with_masks:?}, {} differ {differing:?}",
        with_clips.len(),
        with_masks.len(),
        differing.len(),
    );
    assert!(differing.is_empty(), "registrations differ: {differing:?}");
}

/// A rebuild is for a live instance: a source artboard is left as it was.
#[cfg(feature = "test-support")]
#[test]
fn a_source_artboard_is_not_rebuilt() {
    let mut factory = PersistentFactory::new(RecordingFactory::new());
    let file = File::import(
        &clipped_and_masked(),
        RuntimeFactoryHandle::from_factory(&mut factory).unwrap(),
        None,
        None,
        None,
    )
    .unwrap();
    let source = file
        .with_file(|file| file.artboard_named_source("clips"))
        .unwrap();
    assert_eq!(
        Artboard::rebuild_derived_lists(&source),
        StatusCode::InvalidObject
    );
}

/// Loaded content has no order list. Once one is seeded, the draw list
/// follows it, not the table: moving the second shape's objects ahead of the
/// first's draws it first.
#[cfg(feature = "test-support")]
#[test]
fn the_draw_list_follows_the_order_list() {
    let live = Live::load(&clipped_and_masked()).expect("clipped and masked file");
    live.frame(0.0);
    assert!(
        live.root
            .with_downcast::<Artboard, _>(|artboard| artboard.object_order.is_none())
            .unwrap()
    );
    let authored = |live: &Live| -> Vec<String> {
        live.lists()
            .draw_list
            .into_iter()
            .filter(|label| label == "1" || label == "5")
            .collect()
    };
    assert_eq!(authored(&live), ["1", "5"]);
    live.seed_order();
    live.root
        .with_downcast_mut::<Artboard, _>(|artboard| {
            let table: Vec<CoreHandle> = artboard.objects.iter().flatten().cloned().collect();
            assert_eq!(artboard.object_order.as_deref(), Some(&table[..]));
            // Objects 5..=8 (the green shape) go right after the root.
            let order = artboard.object_order.as_mut().unwrap();
            let green: Vec<CoreHandle> = order.drain(5..=8).collect();
            order.splice(1..1, green);
        })
        .unwrap();
    live.rebuild();
    live.frame(0.0);
    assert_eq!(authored(&live), ["5", "1"]);
}

/// A rebuild re-derives what a layer mask covers and in which order, so the
/// mask's raster from before it is stale: the next draw must raster again.
/// The recording factory has no canvas host, so this sets the flag a
/// finished raster leaves (`dirty` false) and checks the rebuild clears it.
#[cfg(feature = "test-support")]
#[test]
fn a_rebuild_makes_a_layer_mask_raster_again() {
    let live = Live::load(&clipped_and_masked()).expect("clipped and masked file");
    live.frame(0.0);
    let masks: Vec<CoreHandle> = live
        .root
        .with_downcast::<Artboard, _>(|artboard| artboard.all_layer_masks().to_vec())
        .unwrap();
    assert_eq!(masks.len(), 1, "one layer mask");
    let mask = &masks[0];
    mask.with_downcast_mut::<LayerMask, _>(|mask| mask.dirty = false)
        .unwrap();
    live.rebuild();
    assert_eq!(
        mask.with_downcast::<LayerMask, _>(LayerMask::test_dirty),
        Some(true),
        "the mask rasters again after a rebuild"
    );
}

/// Content outside the dependency order (a joystick, an image) hands a
/// changed natural size to the graph's next measured-content check. A
/// rebuild replaces the graph before that check runs, so the new graph must
/// still hold it.
#[cfg(feature = "test-support")]
#[test]
fn a_rebuild_keeps_pending_measured_content() {
    let live = Live::load(&clipped_and_masked()).expect("clipped and masked file");
    live.frame(0.0);
    let shape = live
        .root
        .with_downcast::<Artboard, _>(|artboard| artboard.objects[1].clone())
        .flatten()
        .expect("object 1");
    let pending = |live: &Live| -> Vec<CoreHandle> {
        live.root
            .with_downcast::<Artboard, _>(|artboard| {
                artboard
                    .component_graph
                    .as_ref()
                    .map(|graph| graph.pending_measured_content())
            })
            .flatten()
            .unwrap_or_default()
    };
    live.root
        .with_downcast::<Artboard, _>(|artboard| artboard.queue_measured_content(shape.clone()))
        .unwrap();
    assert_eq!(pending(&live), [shape.clone()]);
    live.rebuild();
    assert_eq!(pending(&live), [shape], "the new graph still checks it");
}

/// The rebuild oracle on sleeping rows. Every row of each page is put to
/// sleep and the page advanced; then each row's lists are rebuilt, and every
/// list, every object's collapse included, must be as it was once the row
/// itself has advanced by nothing, as it had before. Among the rows
/// are ones whose root directly holds a text, an image or a video hosting a
/// layout participant: a row's root stays awake while its children sleep, so
/// what the participant asks of its host must read the row's sleep.
#[cfg(feature = "test-support")]
#[test]
fn a_rebuild_keeps_a_sleeping_rows_collapse() {
    use crate::live_move::{screens, set_row_collapsed};
    use crate::live_move_fixture::{InPlaceFixture, KeyedKind, fixture, in_place_fixture};
    use crate::mechanical_port::source::artboard_component_list::ArtboardComponentList;
    let pages = [
        ("rows", fixture(3)),
        ("plain", in_place_fixture(InPlaceFixture::Plain)),
        (
            "text",
            in_place_fixture(InPlaceFixture::Keyed(KeyedKind::Text)),
        ),
        (
            "image",
            in_place_fixture(InPlaceFixture::Keyed(KeyedKind::Image)),
        ),
        (
            "video",
            in_place_fixture(InPlaceFixture::Keyed(KeyedKind::Video)),
        ),
        ("field", in_place_fixture(InPlaceFixture::Field)),
    ];
    let (mut rows_checked, mut differing) = (0, Vec::new());
    for (name, bytes) in pages {
        let mut factory = PersistentFactory::new(RecordingFactory::new());
        let file = File::import(
            &bytes,
            RuntimeFactoryHandle::from_factory(&mut factory).expect("a factory"),
            None,
            None,
            None,
        )
        .expect("the page loads");
        let root = file
            .with_file(|f| f.artboard_named("Page"))
            .expect("a page");
        let model = file
            .with_file(|f| f.create_default_view_model_instance_for_artboard(root.core_handle()))
            .expect("a view model");
        let machine = root.default_state_machine_handle().expect("a machine");
        machine.with_instance_mut(|m| m.bind_view_model_instance(model));
        machine.advance_and_apply(0.0);
        let list = root
            .with_artboard(|b| b.find_handle::<ArtboardComponentList>("screens"))
            .expect("the screens list");
        let rows = screens(&root).expect("rows");
        for row in rows.values() {
            let index = list
                .with_downcast::<ArtboardComponentList, _>(|l| l.index_of_artboard_instance(row))
                .expect("a list");
            set_row_collapsed(&list, index, true).expect("the row sleeps");
        }
        machine.advance_and_apply(0.016);
        for (row_name, row) in &rows {
            let handle = row.core_handle();
            // The row itself advanced by nothing on each side: a rebuild
            // leaves the draw order to be sorted on the next advance, which
            // the page does not give a sleeping row.
            row.advance_default(0.0);
            let before = Lists::of(&handle);
            assert!(
                !before.collapsed.is_empty(),
                "{name} {row_name}: nothing sleeps"
            );
            assert_eq!(Artboard::rebuild_derived_lists(&handle), StatusCode::Ok);
            row.advance_default(0.0);
            let after = Lists::of(&handle);
            if after != before {
                differing.push(format!(
                    "{name} {row_name}:\n  before {before:?}\n  after  {after:?}"
                ));
            }
            rows_checked += 1;
        }
    }
    eprintln!(
        "[rebuild] sleeping rows: {rows_checked} rebuilt, {} differ",
        differing.len()
    );
    for line in &differing {
        eprintln!("[rebuild] differs: {line}");
    }
    assert!(differing.is_empty(), "{} rows differ", differing.len());
}
