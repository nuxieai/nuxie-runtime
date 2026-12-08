//! Our layer (UNIV-7710, stage 3c): animators by command
//! (artboard_motions.rs). A state machine and its animations, made by
//! command and played on an instance's objects, must equal the same machine
//! loaded with its file and run on the file's own machine instance, frame
//! for frame, given the same inputs at the same times.
use super::*;
use crate::live_move_fixture::{V, obj};
use crate::mechanical_port::source::animation::state_machine_instance::RuntimeStateMachineInstanceHandle;
use std::collections::BTreeSet;

/// The table index of the cubic interpolator each fixture writes after
/// flex_row's objects.
const CUBIC: u64 = 21;
/// flex_row's boxes "a", "b" and "c", and box "a"'s CSS record.
const BOX_A: u64 = 6;
const CSS_A: u64 = 8;
const BOX_B: u64 = 11;
const BOX_C: u64 = 16;

/// The id the animator plays as.
const ANIMATOR: CommandId = MOTION_IDS;

type Fields = Vec<(&'static str, V<'static>)>;

/// A state machine and the animations it plays, as records of a file, by
/// kind name and field name, written after flex_row and a cubic
/// interpolator (`CUBIC`). The same records are made by command, each
/// record `at` as part `PART_IDS + at`.
struct Animator {
    records: Vec<(&'static str, Fields)>,
}

impl Animator {
    /// The file: flex_row, the interpolator, then the records.
    fn bytes(&self) -> Vec<u8> {
        use V::*;
        let mut b = fixtures::flex_row();
        obj(
            &mut b,
            "CubicEaseInterpolator",
            &[
                ("x1", F(0.42)),
                ("y1", F(0.0)),
                ("x2", F(0.58)),
                ("y2", F(1.0)),
            ],
        );
        for (kind, fields) in &self.records {
            obj(&mut b, kind, fields);
        }
        b
    }

    fn id(at: usize) -> CommandId {
        PART_IDS + at as CommandId
    }

    /// The ids of the records of kind `name`, in order.
    fn ids_of<'a>(&'a self, names: &'a [&str]) -> impl Iterator<Item = CommandId> + 'a {
        self.records
            .iter()
            .enumerate()
            .filter(|(_, (kind, _))| names.contains(kind))
            .map(|(at, _)| Self::id(at))
    }

    /// The machine's id.
    fn machine(&self) -> CommandId {
        self.ids_of(&["StateMachine"]).next().expect("a machine")
    }

    /// The id of the machine's input `index`.
    fn input(&self, index: usize) -> CommandId {
        self.ids_of(&[
            "StateMachineBool",
            "StateMachineNumber",
            "StateMachineTrigger",
        ])
        .nth(index)
        .expect("an input")
    }

    /// The table index of each slot's target, in the order the keyed
    /// objects first name them.
    fn targets(&self) -> Vec<u64> {
        let mut targets = Vec::new();
        for (kind, fields) in &self.records {
            if *kind == "KeyedObject"
                && let Some((_, V::U(named))) = fields.iter().find(|(name, _)| *name == "objectId")
                && !targets.contains(named)
            {
                targets.push(*named);
            }
        }
        targets
    }

    /// Each keyed property: the slot of its keyed object and its key.
    fn keys(&self) -> Vec<(u32, u32)> {
        let targets = self.targets();
        let mut slot = 0;
        let mut keys = Vec::new();
        for (kind, fields) in &self.records {
            for (name, value) in fields {
                match (*kind, *name, value) {
                    ("KeyedObject", "objectId", V::U(named)) => {
                        slot = targets
                            .iter()
                            .position(|each| each == named)
                            .expect("a target");
                    }
                    ("KeyedProperty", "propertyKey", V::U(key)) => {
                        keys.push((slot as u32, *key as u32));
                    }
                    _ => {}
                }
            }
        }
        keys
    }

    /// The commands that make the machine and its animations: a keyed
    /// object names its slot, a state or blend animation names its
    /// animation by id, and an interpolator is named as loaded.
    fn definition(&self) -> Vec<Command> {
        let targets = self.targets();
        let animations: Vec<CommandId> = self.ids_of(&["LinearAnimation"]).collect();
        let mut commands = Vec::new();
        for (at, (kind_name, fields)) in self.records.iter().enumerate() {
            let id = Self::id(at);
            commands.push(part(id, kind_name));
            for (name, value) in fields {
                let property = key(kind_name, name);
                let value = match (*kind_name, *name, *value) {
                    ("KeyedObject", "objectId", V::U(named)) => CommandValue::Unsigned(
                        targets
                            .iter()
                            .position(|each| *each == named)
                            .expect("a target") as u32,
                    ),
                    (_, "animationId", V::U(index)) => {
                        CommandValue::Id(ObjectRef::Id(animations[index as usize]))
                    }
                    (_, _, V::U(named))
                        if artboard_commands::is_table_id(kind(kind_name), property) =>
                    {
                        CommandValue::Id(ObjectRef::Loaded(named as u32))
                    }
                    (_, _, V::U(value)) => CommandValue::Unsigned(value as u32),
                    (_, _, V::F(value)) => CommandValue::Number(value),
                    (_, _, V::B(value)) => CommandValue::Bool(value),
                    (_, _, V::S(text)) => CommandValue::Text(text.to_owned()),
                    _ => panic!("{kind_name}.{name}: no command value"),
                };
                commands.push(Command::Set {
                    object: ObjectRef::Id(id),
                    property,
                    value,
                });
            }
        }
        commands
    }

    /// Play the machine as `motion` on its targets, as loaded; `empty`
    /// slots are left for a later `Bind`.
    fn play(&self, motion: CommandId, empty: &[u32]) -> Command {
        Command::Play {
            motion,
            definition: ObjectRef::Id(self.machine()),
            targets: self
                .targets()
                .iter()
                .enumerate()
                .map(|(slot, index)| {
                    (!empty.contains(&(slot as u32))).then_some(ObjectRef::Loaded(*index as u32))
                })
                .collect(),
        }
    }

    /// The commands that make the machine and play it as `ANIMATOR`.
    fn made_and_played(&self) -> Vec<Command> {
        let mut commands = self.definition();
        commands.push(self.play(ANIMATOR, &[]));
        commands
    }

    /// Each slot's target in `live`.
    fn handles(&self, live: &Live) -> Vec<Option<CoreHandle>> {
        self.targets()
            .iter()
            .map(|index| Some(live.loaded(*index as usize)))
            .collect()
    }
}

fn keyed_object(index: u64) -> (&'static str, Fields) {
    ("KeyedObject", vec![("objectId", V::U(index))])
}

fn keyed_property(key: u16) -> (&'static str, Fields) {
    ("KeyedProperty", vec![("propertyKey", V::U(key.into()))])
}

/// A linear key frame.
fn frame_at(frame: u64, value: f32) -> (&'static str, Fields) {
    (
        "KeyFrameDouble",
        vec![
            ("frame", V::U(frame)),
            ("value", V::F(value)),
            ("interpolationType", V::U(1)),
        ],
    )
}

/// A key frame through the cubic interpolator.
fn cubic_frame_at(frame: u64, value: f32) -> (&'static str, Fields) {
    (
        "KeyFrameDouble",
        vec![
            ("frame", V::U(frame)),
            ("value", V::F(value)),
            ("interpolationType", V::U(2)),
            ("interpolatorId", V::U(CUBIC)),
        ],
    )
}

fn animation(
    name: &'static str,
    fps: u64,
    duration: u64,
    loop_value: u64,
) -> (&'static str, Fields) {
    (
        "LinearAnimation",
        vec![
            ("name", V::S(name)),
            ("fps", V::U(fps)),
            ("duration", V::U(duration)),
            ("loopValue", V::U(loop_value)),
        ],
    )
}

fn record(kind: &'static str, fields: &[(&'static str, V<'static>)]) -> (&'static str, Fields) {
    (kind, fields.to_vec())
}

/// Animation 0: one second, one shot: box "a"'s opacity from 1 through
/// the cubic to 0.2, and box "b"'s rotation from 0 to 1.
fn first_animation() -> Vec<(&'static str, Fields)> {
    vec![
        animation("a0", 60, 60, 0),
        keyed_object(BOX_A),
        keyed_property(OPACITY),
        cubic_frame_at(0, 1.0),
        frame_at(60, 0.2),
        keyed_object(BOX_B),
        keyed_property(key("LayoutComponent", "rotation")),
        frame_at(0, 0.0),
        frame_at(60, 1.0),
    ]
}

/// Animation 1: half a second, looping: box "b"'s opacity from 0.3 to 1
/// and, `with_c`, box "c"'s from 1 to 0.4.
fn second_animation(with_c: bool) -> Vec<(&'static str, Fields)> {
    let mut records = vec![
        animation("a1", 60, 30, 1),
        keyed_object(BOX_B),
        keyed_property(OPACITY),
        frame_at(0, 0.3),
        frame_at(30, 1.0),
    ];
    if with_c {
        records.extend([
            keyed_object(BOX_C),
            keyed_property(OPACITY),
            frame_at(0, 1.0),
            frame_at(30, 0.4),
        ]);
    }
    records
}

/// Every kind of a machine's parts: three animations; a bool `go`, a
/// number `mix` and a trigger `jump`; a layer whose entry leads to
/// animation 0, which leads on `go` to animation 1, which leads back at
/// half its length when `mix` passes 0.5, an any state that leads on
/// `jump` through the cubic to a one-dimensional blend of animations 0 and
/// 2 on `mix` from a reset, which leads back to animation 0 when `go` is
/// off, and an
/// exit; and a second layer that blends animation 2 by `mix` and animation
/// 1 by a fixed half.
fn every_part() -> Animator {
    use V::*;
    let mut records = first_animation();
    records.extend(second_animation(true));
    records.extend([
        animation("a2", 30, 30, 2),
        keyed_object(CSS_A),
        keyed_property(key("LayoutCssStyle", "width")),
        frame_at(0, 40.0),
        frame_at(30, 80.0),
        keyed_object(BOX_A),
        keyed_property(OPACITY),
        frame_at(0, 0.5),
        frame_at(30, 0.9),
        record("StateMachine", &[("name", S("m"))]),
        record("StateMachineBool", &[("name", S("go"))]),
        record("StateMachineNumber", &[("name", S("mix"))]),
        record("StateMachineTrigger", &[("name", S("jump"))]),
        record("StateMachineLayer", &[("name", S("main"))]),
        // 0: entry.
        record("EntryState", &[]),
        record("StateTransition", &[("stateToId", U(2))]),
        // 1: any.
        record("AnyState", &[]),
        record(
            "StateTransition",
            &[
                ("stateToId", U(4)),
                ("duration", U(100)),
                ("interpolationType", U(2)),
                ("interpolatorId", U(CUBIC)),
            ],
        ),
        record("TransitionTriggerCondition", &[("inputId", U(2))]),
        // 2: animation 0.
        record("AnimationState", &[("animationId", U(0))]),
        record(
            "StateTransition",
            &[("stateToId", U(3)), ("duration", U(250))],
        ),
        record(
            "TransitionBoolCondition",
            &[("inputId", U(0)), ("opValue", U(0))],
        ),
        // 3: animation 1, left at half its length.
        record("AnimationState", &[("animationId", U(1))]),
        record(
            "StateTransition",
            &[
                ("stateToId", U(2)),
                ("flags", U(12)),
                ("exitTime", U(50)),
                ("duration", U(100)),
            ],
        ),
        record(
            "TransitionNumberCondition",
            &[("inputId", U(1)), ("opValue", U(5)), ("value", F(0.5))],
        ),
        // 4: a blend of animations 0 and 2 by `mix`, from a reset.
        record("BlendState1DInput", &[("inputId", U(1)), ("flags", U(2))]),
        record(
            "BlendAnimation1D",
            &[("animationId", U(0)), ("value", F(0.0))],
        ),
        record(
            "BlendAnimation1D",
            &[("animationId", U(2)), ("value", F(1.0))],
        ),
        record(
            "BlendStateTransition",
            &[
                ("stateToId", U(2)),
                ("duration", U(150)),
                ("exitBlendAnimationId", U(1)),
            ],
        ),
        record(
            "TransitionBoolCondition",
            &[("inputId", U(0)), ("opValue", U(1))],
        ),
        // 5: exit.
        record("ExitState", &[]),
        record("StateMachineLayer", &[("name", S("side"))]),
        record("EntryState", &[]),
        record("StateTransition", &[("stateToId", U(1))]),
        record("BlendStateDirect", &[]),
        record(
            "BlendAnimationDirect",
            &[("animationId", U(2)), ("inputId", U(1))],
        ),
        record(
            "BlendAnimationDirect",
            &[
                ("animationId", U(1)),
                ("blendSource", U(1)),
                ("mixValue", F(50.0)),
            ],
        ),
    ]);
    Animator { records }
}

/// Two states: entry leads to animation 0 (boxes "a" and "b", slots 0 and
/// 1), which leads on `go` over 200 ms to animation 1 (boxes "b" and,
/// `with_c`, "c"). The machine has a number `mix` and a trigger `jump` as
/// well, read by nothing.
fn two_states() -> Animator {
    two_states_keying(true)
}

fn two_states_keying(with_c: bool) -> Animator {
    use V::*;
    let mut records = first_animation();
    records.extend(second_animation(with_c));
    records.extend([
        record("StateMachine", &[("name", S("m"))]),
        record("StateMachineBool", &[("name", S("go"))]),
        record("StateMachineNumber", &[("name", S("mix"))]),
        record("StateMachineTrigger", &[("name", S("jump"))]),
        record("StateMachineLayer", &[("name", S("main"))]),
        record("EntryState", &[]),
        record("StateTransition", &[("stateToId", U(1))]),
        record("AnimationState", &[("animationId", U(0))]),
        record(
            "StateTransition",
            &[("stateToId", U(2)), ("duration", U(200))],
        ),
        record(
            "TransitionBoolCondition",
            &[("inputId", U(0)), ("opValue", U(0))],
        ),
        record("AnimationState", &[("animationId", U(1))]),
    ]);
    Animator { records }
}

/// An input set before a step.
#[derive(Clone, Copy, Debug)]
enum Act {
    Bool(usize, bool),
    Number(usize, f32),
    Fire(usize),
}

impl Act {
    fn command(self, animator: &Animator, motion: CommandId) -> Command {
        match self {
            Act::Bool(index, value) => Command::Input {
                motion,
                input: animator.input(index),
                value: CommandValue::Bool(value),
            },
            Act::Number(index, value) => Command::Input {
                motion,
                input: animator.input(index),
                value: CommandValue::Number(value),
            },
            Act::Fire(index) => Command::Fire {
                motion,
                input: animator.input(index),
            },
        }
    }

    fn set_on(self, machine: &RuntimeStateMachineInstanceHandle) {
        let set = match self {
            Act::Bool(index, value) => machine.set_bool_at(index as u32, value).map(|_| ()),
            Act::Number(index, value) => machine.set_number_at(index as u32, value).map(|_| ()),
            Act::Fire(index) => machine.fire_at(index as u32),
        };
        set.unwrap_or_else(|| panic!("{self:?}: an input of its kind"));
    }
}

/// Apply `acts` to animator `motion` of `live` by command.
fn act(live: &Live, animator: &Animator, motion: CommandId, acts: &[Act]) {
    let commands: Vec<Command> = acts
        .iter()
        .map(|each| each.command(animator, motion))
        .collect();
    if !commands.is_empty() {
        live.apply(&commands).expect("the inputs apply");
    }
}

/// Steps of 1/60 s with zero and tenth-second steps among them, and the
/// inputs set before some: `go` on, `mix` up, `jump`, `mix` down, `go`
/// off, `jump` with `mix` up, and `go` on with `mix` down.
fn schedule() -> Vec<(f32, Vec<Act>)> {
    (0..130)
        .map(|step| {
            let elapsed = if step % 13 == 7 {
                0.0
            } else if step % 17 == 5 {
                0.1
            } else {
                1.0 / 60.0
            };
            let acts = match step {
                10 => vec![Act::Bool(0, true)],
                30 => vec![Act::Number(1, 0.7)],
                50 => vec![Act::Fire(2)],
                60 => vec![Act::Number(1, 0.25)],
                75 => vec![Act::Bool(0, false)],
                90 => vec![Act::Fire(2), Act::Number(1, 0.9)],
                105 => vec![Act::Bool(0, true), Act::Number(1, 0.1)],
                _ => Vec::new(),
            };
            (elapsed, acts)
        })
        .collect()
}

/// The states each layer of animator `motion` of `live` is in.
fn animator_states(live: &Live, motion: CommandId) -> Option<Vec<(Option<usize>, Option<usize>)>> {
    live.root
        .with_downcast::<Artboard, _>(|artboard| artboard.animator_states(motion))
        .flatten()
}

/// Play `animator` over `steps` both ways: by command on one instance of
/// its file, and on the file's own machine instance on another, each
/// step's inputs set before it advances. The first difference, in words,
/// or None, with every (layer, state, state mixed from) the file's machine
/// was in.
fn replay_animator(
    animator: &Animator,
    steps: &[(f32, Vec<Act>)],
) -> (
    Option<String>,
    BTreeSet<(usize, Option<usize>, Option<usize>)>,
) {
    let bytes = animator.bytes();
    let ours = Live::load(&bytes).expect("the fixture loads");
    let theirs = Live::load(&bytes).expect("the fixture loads");
    ours.apply(&animator.made_and_played())
        .expect("the animator plays");
    let machine = theirs
        .instance
        .state_machine_at(0)
        .expect("the file's machine");
    let (our_targets, their_targets) = (animator.handles(&ours), animator.handles(&theirs));
    let keys = animator.keys();
    let mut visited = BTreeSet::new();
    take_keyed_callbacks();
    for (at, (elapsed, acts)) in steps.iter().enumerate() {
        act(&ours, animator, ANIMATOR, acts);
        for each in acts {
            each.set_on(&machine);
        }
        ours.instance.advance_default(*elapsed);
        let our_frame = MotionFrame::of(&ours, &our_targets, &keys);
        machine.advance_and_apply(*elapsed);
        let their_frame = MotionFrame::of(&theirs, &their_targets, &keys);
        if let Some(difference) = our_frame.difference(&their_frame) {
            return (
                Some(format!("step {at} ({elapsed} s): {difference}")),
                visited,
            );
        }
        let (our_states, their_states) =
            (animator_states(&ours, ANIMATOR), machine.current_states());
        if our_states.as_ref() != Some(&their_states) {
            return (
                Some(format!(
                    "step {at}: states {our_states:?} vs {their_states:?}"
                )),
                visited,
            );
        }
        for (layer, (state, from)) in their_states.into_iter().enumerate() {
            visited.insert((layer, state, from));
        }
    }
    (None, visited)
}

/// A machine made by command, with every kind of a machine's parts, played
/// as an animator on the objects its animations key, equals the file's own
/// machine frame for frame, given the same inputs at the same times: the
/// tree, draw list, layout and recorded frame, every keyed value, every
/// target's world transform and opacity, and the state each layer is in
/// and mixes from. It passes through each state, mid-transition too.
#[test]
fn an_animator_by_command_equals_the_files_machine() {
    let (difference, visited) = replay_animator(&every_part(), &schedule());
    assert_eq!(difference, None);
    for (layer, state) in [(0, 2), (0, 3), (0, 4), (1, 1)] {
        assert!(
            visited
                .iter()
                .any(|(at, now, _)| (*at, *now) == (layer, Some(state))),
            "layer {layer} reaches state {state}: {visited:?}"
        );
    }
    for (layer, from) in [(0, 2), (0, 3), (0, 4)] {
        assert!(
            visited
                .iter()
                .any(|(at, _, mixed)| (*at, *mixed) == (layer, Some(from))),
            "layer {layer} transitions from state {from}: {visited:?}"
        );
    }
}

/// The two-state machine equals the file's too, through its transition.
#[test]
fn a_two_state_animator_equals_the_files_machine() {
    let steps: Vec<(f32, Vec<Act>)> = (0..60)
        .map(|step| {
            let acts = if step == 20 {
                vec![Act::Bool(0, true)]
            } else {
                Vec::new()
            };
            (1.0 / 60.0, acts)
        })
        .collect();
    let (difference, visited) = replay_animator(&two_states(), &steps);
    assert_eq!(difference, None);
    assert!(visited.contains(&(0, Some(2), Some(1))), "{visited:?}");
}

/// A slot left empty at `Play` and filled by a `Bind` mid-play: before the
/// bind its object is untouched; after it, the animator applies to it the
/// sample at its own time, as one played with the slot filled from the
/// start does, with no restart. So too for a bind after the state holding
/// the slot has reached its end and the animator has settled.
#[test]
fn a_bind_mid_play_fills_its_slot_with_no_restart() {
    let animator = two_states();
    let bytes = animator.bytes();
    let full = Live::load(&bytes).expect("the fixture loads");
    full.apply(&animator.made_and_played())
        .expect("the animator plays");
    let full_targets = animator.handles(&full);
    let keys = animator.keys();
    // Box "b" is slot 1.
    let mut lives = Vec::new();
    for bind_at in [20, 75] {
        let live = Live::load(&bytes).expect("the fixture loads");
        let mut commands = animator.definition();
        commands.push(animator.play(ANIMATOR, &[1]));
        live.apply(&commands).expect("the animator plays");
        lives.push((bind_at, live));
    }
    let untouched = |live: &Live| {
        let boxed = live.loaded(BOX_B as usize);
        (
            keys.iter()
                .filter(|(slot, _)| *slot == 1)
                .map(|(_, key)| keyed_value(&boxed, *key))
                .collect::<Vec<_>>(),
            placed(&boxed),
        )
    };
    // The instance with nothing playing, for what box "b" reads untouched.
    let still = Live::load(&bytes).expect("the fixture loads");
    for step in 0..120 {
        let acts = if step == 100 {
            vec![Act::Bool(0, true)]
        } else {
            Vec::new()
        };
        act(&full, &animator, ANIMATOR, &acts);
        full.instance.advance_default(1.0 / 60.0);
        let expected = MotionFrame::of(&full, &full_targets, &keys);
        still.instance.advance_default(1.0 / 60.0);
        let as_still = untouched(&still);
        for (bind_at, live) in &lives {
            if step == *bind_at {
                live.apply(&[Command::Bind {
                    motion: ANIMATOR,
                    slot: 1,
                    object: ObjectRef::Loaded(BOX_B as u32),
                }])
                .expect("the slot binds");
            }
            act(live, &animator, ANIMATOR, &acts);
            live.instance.advance_default(1.0 / 60.0);
            if step < *bind_at {
                assert_eq!(untouched(live), as_still, "step {step}: box b untouched");
                continue;
            }
            let frame = MotionFrame::of(live, &animator.handles(live), &keys);
            assert_eq!(
                frame.difference(&expected),
                None,
                "bound at {bind_at}, step {step}"
            );
            assert_eq!(
                animator_states(live, ANIMATOR),
                animator_states(&full, ANIMATOR),
                "bound at {bind_at}, step {step}: no restart"
            );
        }
    }
}

type AnimatorKept = (
    Kept,
    Option<(Vec<CommandId>, Vec<Option<CoreHandle>>)>,
    Option<Vec<(Option<usize>, Option<usize>)>>,
);

/// What a refused batch must leave as it was: the instance (`kept`), the
/// motions playing and every definition, and each layer's state.
fn animator_kept(live: &Live, ids: &[CommandId]) -> AnimatorKept {
    let motions = live.root.with_downcast::<Artboard, _>(|artboard| {
        (
            artboard.playing_motions(),
            ids.iter()
                .map(|id| artboard.command_definition(*id))
                .collect::<Vec<_>>(),
        )
    });
    (kept(live, &[]), motions, animator_states(live, ANIMATOR))
}

/// A batch refused for any animator rule changes nothing: the instance,
/// the motions and definitions, each layer's state, and the inputs, which
/// a set earlier in the batch would have changed (the instance then runs
/// on as one that never saw the batch). Refused: a slot out of range, a
/// target lacking a keyed property, a `Bind`, `Input` or `Fire` naming an
/// ended or unknown motion, an input of the wrong kind or no input, a
/// number that is not finite, an input to a linear motion, and a machine
/// its instance cannot run.
#[test]
fn each_animator_refusal_restores_exactly() {
    let animator = two_states();
    let bytes = animator.bytes();
    let (go, mix, jump) = (animator.input(0), animator.input(1), animator.input(2));
    let machine = animator.machine();
    const ENDED: CommandId = ANIMATOR + 1;
    const FADE_ID: CommandId = ANIMATOR + 10;
    const LINEAR: CommandId = ANIMATOR + 100;
    const PLAY_REFUSED: CommandId = ANIMATOR + 200;
    const BAD: CommandId = ANIMATOR + 1000;
    let mut setup = animator.made_and_played();
    setup.push(animator.play(ENDED, &[]));
    setup.extend(fade(FADE_ID, 1, &[0]));
    setup.push(play(
        LINEAR,
        FADE_ID,
        &[Some(ObjectRef::Loaded(BOX_C as u32))],
    ));
    let setup_end = [Command::End { motion: ENDED }];
    let go_on = || Command::Input {
        motion: ANIMATOR,
        input: go,
        value: CommandValue::Bool(true),
    };
    let input = |motion: CommandId, input: CommandId, value: CommandValue| Command::Input {
        motion,
        input,
        value,
    };
    let bind = |motion: CommandId, slot: u32, index: u64| Command::Bind {
        motion,
        slot,
        object: ObjectRef::Loaded(index as u32),
    };
    // A new machine's parts.
    let m = |id: CommandId| part(id, "StateMachine");
    let to = |id: CommandId, state: u32| {
        set(
            id,
            "StateTransition",
            "stateToId",
            CommandValue::Unsigned(state),
        )
    };
    let cases: Vec<(Vec<Command>, BatchProblem)> = vec![
        (
            vec![go_on(), bind(ANIMATOR, 9, BOX_B)],
            BatchProblem::SlotOutOfRange { slot: 9 },
        ),
        (
            vec![go_on(), bind(ANIMATOR, 0, 7)],
            BatchProblem::TargetLacksProperty {
                slot: 0,
                property: OPACITY.into(),
            },
        ),
        (
            vec![go_on(), bind(ENDED, 0, BOX_A)],
            BatchProblem::NotPlaying(ENDED),
        ),
        (
            vec![go_on(), bind(77, 0, BOX_A)],
            BatchProblem::NoSuchMotion(77),
        ),
        (
            vec![go_on(), input(ENDED, go, CommandValue::Bool(true))],
            BatchProblem::NotPlaying(ENDED),
        ),
        (
            vec![go_on(), input(77, go, CommandValue::Bool(true))],
            BatchProblem::NoSuchMotion(77),
        ),
        (
            vec![
                go_on(),
                Command::Fire {
                    motion: ENDED,
                    input: jump,
                },
            ],
            BatchProblem::NotPlaying(ENDED),
        ),
        (
            vec![go_on(), input(ANIMATOR, go, CommandValue::Number(1.0))],
            BatchProblem::WrongInputKind(go),
        ),
        (
            vec![go_on(), input(ANIMATOR, mix, CommandValue::Bool(true))],
            BatchProblem::WrongInputKind(mix),
        ),
        (
            vec![go_on(), input(ANIMATOR, jump, CommandValue::Bool(true))],
            BatchProblem::WrongInputKind(jump),
        ),
        (
            vec![
                go_on(),
                Command::Fire {
                    motion: ANIMATOR,
                    input: go,
                },
            ],
            BatchProblem::WrongInputKind(go),
        ),
        (
            vec![
                go_on(),
                input(ANIMATOR, mix, CommandValue::Number(f32::NAN)),
            ],
            BatchProblem::InputNotFinite(mix),
        ),
        (
            vec![go_on(), input(ANIMATOR, machine, CommandValue::Bool(true))],
            BatchProblem::NotAnInput(machine),
        ),
        (
            vec![go_on(), input(LINEAR, go, CommandValue::Bool(true))],
            BatchProblem::NotAnAnimator(LINEAR),
        ),
        (
            vec![
                go_on(),
                Command::Play {
                    motion: PLAY_REFUSED,
                    definition: ObjectRef::Id(machine),
                    targets: vec![Some(ObjectRef::Loaded(7)), None, None],
                },
            ],
            BatchProblem::TargetLacksProperty {
                slot: 0,
                property: OPACITY.into(),
            },
        ),
        (
            vec![go_on(), m(BAD), part(BAD + 1, "StateMachineLayer")],
            BatchProblem::NoEntryState,
        ),
        (
            vec![
                go_on(),
                m(BAD),
                part(BAD + 1, "StateMachineLayer"),
                part(BAD + 2, "EntryState"),
                part(BAD + 3, "StateTransition"),
                to(BAD + 3, 5),
            ],
            BatchProblem::StateOutOfRange { state: 5 },
        ),
        (
            vec![
                go_on(),
                m(BAD),
                part(BAD + 1, "StateMachineLayer"),
                part(BAD + 2, "EntryState"),
                part(BAD + 3, "AnimationState"),
                part(BAD + 4, "StateTransition"),
                to(BAD + 4, 1),
                set(
                    BAD + 4,
                    "StateTransition",
                    "isHold",
                    CommandValue::Bool(true),
                ),
            ],
            BatchProblem::InvalidHold {
                rule: "it has no condition",
            },
        ),
        (
            vec![
                go_on(),
                m(BAD),
                part(BAD + 1, "StateMachineBool"),
                part(BAD + 2, "StateMachineLayer"),
                part(BAD + 3, "EntryState"),
                part(BAD + 4, "StateTransition"),
                to(BAD + 4, 0),
                part(BAD + 5, "TransitionNumberCondition"),
                set(
                    BAD + 5,
                    "TransitionInputCondition",
                    "inputId",
                    CommandValue::Unsigned(0),
                ),
            ],
            BatchProblem::InputOfWrongKind { input: 0 },
        ),
        (
            vec![
                go_on(),
                m(BAD),
                part(BAD + 2, "StateMachineLayer"),
                part(BAD + 3, "EntryState"),
                part(BAD + 4, "StateTransition"),
                to(BAD + 4, 0),
                part(BAD + 5, "TransitionBoolCondition"),
                set(
                    BAD + 5,
                    "TransitionInputCondition",
                    "inputId",
                    CommandValue::Unsigned(3),
                ),
            ],
            BatchProblem::NoSuchInput { input: 3 },
        ),
        (
            vec![
                go_on(),
                m(BAD),
                part(BAD + 1, "StateMachineLayer"),
                part(BAD + 2, "EntryState"),
                part(BAD + 3, "AnimationState"),
                part(BAD + 4, "BlendAnimation1D"),
            ],
            BatchProblem::OwnerOfWrongKind {
                kind: kind("BlendAnimation1D"),
                owner: kind("AnimationState"),
            },
        ),
        (
            vec![
                go_on(),
                m(BAD),
                part(BAD + 1, "StateMachineLayer"),
                part(BAD + 2, "EntryState"),
                part(BAD + 3, "AnimationState"),
                set(
                    BAD + 3,
                    "AnimationState",
                    "animationId",
                    CommandValue::Unsigned(0),
                ),
            ],
            BatchProblem::ValueDoesNotFit {
                property: key("AnimationState", "animationId"),
            },
        ),
        (
            vec![
                go_on(),
                m(BAD),
                part(BAD + 1, "StateMachineLayer"),
                part(BAD + 2, "EntryState"),
                part(BAD + 3, "AnimationState"),
                set(
                    BAD + 3,
                    "AnimationState",
                    "animationId",
                    CommandValue::Id(ObjectRef::Id(BAD)),
                ),
            ],
            BatchProblem::NotAMotionDefinition(ObjectRef::Id(BAD)),
        ),
    ];
    let ids: Vec<CommandId> = (0..animator.records.len())
        .map(Animator::id)
        .chain([FADE_ID, BAD, BAD + 1, BAD + 2, BAD + 3, BAD + 4, BAD + 5])
        .collect();
    for (commands, wanted) in cases {
        let made = || {
            let live = Live::load(&bytes).expect("the fixture loads");
            live.apply(&setup).expect("the setup applies");
            live.apply(&setup_end).expect("the setup ends a motion");
            live.frame(1.0 / 60.0);
            live
        };
        let (live, control) = (made(), made());
        let before = animator_kept(&live, &ids);
        let error = live.apply(&commands).expect_err("refused");
        assert_eq!(error.problem, wanted, "{commands:?}");
        assert_eq!(
            animator_kept(&live, &ids),
            before,
            "a refused batch changes nothing: {wanted:?}"
        );
        // `kept` draws a frame; the control draws as many.
        for _ in 0..2 {
            animator_kept(&control, &ids);
        }
        // `go` stayed off: the instance runs on as the control does.
        let targets = (animator.handles(&live), animator.handles(&control));
        let keys = animator.keys();
        for step in 0..30 {
            live.instance.advance_default(1.0 / 60.0);
            let ours = MotionFrame::of(&live, &targets.0, &keys);
            control.instance.advance_default(1.0 / 60.0);
            let expected = MotionFrame::of(&control, &targets.1, &keys);
            assert_eq!(ours.difference(&expected), None, "{wanted:?}, step {step}");
            assert_eq!(
                animator_states(&live, ANIMATOR),
                animator_states(&control, ANIMATOR),
                "{wanted:?}, step {step}"
            );
        }
    }
}

/// An animator rebuilds nothing as it plays, takes inputs and changes
/// state.
#[test]
fn an_animator_plays_with_no_rebuild() {
    let animator = every_part();
    let live = Live::load(&animator.bytes()).expect("the fixture loads");
    live.apply(&animator.made_and_played())
        .expect("the animator plays");
    live.frame(0.0);
    let before = Artboard::rebuilds();
    for (elapsed, acts) in schedule() {
        act(&live, &animator, ANIMATOR, &acts);
        live.frame(elapsed);
    }
    assert_eq!(Artboard::rebuilds(), before, "no rebuild while it plays");
}

/// The fade an exit of box "c" plays, by command.
const EXIT_FADE: CommandId = ANIMATOR + 500;

/// A fade made as `EXIT_FADE`, then a drop of box "c" with it as its exit.
fn c_leaves() -> Vec<Command> {
    let mut commands = fade(EXIT_FADE, 0, &[0]);
    commands.push(Command::Drop {
        element: ObjectRef::Loaded(BOX_C as u32),
        exit: Some((
            ObjectRef::Id(EXIT_FADE),
            vec![Some(ObjectRef::Loaded(BOX_C as u32))],
        )),
    });
    commands
}

/// An animator binds no state machine to the instance: a move of an element
/// it does not key, and the drop that starts that element's exit, apply
/// while it plays, and it plays on. The file's own machine instance, bound,
/// also follows the drop that starts the same exit (UNIV-8172).
#[test]
fn an_animator_does_not_hold_back_an_unrelated_move_or_exit() {
    // Only boxes "a" and "b" are keyed.
    let animator = two_states_keying(false);
    let bytes = animator.bytes();
    assert_eq!(animator.targets(), [BOX_A, BOX_B]);
    let live = Live::load(&bytes).expect("the fixture loads");
    live.apply(&animator.made_and_played())
        .expect("the animator plays");
    live.frame(1.0 / 60.0);
    live.apply(&[move_to(
        ObjectRef::Loaded(BOX_C as u32),
        ObjectRef::Loaded(3),
        None,
    )])
    .expect("an unrelated move applies");
    live.frame(1.0 / 60.0);
    live.apply(&c_leaves()).expect("an unrelated exit starts");
    live.frame(1.0 / 60.0);
    live.root.with_downcast::<Artboard, _>(|artboard| {
        assert_eq!(artboard.playing_motions(), [ANIMATOR], "it plays on");
    });

    let bound = Live::load(&bytes).expect("the fixture loads");
    let _machine = bound
        .instance
        .state_machine_at(0)
        .expect("the file's machine");
    bound
        .apply(&c_leaves())
        .expect("drop with exit applies under a bound machine");
    bound.frame(1.0 / 60.0);
    assert!(
        bound
            .loaded(BOX_C as usize)
            .with_downcast::<LayoutComponent, _>(LayoutComponent::is_leaving)
            .expect("box c"),
        "box c is leaving under a bound machine"
    );
}

/// A `Play` or a `Bind` that names a leaving box is refused (`Leaving`),
/// as a `Set` is, and changes nothing.
#[test]
fn a_play_or_bind_naming_a_leaving_box_is_refused() {
    let animator = two_states_keying(false);
    let live = Live::load(&animator.bytes()).expect("the fixture loads");
    let mut commands = animator.definition();
    commands.push(animator.play(ANIMATOR, &[1]));
    commands.extend(c_leaves());
    live.apply(&commands).expect("c leaves; the animator plays");
    live.frame(1.0 / 60.0);
    let c = ObjectRef::Loaded(BOX_C as u32);
    let refused = [
        Command::Play {
            motion: EXIT_FADE + 100,
            definition: ObjectRef::Id(animator.machine()),
            targets: vec![Some(ObjectRef::Loaded(BOX_A as u32)), Some(c)],
        },
        Command::Bind {
            motion: ANIMATOR,
            slot: 1,
            object: c,
        },
        Command::Set {
            object: c,
            property: OPACITY,
            value: CommandValue::Number(0.5),
        },
    ];
    for command in refused {
        let kept = animator_kept(&live, &[ANIMATOR, EXIT_FADE + 100]);
        assert_eq!(
            live.apply(std::slice::from_ref(&command))
                .expect_err("refused")
                .problem,
            BatchProblem::Leaving(c),
            "{command:?}"
        );
        assert_eq!(
            animator_kept(&live, &[ANIMATOR, EXIT_FADE + 100]),
            kept,
            "{command:?}"
        );
    }
}

/// Play `animator`, advancing a step of 1/60 s for each of `acts` after
/// setting them, and drop `dropped` before step `drop_at`, when layer
/// `layer` is in state `state`, mixing from `from` when given. Nothing
/// panics; the animator plays on and every value it keys on the others is
/// finite.
fn drop_while_playing(
    animator: &Animator,
    acts: &[Vec<Act>],
    drop_at: usize,
    dropped: u64,
    (layer, state, from): (usize, usize, Option<usize>),
) {
    let live = Live::load(&animator.bytes()).expect("the fixture loads");
    live.apply(&animator.made_and_played())
        .expect("the animator plays");
    let targets = animator.handles(&live);
    for (step, acts) in acts.iter().enumerate() {
        if step == drop_at {
            let states = animator_states(&live, ANIMATOR).expect("an animator");
            assert_eq!(states[layer].0, Some(state), "at the drop: {states:?}");
            if from.is_some() {
                assert_eq!(states[layer].1, from, "at the drop: {states:?}");
            }
            live.apply(&[Command::Drop {
                element: ObjectRef::Loaded(dropped as u32),
                exit: None,
            }])
            .expect("the target drops");
        }
        act(&live, animator, ANIMATOR, acts);
        live.frame(1.0 / 60.0);
    }
    live.root.with_downcast::<Artboard, _>(|artboard| {
        assert_eq!(artboard.playing_motions(), [ANIMATOR], "it plays on");
    });
    for (slot, key) in animator.keys() {
        let Some(object) = targets[slot as usize]
            .as_ref()
            .filter(|object| object.is_alive())
        else {
            continue;
        };
        if CoreRegistry::property_field_id(key as i32) == 2 {
            let value = CoreRegistry::get_double_handle(object, key as i32).expect("a value");
            assert!(value.is_finite(), "slot {slot} key {key}: {value}");
        }
    }
}

/// A target dropped while the animator transitions from the state that
/// keys it: nothing panics, and the animator plays on.
#[test]
fn a_target_dropped_mid_transition_applies_nothing() {
    let acts: Vec<Vec<Act>> = (0..60)
        .map(|step| {
            if step == 10 {
                vec![Act::Bool(0, true)]
            } else {
                Vec::new()
            }
        })
        .collect();
    // Box "b" is keyed by both states; the transition takes 200 ms.
    drop_while_playing(&two_states(), &acts, 14, BOX_B, (0, 2, Some(1)));
}

/// A target dropped while a one-dimensional blend keys it: nothing panics,
/// and the animator plays on.
#[test]
fn a_target_dropped_under_a_blend_applies_nothing() {
    let acts: Vec<Vec<Act>> = (0..80)
        .map(|step| match step {
            // The blend is left when `go` is off; `jump` once the
            // transition `go` starts has ended.
            2 => vec![Act::Bool(0, true)],
            25 => vec![Act::Fire(2), Act::Number(1, 0.5)],
            _ => Vec::new(),
        })
        .collect();
    // In the blend of animations 0 and 2, from a reset, by step 40;
    // animation 0 keys box "b".
    drop_while_playing(&every_part(), &acts, 40, BOX_B, (0, 4, None));
}

// ---- A host's machine bound before an animator's batch ----

/// flex_row, the cubic (`CUBIC`), and a machine with a click listener on
/// each box, "a", "b" and "c", firing an event of its box's name: the
/// machine the stage 2 oracle binds hears the boxes. It has no animator
/// records: the animators are made by command.
fn listened_row() -> Vec<u8> {
    use crate::mechanical_port::source::listener_type::ListenerType;
    use V::*;
    let mut b = Animator {
        records: Vec::new(),
    }
    .bytes();
    for name in ["a", "b", "c"] {
        obj(&mut b, "Event", &[("name", S(name)), ("parentId", U(0))]);
    }
    obj(&mut b, "StateMachine", &[("name", S("taps"))]);
    for (target, event) in [BOX_A, BOX_B, BOX_C].into_iter().zip(CUBIC + 1..) {
        obj(&mut b, "StateMachineListener", &[("targetId", U(target))]);
        obj(
            &mut b,
            "ListenerInputType",
            &[("listenerTypeValue", U(ListenerType::Click as u64))],
        );
        obj(&mut b, "ListenerFireEvent", &[("eventId", U(event))]);
    }
    obj(&mut b, "StateMachineLayer", &[]);
    for state in ["EntryState", "AnyState", "ExitState"] {
        obj(&mut b, state, &[]);
    }
    b
}

/// Stage 2's oracle (`bound_before_equals_bound_after`) for this stage's
/// commands: a machine bound to the instance before a batch equals one
/// bound right after it, for a linear `Play`, an animator's parts and its
/// `Play`, a `Bind`, an `Input`, a `Fire` and an `End`. Each keys box "b"'s
/// rotation or box "a"'s CSS width, which move what the listeners hit. None
/// is refused.
#[test]
fn a_machine_bound_before_an_animator_batch_equals_one_bound_after_it() {
    use super::super::machine_tests::{
        Outcome, bind, bound_before_equals_bound_after, run_frames, tap,
    };
    let bytes = listened_row();
    {
        let live = Live::load(&bytes).expect("the listened row");
        let machine = bind(&live);
        run_frames(&live, &machine);
        assert_eq!(tap(&machine, 60.0, 20.0), ["b"], "a tap on b");
    }
    let every = every_part();
    let two = two_states_keying(false);
    let linear = Animator {
        records: first_animation(),
    };
    let mut linear_played = linear.definition();
    linear_played.push(Command::Play {
        motion: ANIMATOR,
        definition: ObjectRef::Id(Animator::id(0)),
        targets: linear
            .targets()
            .iter()
            .map(|index| Some(ObjectRef::Loaded(*index as u32)))
            .collect(),
    });
    let mut b_left_empty = two.definition();
    b_left_empty.push(two.play(ANIMATOR, &[1]));
    let cases: Vec<(&str, Vec<Command>, Vec<Command>)> = vec![
        ("linear play", Vec::new(), linear_played),
        ("animator play", Vec::new(), every.made_and_played()),
        (
            "bind",
            b_left_empty,
            vec![Command::Bind {
                motion: ANIMATOR,
                slot: 1,
                object: ObjectRef::Loaded(BOX_B as u32),
            }],
        ),
        (
            "input",
            every.made_and_played(),
            vec![
                Act::Bool(0, true).command(&every, ANIMATOR),
                Act::Number(1, 0.7).command(&every, ANIMATOR),
            ],
        ),
        (
            "fire",
            every.made_and_played(),
            vec![Act::Fire(2).command(&every, ANIMATOR)],
        ),
        (
            "end",
            every.made_and_played(),
            vec![Command::End { motion: ANIMATOR }],
        ),
    ];
    for (label, before, batch) in cases {
        let build = || {
            let live = Live::load(&bytes)
                .ok_or_else(|| Unwritable::Other("the listened row does not load".into()))?;
            if !before.is_empty() {
                live.apply(&before)
                    .map_err(|error| Unwritable::Other(format!("before the batch: {error}")))?;
            }
            Ok(live)
        };
        match bound_before_equals_bound_after(&build, &batch) {
            Ok(Outcome::Same) => {}
            Ok(outcome) => panic!("{label}: {outcome:?}"),
            Err(error) => panic!("{label}: {error:?}"),
        }
    }
}

/// `StateTransition.isHold` (60023) is accepted only on the command route
/// (`part_supports_property`), leaving `CoreRegistry::object_supports_property`
/// unchanged for Rive-made files. A file's key frame on 60023 is dropped at
/// import, and `CoreRegistry::object_supports_property` reports false for both
/// `StateTransition` and objects in the artboard table.
#[test]
fn a_files_key_on_is_hold_is_dropped_at_import() {
    use crate::mechanical_port::source::{
        animation::{
            keyed_object::KeyedObject, linear_animation::LinearAnimation,
            state_transition::StateTransition,
        },
        generated::animation::state_transition_base::StateTransitionBase,
    };
    use V::*;
    let mut animator = two_states();
    let at = animator
        .records
        .iter()
        .position(|(kind, _)| *kind == "StateMachine")
        .expect("a machine");
    animator.records.splice(
        at..at,
        [
            animation("hold key", 60, 60, 0),
            keyed_object(BOX_A),
            keyed_property(StateTransition::IS_HOLD_PROPERTY_KEY),
            record(
                "KeyFrameBool",
                &[
                    ("frame", U(30)),
                    ("value", B(true)),
                    ("interpolationType", U(0)),
                ],
            ),
        ],
    );
    let live = Live::load(&animator.bytes()).expect("the fixture loads");

    let table = live.table();
    assert!(
        table
            .iter()
            .flatten()
            .all(|object| !object.is_type_of(StateTransitionBase::TYPE_KEY)),
        "a transition took a place in the object table"
    );
    let key = u32::from(StateTransition::IS_HOLD_PROPERTY_KEY);
    assert!(
        !CoreRegistry::object_supports_property(&StateTransition::default(), key),
        "CoreRegistry::object_supports_property stays unchanged for isHold"
    );
    assert!(
        !live
            .loaded(BOX_A as usize)
            .with(|object| CoreRegistry::object_supports_property(object, key))
            .expect("box a")
    );

    let animation = live
        .root
        .with_downcast::<Artboard, _>(|artboard| artboard.animation_named("hold key"))
        .flatten()
        .expect("the keyed animation");
    let kept: Vec<usize> = animation
        .with_downcast::<LinearAnimation, _>(|animation| {
            animation
                .keyed_objects()
                .iter()
                .map(|keyed| {
                    keyed
                        .with_downcast::<KeyedObject, _>(KeyedObject::num_keyed_properties)
                        .expect("a keyed object")
                })
                .collect()
        })
        .expect("a linear animation");
    assert_eq!(kept, vec![0], "the isHold key is dropped at import");
}

// ---- A batch cut short, a part's owner, a bind mid-play ----

/// A batch the reader stopped at a refused command is refused at that
/// command. No check that reads the whole batch judges it by what the
/// refused command kept the reader from reading, which could name an
/// earlier command: that each layer has an entry state, each transition a
/// state to go to, each condition an input, each keyed property its
/// frames, each animation its time, and each target of a `Play` the keys
/// of what it plays. Each batch without its refused command is accepted.
#[test]
fn a_batch_cut_short_is_refused_where_it_was_cut() {
    let bytes = Animator {
        records: Vec::new(),
    }
    .bytes();
    const D: CommandId = 9000;
    let refused = || Command::Set {
        object: ObjectRef::Loaded(9_999),
        property: OPACITY,
        value: CommandValue::Number(1.0),
    };
    let no_such = Live::load(&bytes)
        .expect("the fixture loads")
        .apply(&[refused()])
        .expect_err("refused alone")
        .problem;
    let to = |id: CommandId, state: u32| {
        set(
            id,
            "StateTransition",
            "stateToId",
            CommandValue::Unsigned(state),
        )
    };
    let mut played = keying(D, 0, &[0], key("LayoutCssStyle", "width"));
    played.push(play(D + 100, D, &[Some(ObjectRef::Loaded(BOX_A as u32))]));
    let cut_at = played.len();
    played.push(refused());
    played.push(set(
        D + 2,
        "KeyedProperty",
        "propertyKey",
        CommandValue::Unsigned(OPACITY.into()),
    ));
    let cases: Vec<(&str, Vec<Command>, usize, BatchProblem)> = vec![
        (
            "a transition's state set after a refused set",
            vec![
                part(D, "StateMachine"),
                part(D + 1, "StateMachineLayer"),
                part(D + 2, "EntryState"),
                part(D + 3, "StateTransition"),
                Command::Set {
                    object: ObjectRef::Id(D + 3),
                    property: key("StateTransition", "interpolatorId"),
                    value: CommandValue::Id(ObjectRef::Loaded(BOX_A as u32)),
                },
                to(D + 3, 0),
            ],
            4,
            BatchProblem::WrongKind {
                property: key("StateTransition", "interpolatorId"),
                kind: kind("LayoutComponent"),
            },
        ),
        (
            "a layer's entry made after a refused command",
            vec![
                part(D, "StateMachine"),
                part(D + 1, "StateMachineLayer"),
                refused(),
                part(D + 2, "EntryState"),
            ],
            2,
            no_such.clone(),
        ),
        (
            "a condition's input set after a refused command",
            vec![
                part(D, "StateMachine"),
                part(D + 1, "StateMachineBool"),
                part(D + 2, "StateMachineLayer"),
                part(D + 3, "EntryState"),
                part(D + 4, "StateTransition"),
                to(D + 4, 0),
                part(D + 5, "TransitionBoolCondition"),
                refused(),
                set(
                    D + 5,
                    "TransitionInputCondition",
                    "inputId",
                    CommandValue::Unsigned(0),
                ),
            ],
            7,
            no_such.clone(),
        ),
        (
            "a keyed property's frame made after a refused command",
            vec![
                part(D, "LinearAnimation"),
                part(D + 1, "KeyedObject"),
                part(D + 2, "KeyedProperty"),
                set(
                    D + 2,
                    "KeyedProperty",
                    "propertyKey",
                    CommandValue::Unsigned(OPACITY.into()),
                ),
                refused(),
                part(D + 3, "KeyFrameDouble"),
            ],
            4,
            no_such.clone(),
        ),
        (
            "a loop's length set after a refused command",
            vec![
                part(D, "LinearAnimation"),
                set(D, "LinearAnimation", "duration", CommandValue::Unsigned(0)),
                set(D, "LinearAnimation", "loopValue", CommandValue::Unsigned(1)),
                refused(),
                set(D, "LinearAnimation", "duration", CommandValue::Unsigned(60)),
            ],
            3,
            no_such.clone(),
        ),
        (
            "a played key set after a refused command",
            played,
            cut_at,
            no_such.clone(),
        ),
    ];
    for (label, batch, at, wanted) in cases {
        let live = Live::load(&bytes).expect("the fixture loads");
        let error = live.apply(&batch).expect_err("refused");
        assert_eq!((error.command, error.problem), (at, wanted), "{label}");
        let mut whole = batch;
        whole.remove(at);
        Live::load(&bytes)
            .expect("the fixture loads")
            .apply(&whole)
            .unwrap_or_else(|error| panic!("{label}, without the refused command: {error:?}"));
    }
}

/// On a batch cut short, every check the commands already read decide still
/// runs, so an earlier command that is already wrong is the one named:
/// whether the motion is an animator, an input's kind and value, whether a
/// part made is an input, a keyed property closed with no frames, and a
/// layer closed with no entry state. An input the batch has not made yet,
/// of a machine still open, waits: a later create could make it.
#[test]
fn a_batch_cut_short_names_an_earlier_command_already_wrong() {
    let bytes = Animator {
        records: Vec::new(),
    }
    .bytes();
    const D: CommandId = 9000;
    const MOTION: CommandId = D + 10;
    let refused = || Command::Set {
        object: ObjectRef::Loaded(9_999),
        property: OPACITY,
        value: CommandValue::Number(1.0),
    };
    let no_such = Live::load(&bytes)
        .expect("the fixture loads")
        .apply(&[refused()])
        .expect_err("refused alone")
        .problem;
    let play = Command::Play {
        motion: MOTION,
        definition: ObjectRef::Id(D),
        targets: Vec::new(),
    };
    let input = |input: CommandId, value: CommandValue| Command::Input {
        motion: MOTION,
        input,
        value,
    };
    let fire = |input: CommandId| Command::Fire {
        motion: MOTION,
        input,
    };
    // A machine with one input of `kind`, a layer and its entry, played.
    let machine = |kind: &str| {
        vec![
            part(D, "StateMachine"),
            part(D + 1, kind),
            part(D + 2, "StateMachineLayer"),
            part(D + 3, "EntryState"),
            play.clone(),
        ]
    };
    let with = |mut batch: Vec<Command>, more: Vec<Command>| {
        batch.extend(more);
        batch.push(refused());
        batch
    };
    let linear = vec![part(D, "LinearAnimation"), play.clone()];
    let cases: Vec<(&str, Vec<Command>, usize, BatchProblem)> = vec![
        (
            "an input to a linear motion",
            with(linear.clone(), vec![input(D, CommandValue::Bool(true))]),
            2,
            BatchProblem::NotAnAnimator(MOTION),
        ),
        (
            "a fire to a linear motion",
            with(linear, vec![fire(D)]),
            2,
            BatchProblem::NotAnAnimator(MOTION),
        ),
        (
            "a number to a bool",
            with(
                machine("StateMachineBool"),
                vec![input(D + 1, CommandValue::Number(1.0))],
            ),
            5,
            BatchProblem::WrongInputKind(D + 1),
        ),
        (
            "a fire of a bool",
            with(machine("StateMachineBool"), vec![fire(D + 1)]),
            5,
            BatchProblem::WrongInputKind(D + 1),
        ),
        (
            "a number that is not finite",
            with(
                machine("StateMachineNumber"),
                vec![input(D + 1, CommandValue::Number(f32::NAN))],
            ),
            5,
            BatchProblem::InputNotFinite(D + 1),
        ),
        (
            "a part made that is no input",
            with(
                machine("StateMachineBool"),
                vec![input(D + 2, CommandValue::Bool(true))],
            ),
            5,
            BatchProblem::NotAnInput(D + 2),
        ),
        (
            "a keyed property closed with no frames",
            with(
                vec![
                    part(D, "LinearAnimation"),
                    part(D + 1, "KeyedObject"),
                    part(D + 2, "KeyedProperty"),
                    part(D + 3, "KeyedObject"),
                ],
                Vec::new(),
            ),
            2,
            BatchProblem::NoKeyFrames,
        ),
        (
            "a layer closed with no entry state",
            with(
                vec![
                    part(D, "StateMachine"),
                    part(D + 1, "StateMachineLayer"),
                    part(D + 2, "StateMachineLayer"),
                    part(D + 3, "EntryState"),
                ],
                Vec::new(),
            ),
            1,
            BatchProblem::NoEntryState,
        ),
        (
            "an input not made, of a machine a later machine closed",
            with(
                machine("StateMachineBool"),
                vec![
                    part(D + 20, "StateMachine"),
                    input(D + 21, CommandValue::Bool(true)),
                ],
            ),
            6,
            BatchProblem::NotAnInput(D + 21),
        ),
        (
            "an input not made yet, of a machine still open",
            with(
                machine("StateMachineBool"),
                vec![input(D + 21, CommandValue::Bool(true))],
            ),
            6,
            no_such,
        ),
    ];
    let wrong: Vec<String> = cases
        .into_iter()
        .filter_map(|(label, batch, at, wanted)| {
            let live = Live::load(&bytes).expect("the fixture loads");
            let error = live.apply(&batch).expect_err("refused");
            ((error.command, &error.problem) != (at, &wanted)).then(|| {
                format!(
                    "{label}: command {} {:?}, wanted command {at} {wanted:?}",
                    error.command, error.problem
                )
            })
        })
        .collect();
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// An `Input` or `Fire` naming an id no `Create` could be given is refused
/// where it is, on a batch cut short too: whether a later `Create` could
/// make the id is what a `Create` of it would be told
/// (`MotionPlan::id_refused`, the one answer both ask). Taken by a tree
/// object or an interpolator, made by this batch or an earlier one, dropped
/// by an earlier one, or a motion's id, it never becomes an input.
#[test]
fn an_input_no_create_could_make_is_refused_on_a_batch_cut_short() {
    let bytes = Animator {
        records: Vec::new(),
    }
    .bytes();
    const D: CommandId = 9000;
    const MOTION: CommandId = D + 10;
    const TAKEN: CommandId = 50;
    let refused = || Command::Set {
        object: ObjectRef::Loaded(9_999),
        property: OPACITY,
        value: CommandValue::Number(1.0),
    };
    let no_such = Live::load(&bytes)
        .expect("the fixture loads")
        .apply(&[refused()])
        .expect_err("refused alone")
        .problem;
    let input = |input: CommandId| Command::Input {
        motion: MOTION,
        input,
        value: CommandValue::Bool(true),
    };
    let fire = |input: CommandId| Command::Fire {
        motion: MOTION,
        input,
    };
    let a_box = || create(TAKEN, LAYOUT_COMPONENT, ObjectRef::Loaded(BOX_A as u32));
    // A box an earlier batch makes whole, after box "a" in flex_row's row.
    let a_whole_box = || box_commands(TAKEN, ObjectRef::Loaded(3), Some(ObjectRef::Loaded(6)), 0);
    // `made`, then an open machine with a layer and its entry, played as
    // `MOTION`, then `last`, then the refused command.
    let batch = |made: Vec<Command>, last: Command| {
        let mut batch = made;
        batch.extend([
            part(D, "StateMachine"),
            part(D + 1, "StateMachineLayer"),
            part(D + 2, "EntryState"),
            Command::Play {
                motion: MOTION,
                definition: ObjectRef::Id(D),
                targets: Vec::new(),
            },
            last,
            refused(),
        ]);
        batch
    };
    let cases: Vec<(&str, Vec<Vec<Command>>, Vec<Command>, usize, BatchProblem)> = vec![
        (
            "a box this batch made",
            Vec::new(),
            batch(vec![a_box()], input(TAKEN)),
            5,
            BatchProblem::NotAnInput(TAKEN),
        ),
        (
            "a fire of a box this batch made",
            Vec::new(),
            batch(vec![a_box()], fire(TAKEN)),
            5,
            BatchProblem::NotAnInput(TAKEN),
        ),
        (
            "an interpolator this batch made",
            Vec::new(),
            batch(vec![part(TAKEN, "CubicEaseInterpolator")], input(TAKEN)),
            5,
            BatchProblem::NotAnInput(TAKEN),
        ),
        (
            "the motion's own id",
            Vec::new(),
            batch(Vec::new(), input(MOTION)),
            4,
            BatchProblem::NotAnInput(MOTION),
        ),
        (
            "a box an earlier batch made",
            vec![a_whole_box()],
            batch(Vec::new(), input(TAKEN)),
            4,
            BatchProblem::NotAnInput(TAKEN),
        ),
        (
            "an id an earlier batch dropped",
            vec![
                a_whole_box(),
                vec![Command::Drop {
                    element: ObjectRef::Id(TAKEN),
                    exit: None,
                }],
            ],
            batch(Vec::new(), fire(TAKEN)),
            4,
            BatchProblem::NotAnInput(TAKEN),
        ),
        (
            "a motion an earlier batch plays",
            vec![vec![
                part(10, "LinearAnimation"),
                Command::Play {
                    motion: TAKEN,
                    definition: ObjectRef::Id(10),
                    targets: Vec::new(),
                },
            ]],
            batch(Vec::new(), input(TAKEN)),
            4,
            BatchProblem::NotAnInput(TAKEN),
        ),
        (
            "an id free, of a machine still open",
            Vec::new(),
            batch(Vec::new(), input(MOTION + 10)),
            5,
            no_such,
        ),
    ];
    let wrong: Vec<String> = cases
        .into_iter()
        .filter_map(|(label, setup, batch, at, wanted)| {
            let live = Live::load(&bytes).expect("the fixture loads");
            for earlier in &setup {
                live.apply(earlier)
                    .unwrap_or_else(|error| panic!("{label}: an earlier batch: {error:?}"));
            }
            let error = live.apply(&batch).expect_err("refused");
            ((error.command, &error.problem) != (at, &wanted)).then(|| {
                format!(
                    "{label}: command {} {:?}, wanted command {at} {wanted:?}",
                    error.command, error.problem
                )
            })
        })
        .collect();
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// A machine's layers are held to the bound a file's machine is held to at
/// import (`layer_count_fits`, the one judge): a batch is refused
/// (`TooManyLayers`) at the first layer past it. Exercised at the function
/// `check_machines` asks, on a machine's layer positions, so the test makes
/// no 65,536 layers; a batch that does takes close to a second to check.
#[test]
fn a_machine_is_refused_at_its_first_layer_past_the_bound() {
    use super::super::super::artboard_commands::artboard_motions::{MAX_LAYERS, layer_past_bound};
    // A machine at 1, each layer followed by its entry state.
    let layer_at = |layer: usize| 2 + 2 * layer;
    let at_bound: Vec<usize> = (0..MAX_LAYERS).map(layer_at).collect();
    assert_eq!(layer_past_bound(&[]), None);
    assert_eq!(layer_past_bound(&at_bound), None);
    let mut past = at_bound;
    past.push(layer_at(MAX_LAYERS));
    past.push(layer_at(MAX_LAYERS + 1));
    assert_eq!(layer_past_bound(&past), Some(layer_at(MAX_LAYERS)));
}

/// Of two commands that give one id, the later is refused, whichever is the
/// `Play` and whichever the `Create`: each is judged against the commands
/// before it through `IdMark::give`. A `Play` is never refused for a `Create`
/// the reader has not read.
#[test]
fn the_later_of_a_play_and_a_create_of_one_id_is_refused() {
    let bytes = Animator {
        records: Vec::new(),
    }
    .bytes();
    const EARLIER: CommandId = 8000;
    const D: CommandId = 9000;
    const MOTION: CommandId = 9010;
    let refused = || Command::Set {
        object: ObjectRef::Loaded(9_999),
        property: OPACITY,
        value: CommandValue::Number(1.0),
    };
    let no_such = Live::load(&bytes)
        .expect("the fixture loads")
        .apply(&[refused()])
        .expect_err("refused alone")
        .problem;
    let play_as = |motion: CommandId| Command::Play {
        motion,
        definition: ObjectRef::Id(D),
        targets: Vec::new(),
    };
    let a_box = |id: CommandId| create(id, LAYOUT_COMPONENT, ObjectRef::Loaded(BOX_A as u32));
    let cases: Vec<(&str, Vec<Command>, usize, BatchProblem)> = vec![
        (
            "a part made after the play",
            vec![
                part(D, "LinearAnimation"),
                play_as(MOTION),
                part(MOTION, "LinearAnimation"),
            ],
            2,
            BatchProblem::IdNotAboveMark {
                id: MOTION,
                mark: MOTION,
            },
        ),
        (
            "a box made after the play",
            vec![part(D, "LinearAnimation"), play_as(MOTION), a_box(MOTION)],
            2,
            BatchProblem::IdNotAboveMark {
                id: MOTION,
                mark: MOTION,
            },
        ),
        (
            "a part made before the play",
            vec![
                part(EARLIER, "LinearAnimation"),
                part(D, "LinearAnimation"),
                play_as(EARLIER),
            ],
            2,
            BatchProblem::IdNotAboveMark {
                id: EARLIER,
                mark: D,
            },
        ),
        (
            "a box made before the play",
            vec![a_box(EARLIER), part(D, "LinearAnimation"), play_as(EARLIER)],
            2,
            BatchProblem::IdNotAboveMark {
                id: EARLIER,
                mark: D,
            },
        ),
        (
            "a box made after the cut",
            vec![
                part(D, "LinearAnimation"),
                play_as(MOTION),
                refused(),
                a_box(MOTION),
            ],
            2,
            no_such,
        ),
    ];
    let wrong: Vec<String> = cases
        .into_iter()
        .filter_map(|(label, batch, at, wanted)| {
            let live = Live::load(&bytes).expect("the fixture loads");
            let error = live.apply(&batch).expect_err("refused");
            ((error.command, &error.problem) != (at, &wanted)).then(|| {
                format!(
                    "{label}: command {} {:?}, wanted command {at} {wanted:?}",
                    error.command, error.problem
                )
            })
        })
        .collect();
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// A key frame belongs to the keyed property `create` gives it: the latest
/// made before it in the animation's stack. A machine made between the two
/// is of the other stack and ends nothing there, so the keyed property has
/// its frames.
#[test]
fn a_machine_between_a_keyed_property_and_its_frames_ends_nothing() {
    let live = Live::load(
        &Animator {
            records: Vec::new(),
        }
        .bytes(),
    )
    .expect("the fixture loads");
    let batch = vec![
        part(9000, "LinearAnimation"),
        set(9000, "LinearAnimation", "fps", CommandValue::Unsigned(60)),
        set(
            9000,
            "LinearAnimation",
            "duration",
            CommandValue::Unsigned(60),
        ),
        part(9001, "KeyedObject"),
        set(9001, "KeyedObject", "objectId", CommandValue::Unsigned(0)),
        part(9002, "KeyedProperty"),
        set(
            9002,
            "KeyedProperty",
            "propertyKey",
            CommandValue::Unsigned(OPACITY.into()),
        ),
        part(9003, "StateMachine"),
        part(9004, "KeyFrameDouble"),
        set(9004, "KeyFrame", "frame", CommandValue::Unsigned(0)),
        set(9004, "KeyFrameDouble", "value", CommandValue::Number(1.0)),
        part(9005, "KeyFrameDouble"),
        set(9005, "KeyFrame", "frame", CommandValue::Unsigned(60)),
        set(9005, "KeyFrameDouble", "value", CommandValue::Number(0.0)),
        play(9100, 9000, &[Some(ObjectRef::Loaded(BOX_A as u32))]),
    ];
    live.apply(&batch)
        .expect("the frames belong to their keyed property");
}

/// A one-dimensional blend on `mix`, from a reset: at 0 it plays "turn",
/// box "b"'s rotation from 0 to 1 over a second (slot 1); at 1, "fade",
/// box "a"'s opacity (slot 0). The reset returns what "turn" keys to its
/// first frame.
fn reset_blend() -> Animator {
    use V::*;
    Animator {
        records: vec![
            animation("fade", 60, 30, 1),
            keyed_object(BOX_A),
            keyed_property(OPACITY),
            frame_at(0, 0.5),
            frame_at(30, 0.9),
            animation("turn", 60, 60, 0),
            keyed_object(BOX_B),
            keyed_property(key("LayoutComponent", "rotation")),
            frame_at(0, 0.0),
            frame_at(60, 1.0),
            record("StateMachine", &[("name", S("m"))]),
            record("StateMachineNumber", &[("name", S("mix"))]),
            record("StateMachineLayer", &[("name", S("main"))]),
            record("EntryState", &[]),
            record("StateTransition", &[("stateToId", U(1))]),
            record("BlendState1DInput", &[("inputId", U(0)), ("flags", U(2))]),
            record(
                "BlendAnimation1D",
                &[("animationId", U(1)), ("value", F(0.0))],
            ),
            record(
                "BlendAnimation1D",
                &[("animationId", U(0)), ("value", F(1.0))],
            ),
        ],
    }
}

/// Play `animator` on two instances of its file: on one with every slot
/// filled at `Play`, on the other with `slot` left empty and filled by a
/// `Bind` before step `bind_at`; each step's `acts` are set before it. The
/// first difference from the bind on, in words, or None.
fn bound_late_differs(
    animator: &Animator,
    slot: u32,
    bind_at: usize,
    acts: &[Vec<Act>],
) -> Option<String> {
    let bytes = animator.bytes();
    let early = Live::load(&bytes).expect("the fixture loads");
    early
        .apply(&animator.made_and_played())
        .expect("the animator plays");
    let late = Live::load(&bytes).expect("the fixture loads");
    let mut commands = animator.definition();
    commands.push(animator.play(ANIMATOR, &[slot]));
    late.apply(&commands).expect("the animator plays");
    let keys = animator.keys();
    let target = animator.targets()[slot as usize];
    for (step, acts) in acts.iter().enumerate() {
        if step == bind_at {
            late.apply(&[Command::Bind {
                motion: ANIMATOR,
                slot,
                object: ObjectRef::Loaded(target as u32),
            }])
            .expect("the slot binds");
        }
        for live in [&early, &late] {
            act(live, animator, ANIMATOR, acts);
            live.instance.advance_default(1.0 / 60.0);
        }
        if step < bind_at {
            continue;
        }
        let expected = MotionFrame::of(&early, &animator.handles(&early), &keys);
        let frame = MotionFrame::of(&late, &animator.handles(&late), &keys);
        if let Some(difference) = frame.difference(&expected) {
            return Some(format!("step {step}: {difference}"));
        }
        let states = (
            animator_states(&late, ANIMATOR),
            animator_states(&early, ANIMATOR),
        );
        if states.0 != states.1 {
            return Some(format!(
                "step {step}: states {:?} vs {:?}",
                states.0, states.1
            ));
        }
    }
    None
}

/// An animator whose slot is bound mid-play equals one played with the
/// slot filled from the start, from the bind on: in a blend state from a
/// reset, whose reset was written before the slot had an object; mid
/// transition, whose reset was written at its start, for a slot only the
/// state it goes to keys; and in a plain state, which writes nothing from
/// its targets.
#[test]
fn a_bind_mid_play_equals_a_slot_filled_at_play() {
    let at = |step: usize, acts: Vec<Act>| -> Vec<Vec<Act>> {
        (0..60)
            .map(|each| {
                if each == step {
                    acts.clone()
                } else {
                    Vec::new()
                }
            })
            .collect()
    };
    // In the blend by step 1, at `mix` 0; at `mix` 1 from step 31, which
    // returns box "b"'s rotation to its first frame.
    assert_eq!(
        bound_late_differs(&reset_blend(), 1, 1, &at(31, vec![Act::Number(0, 1.0)])),
        None,
        "a blend state from a reset"
    );
    // `go` on at step 10 starts the 200 ms transition to animation 1, the
    // only one keying box "c" (slot 2), bound four steps in.
    assert_eq!(
        bound_late_differs(&two_states(), 2, 14, &at(10, vec![Act::Bool(0, true)])),
        None,
        "mid transition"
    );
    assert_eq!(
        bound_late_differs(&two_states(), 1, 5, &at(30, vec![Act::Bool(0, true)])),
        None,
        "a plain state"
    );
}

/// Every struct made for a Rive-made file that this PR's diff touches (plus
/// `LinearAnimationInstance`) keeps its exact `origin/main` (`4d8fcc6d46`)
/// size: no field is added to any instance or definition struct.
#[test]
fn rive_file_structs_match_main_sizes() {
    use crate::mechanical_port::source::animation::{
        animation_reset::AnimationReset,
        animation_state_instance::AnimationStateInstance,
        blend_animation::BlendAnimation,
        blend_animation_1d::BlendAnimation1D,
        blend_animation_direct::BlendAnimationDirect,
        blend_state_1d_input::BlendState1DInput,
        blend_state_1d_instance::BlendState1DInstance,
        blend_state_1d_viewmodel::BlendState1DViewModel,
        blend_state_direct::BlendStateDirect,
        blend_state_direct_instance::BlendStateDirectInstance,
        blend_state_instance::{BlendStateAnimationInstance, BlendStateInstance},
        linear_animation_instance::LinearAnimationInstance,
        state_instance::{RuntimeStateInstanceHandle, StateInstance},
        state_machine_instance::{StateMachineInstance, StateMachineLayerInstance},
    };
    use crate::mechanical_port::source::artboard::{Artboard, ArtboardInstance};
    use std::mem::size_of;

    assert_eq!(size_of::<StateMachineInstance>(), 512);
    assert_eq!(size_of::<StateMachineLayerInstance>(), 200);
    assert_eq!(
        size_of::<BlendState1DInstance<BlendState1DInput, BlendAnimation1D>>(),
        120
    );
    assert_eq!(
        size_of::<BlendState1DInstance<BlendState1DViewModel, BlendAnimation1D>>(),
        120
    );
    assert_eq!(
        size_of::<BlendStateDirectInstance<BlendStateDirect, BlendAnimationDirect>>(),
        56
    );
    assert_eq!(
        size_of::<BlendStateInstance<BlendState1DInput, BlendAnimation1D>>(),
        56
    );
    assert_eq!(
        size_of::<BlendStateAnimationInstance<BlendAnimation1D>>(),
        128
    );
    assert_eq!(size_of::<AnimationStateInstance>(), 144);
    assert_eq!(size_of::<LinearAnimationInstance>(), 112);
    assert_eq!(size_of::<AnimationReset>(), 32);
    assert_eq!(size_of::<BlendAnimation>(), 48);
    assert_eq!(size_of::<BlendState1DInput>(), 152);
    assert_eq!(size_of::<BlendState1DViewModel>(), 152);
    assert_eq!(size_of::<StateInstance>(), 8);
    assert_eq!(size_of::<RuntimeStateInstanceHandle>(), 16);
    // Storing `artboard_hosts`, `host_data_context_consumers`, and
    // `advancing_components` as `Rc<Vec<T>>` (8 bytes each) instead of
    // `Rc<[T]>` (16 bytes each) shrinks `Artboard` by 24 bytes (UNIV-8216),
    // and keeping `solved_margin: [f32; 4]` on `LayoutComponent` adds 16 bytes
    // (UNIV-8211, UNIV-8266).
    assert_eq!(size_of::<Artboard>(), 2128);
    assert_eq!(size_of::<ArtboardInstance>(), 2152);
}
