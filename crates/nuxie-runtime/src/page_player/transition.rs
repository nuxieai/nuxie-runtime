//! CSS transitions on a host driver's writes (CSS Transitions 1, section 3,
//! "Starting of transitions").
//!
//! A `PropertyTransition` record under an object (`crate::property_transition`)
//! makes the driver's `set_number` and `set_color` of that property ease from
//! the value shown to the value written, over the record's length, after its
//! delay, along its curve. The player holds the transitions that are
//! running and ticks them once per step, before the playback advance, so an
//! animation keying the same property applies after the tick and is what
//! shows, as CSS has it; the transition keeps running under it and shows
//! again when the animation stops keying the property. A change made by an
//! animation, a bind or a batch of commands never starts a transition: only
//! the driver's value writes reach [`Transitions::write`].
//!
//! Nothing runs per step while no transition is running: the tick visits the
//! running list only. A write looks for its record in its artboard's list of
//! `PropertyTransition` records, which the artboard derives with its other
//! lists (`Artboard::property_transitions`), and reads the record's numbers
//! then; the running transition keeps the numbers it started with.
//!
//! A write lands at once, as CSS starts no transition, when its object has no
//! before-change style: the record was attached since the player's last
//! presented step (a row mounted, an instance replaced, a record created by
//! command), or the object is hidden now or was shown since that step (a
//! `display` or a row waking in the same step). It also lands at once under
//! reduced motion for a record marked `reducible`, and when the record's
//! combined length is not above zero. A reset under the object and a live
//! move's flight carrying its instance land a running transition at its end,
//! and so does the next tick once its object is hidden or no record names
//! its property any more (CSS's cancel, rule 3).
//! A transition that ran to its end is remembered until a write of another
//! value, so a write of that end again starts none (rules 1 and 2).
use crate::live_move::{Driven, blend_color, effectively_hidden};
use crate::mechanical_port::source::animation::keyframe_interpolator::{
    transform_occurrence, transform_value_occurrence,
};
use crate::mechanical_port::source::generated::animation::cubic_value_interpolator_base::CubicValueInterpolatorBase;
use crate::property_transition::PropertyTransition;
use crate::spring_interpolator::{
    Spring, SpringInterpolator, physics_progress_from, rest_time_from,
};
use crate::{CoreHandle, RuntimeArtboardInstanceHandle};
use std::cell::Cell;

thread_local! {
    /// The presentation clock: one tick for every presented step of any
    /// player on this thread. It starts at 1, so 0 means "never".
    static PRESENTATIONS: Cell<u64> = const { Cell::new(1) };
}

/// The presentation clock now. A record stamps it when attached, and a box
/// when it is shown after being hidden; a player compares the stamps with
/// the value its last presented step left.
pub(crate) fn presentation() -> u64 {
    PRESENTATIONS.with(Cell::get)
}

/// A player's step is presented: the clock moves on, and what is stamped
/// from now on happened after it. Returns the new value.
fn present() -> u64 {
    PRESENTATIONS.with(|clock| {
        let next = clock.get() + 1;
        clock.set(next);
        next
    })
}

/// One running transition of one property.
struct Running {
    target: CoreHandle,
    key: u16,
    start: Driven,
    end: Driven,
    /// CSS's reversing-adjusted start value.
    reversing_start: Driven,
    /// CSS's reversing shortening factor.
    shortening: f32,
    /// Seconds since the write that started it.
    elapsed: f32,
    /// Seconds before the easing starts; negative starts it that far in.
    delay: f32,
    /// The easing's length in seconds, already shortened.
    duration: f32,
    curve: Option<CoreHandle>,
    /// The curve's physics form, when it is a spring in that form.
    physics: Option<Physics>,
    reducible: bool,
    /// The share of the way per second it starts with: zero but for a
    /// spring given a new end while it ran ([`retarget_speed`]).
    start_speed: f32,
}

/// A spring's physics form (`crate::spring_interpolator`), as a transition
/// starts with it: it plays in real time and runs until it rests, so its
/// length is its rest time, not the record's `duration`.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Physics {
    stiffness: f32,
    damping: f32,
    mass: f32,
}

impl Physics {
    /// Its length in seconds when it starts at `speed` shares of the way
    /// per second: its rest time from that start, or `otherwise` for a
    /// spring that never rests (no damping), which then moves to its end
    /// there, as a key's segment shorter than the rest time does.
    fn length(&self, speed: f32, otherwise: f32) -> f32 {
        let rest = rest_time_from(self.stiffness, self.damping, self.mass, speed);
        if rest.is_finite() {
            rest as f32
        } else {
            otherwise
        }
    }

    /// Its share of the way `seconds` after it starts at `speed`.
    fn progress(&self, speed: f32, seconds: f32) -> f32 {
        physics_progress_from(self.stiffness, self.damping, self.mass, speed, seconds)
    }
}

/// A record's numbers, read when a write starts a transition: the running
/// transition keeps them.
#[derive(Clone)]
struct Timing {
    /// Seconds, not below zero: the record's `duration`, or a physics
    /// spring's rest time.
    duration: f32,
    delay: f32,
    curve: Option<CoreHandle>,
    /// The curve is a spring, in either form.
    spring: bool,
    physics: Option<Physics>,
    reducible: bool,
}

impl Timing {
    /// The numbers of the `PropertyTransition` record `record` and of its
    /// curve. A physics spring's length is its rest time (from rest), and
    /// the record's `duration` only where it never rests.
    fn of(record: &CoreHandle) -> Option<Self> {
        let (duration, delay, curve, reducible) =
            record.with_downcast::<PropertyTransition, _>(|record| {
                (
                    record.duration().max(0.0),
                    record.delay(),
                    record.interpolator(),
                    record.reducible(),
                )
            })?;
        Some(Self::new(duration, delay, curve, reducible))
    }

    /// The timing a record gives with these numbers, its curve read for a
    /// spring's form.
    fn new(duration: f32, delay: f32, curve: Option<CoreHandle>, reducible: bool) -> Self {
        let spring = curve
            .as_ref()
            .filter(|curve| curve.is_alive())
            .and_then(|curve| curve.with_downcast::<SpringInterpolator, _>(|s| s.spring()));
        let physics = match spring {
            Some(Spring::Physics {
                stiffness,
                damping,
                mass,
            }) => Some(Physics {
                stiffness,
                damping,
                mass,
            }),
            _ => None,
        };
        Self {
            duration: physics.map_or(duration, |physics| physics.length(0.0, duration)),
            delay,
            curve,
            spring: spring.is_some(),
            physics,
            reducible,
        }
    }
}

impl Running {
    /// A transition of `target`'s `key` from `start` to `end`, with CSS's
    /// reversing-adjusted start and shortening factor, timed by `timing`,
    /// at rest.
    fn new(
        target: &CoreHandle,
        key: u16,
        (start, end): (Driven, Driven),
        (reversing_start, shortening): (Driven, f32),
        timing: &Timing,
    ) -> Self {
        Self {
            target: target.clone(),
            key,
            start,
            end,
            reversing_start,
            shortening,
            elapsed: 0.0,
            delay: if timing.delay < 0.0 {
                timing.delay * shortening
            } else {
                timing.delay
            },
            // A physics spring runs until it rests: CSS's shortening, which
            // fits a timed curve into less time, does not apply to it.
            duration: if timing.physics.is_some() {
                timing.duration
            } else {
                timing.duration * shortening
            },
            curve: timing.curve.clone(),
            physics: timing.physics,
            reducible: timing.reducible,
            start_speed: 0.0,
        }
    }

    /// The transition a write of `value` starts over this running one, when
    /// `value` is neither its end (rule 4's condition) nor the value it shows (rule
    /// 4.1): back toward its reversing-adjusted start, shortened by how far
    /// it went (rule 4.3), or on from the value it shows (rule 4.4). It
    /// starts at the speed [`retarget_speed`] gives.
    fn retarget(&self, value: Driven, timing: &Timing) -> Self {
        let current = self.value();
        let mut next = if self.reversing_start == value {
            let output = self
                .progress_at(self.elapsed)
                .map_or(0.0, |f| self.output(f));
            let shortening = (output * self.shortening + (1.0 - self.shortening))
                .abs()
                .clamp(0.0, 1.0);
            Self::new(
                &self.target,
                self.key,
                (current, value),
                (self.end, shortening),
                timing,
            )
        } else {
            Self::new(
                &self.target,
                self.key,
                (current, value),
                (current, 1.0),
                timing,
            )
        };
        next.start_speed = retarget_speed(self, current, value, timing);
        if let Some(physics) = next.physics {
            // It runs from its new state, moving at the kept speed, until
            // it rests from there.
            next.duration = physics.length(next.start_speed, timing.duration);
        }
        next
    }

    /// The input progress at `elapsed`: None during the delay.
    fn progress_at(&self, elapsed: f32) -> Option<f32> {
        let active = elapsed - self.delay;
        if active < 0.0 {
            return None;
        }
        Some(if self.duration > 0.0 {
            (active / self.duration).clamp(0.0, 1.0)
        } else {
            1.0
        })
    }

    /// The timing function's output at input progress `f`: the curve's, or
    /// `f` itself with no curve or one that has gone. A physics spring is
    /// the oscillator `f · duration` seconds in, started at its start speed.
    fn output(&self, f: f32) -> f32 {
        if let Some(physics) = self.physics {
            return physics.progress(self.start_speed, f * self.duration);
        }
        let eased = self
            .curve
            .as_ref()
            .filter(|curve| curve.is_alive())
            .and_then(|curve| self.curve_share(curve, f))
            .unwrap_or(f);
        if self.start_speed == 0.0 || f >= 1.0 {
            return eased;
        }
        // A spring in its duration form fills its length and lands on its
        // end, so the speed it starts with fades out by then: a Hermite
        // term whose slope at the start is `start_speed` and which is zero,
        // with zero slope, at the end. The spring's own curve starts with
        // zero slope, so the run starts at exactly the kept speed.
        eased + self.start_speed * self.duration * f * (1.0 - f) * (1.0 - f)
    }

    /// `curve`'s share of the way at input progress `f`. A value curve
    /// (`CubicValueInterpolator`, 138) eases a number between its two ends,
    /// as it does a number's key, and its share is where that lands; it has
    /// no share of its own, so a color under it eases linearly, as a color's
    /// key under it does in a release build of upstream.
    fn curve_share(&self, curve: &CoreHandle, f: f32) -> Option<f32> {
        if !curve.is_type_of(CubicValueInterpolatorBase::TYPE_KEY) {
            return transform_occurrence(curve, f);
        }
        match (self.start, self.end) {
            (Driven::Number(a), Driven::Number(b)) if b != a => {
                transform_value_occurrence(curve, a, b, f).map(|value| (value - a) / (b - a))
            }
            _ => None,
        }
    }

    /// The value shown at `elapsed`.
    fn value_at(&self, elapsed: f32) -> Driven {
        let Some(f) = self.progress_at(elapsed) else {
            return self.start;
        };
        if f >= 1.0 {
            return self.end;
        }
        let t = self.output(f);
        match (self.start, self.end) {
            (Driven::Number(a), Driven::Number(b)) => Driven::Number(a + (b - a) * t),
            (Driven::Color(a), Driven::Color(b)) => {
                Driven::Color(blend_color(a as u32, b as u32, t.clamp(0.0, 1.0)) as i32)
            }
            _ => self.end,
        }
    }

    fn value(&self) -> Driven {
        self.value_at(self.elapsed)
    }

    /// Whether it has landed at `elapsed`.
    fn done_at(&self, elapsed: f32) -> bool {
        elapsed - self.delay >= self.duration
    }

    /// The speed of a number's value now, in its units per second.
    fn value_speed(&self) -> f32 {
        const STEP: f32 = 1.0 / 10_000.0;
        match (
            self.value_at(self.elapsed),
            self.value_at(self.elapsed + STEP),
        ) {
            (Driven::Number(now), Driven::Number(next)) => (next - now) / STEP,
            _ => 0.0,
        }
    }
}

/// The speed, as a share of the new way per second, that a transition
/// started over `running` from `from` to `to` with `timing` starts with.
/// This is the one place it is decided (Levi, 2026-12-03, recorded in
/// DECISIONS-settled: an interrupted spring keeps its speed). A spring
/// (`SpringInterpolator`, 60004, in either form) carries the speed the
/// running value has at the retarget into the new run, so it goes on from
/// its new state at the speed it had, as an iOS spring does: the physics
/// form as its oscillator started at that speed, the duration form with
/// the speed fading out over its length. Every timed curve (linear, cubic,
/// elastic and the rest) starts from the value shown at rest, as CSS has it
/// (rule 4.4). Only a number has a speed; a color starts at rest.
fn retarget_speed(running: &Running, from: Driven, to: Driven, timing: &Timing) -> f32 {
    if !timing.spring {
        return 0.0;
    }
    speed_share(running.value_speed(), from, to)
}

/// A number's speed as a share of the way from `from` to `to` per second.
fn speed_share(speed: f32, from: Driven, to: Driven) -> f32 {
    match (from, to) {
        (Driven::Number(a), Driven::Number(b)) if b != a => speed / (b - a),
        _ => 0.0,
    }
}

/// What one tick did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Ticked {
    /// It wrote a property.
    pub(crate) wrote: bool,
    /// A transition is still running after it.
    pub(crate) running: bool,
}

/// A transition that ran to its end (CSS's completed transition): the
/// property and the end it reached.
struct Completed {
    target: CoreHandle,
    key: u16,
    end: Driven,
}

/// The player's running transitions, and what decides whether a write
/// eases.
#[derive(Default)]
pub(crate) struct Transitions {
    running: Vec<Running>,
    /// The transitions that ran to their end, until a write of another
    /// value to the property, a reset under it or a flight carrying it
    /// (CSS Transitions 1, 3, rules 1 and 2). A write of the end one
    /// reached starts no transition, however the value shown differs: an
    /// animation keying the property over it holds another value there.
    completed: Vec<Completed>,
    /// The host asks for reduced motion.
    reduce_motion: bool,
    /// The presentation clock's value at the player's last presented step;
    /// 0 before its first.
    presented: u64,
}

impl Transitions {
    pub(crate) fn is_running(&self) -> bool {
        !self.running.is_empty()
    }

    /// How many running transitions the list has room for: 0 until a write
    /// first starts one.
    #[cfg(test)]
    pub(crate) fn allocated(&self) -> usize {
        self.running.capacity()
    }

    pub(crate) fn set_reduce_motion(&mut self, on: bool) {
        self.reduce_motion = on;
    }

    pub(crate) fn reduce_motion(&self) -> bool {
        self.reduce_motion
    }

    /// The player's step is presented: what is attached or shown from now
    /// on was not drawn in it.
    pub(crate) fn presented(&mut self) {
        self.presented = present();
    }

    fn position(&self, target: &CoreHandle, key: u16) -> Option<usize> {
        self.running
            .iter()
            .position(|running| running.key == key && running.target == *target)
    }

    /// A driver's write of `value` to `target`'s `key`, a number or a color,
    /// after the write's checks and a live move's flight have passed it on.
    /// Applies CSS's rules against the running transition of that property,
    /// if any, and starts one (CSS Transitions 1, 3, rules 1 and 4).
    /// Some(whether where it eases to moved) when it is easing, or when it
    /// was already easing there. None when the write lands at once: no
    /// record eases the property, or the write is one CSS does not ease; a
    /// running transition of the property is cancelled first, and the
    /// caller writes `value` itself. The instance is `target`'s own
    /// artboard, where its record is found. A transition that starts part
    /// of the way in (a negative delay) writes the value it shows now
    /// before this returns, so the property may have changed with Some.
    pub(crate) fn write(&mut self, target: &CoreHandle, key: u16, value: Driven) -> Option<bool> {
        let at = self.position(target, key);
        // Rules 1 and 2: a completed transition to this value starts no
        // other; one to another value is forgotten.
        self.completed
            .retain(|completed| completed.target.is_alive());
        if let Some(done) = self
            .completed
            .iter()
            .position(|completed| completed.key == key && completed.target == *target)
        {
            if self.completed[done].end == value && at.is_none() {
                return None;
            }
            self.completed.swap_remove(done);
        }
        let record = record_for(target, key);
        let timing = record.as_ref().and_then(Timing::of);
        // Rule 4 applies only to a new end: a write of a running
        // transition's own end leaves it running on the timing it started
        // with, while a record still names the property, whatever its
        // numbers say now, and the object still has a before-change style.
        // Reduced motion still lands a reducible one.
        if let (Some(at), Some(_)) = (at, &timing) {
            let running = &self.running[at];
            if running.end == value
                && !lands_under_reduce_motion(self.reduce_motion, running.reducible)
                && has_before_change_style(target, self.presented)
            {
                return Some(false);
            }
        }
        let timing = match (&record, timing) {
            (Some(record), Some(timing)) if !self.lands_at_once(record, &timing, target) => timing,
            _ => {
                if let Some(at) = at {
                    self.running.remove(at);
                }
                return None;
            }
        };
        match at {
            None => {
                // Rule 1: the before-change value, read where any animation
                // already applied this step, differs from the written one.
                let before = value.read(target, key)?;
                if before == value {
                    return None;
                }
                let running = Running::new(target, key, (before, value), (before, 1.0), &timing);
                show_now(&running, before);
                self.running.push(running);
                Some(true)
            }
            Some(at) => {
                let old = &self.running[at];
                // Rule 4 applies only to a new end: it already eases there.
                if old.end == value {
                    return Some(false);
                }
                // Rule 4.1: back where it shows now: cancel, and the write
                // lands.
                let shown = old.value();
                if shown == value {
                    self.running.remove(at);
                    return None;
                }
                // Rules 4.3 and 4.4.
                let next = old.retarget(value, &timing);
                show_now(&next, shown);
                self.running[at] = next;
                Some(true)
            }
        }
    }

    /// Whether a write under `record`, timed by `timing`, lands at once.
    fn lands_at_once(&self, record: &CoreHandle, timing: &Timing, target: &CoreHandle) -> bool {
        let Some(attached_at) =
            record.with_downcast::<PropertyTransition, _>(|record| record.attached_at())
        else {
            return true;
        };
        timing.duration + timing.delay <= 0.0
            || lands_under_reduce_motion(self.reduce_motion, timing.reducible)
            || attached_at >= self.presented
            || !has_before_change_style(target, self.presented)
    }

    /// One step's tick, `elapsed` seconds on, before its playback advance:
    /// each running transition writes its value through the property's
    /// setter. Those whose object has gone stop. Those that land write
    /// their end and stop: those run to their end, those cancelled because
    /// their object is hidden or no record names their property any more
    /// (CSS Transitions 1, 3, rule 3), those a flight carries (`root` is the
    /// player's artboard), and those reduced motion now lands.
    pub(crate) fn tick(&mut self, root: &RuntimeArtboardInstanceHandle, elapsed: f32) -> Ticked {
        let mut ticked = Ticked::default();
        if self.running.is_empty() {
            return ticked;
        }
        let reduce_motion = self.reduce_motion;
        let completed = &mut self.completed;
        self.running.retain_mut(|running| {
            if !running.target.is_alive() {
                return false;
            }
            let cancelled = running
                .target
                .with(|object| effectively_hidden(object, None))
                .unwrap_or(true)
                || record_for(&running.target, running.key).is_none();
            let lands = cancelled
                || lands_under_reduce_motion(reduce_motion, running.reducible)
                || crate::live_move::carries(root, &running.target);
            running.elapsed += elapsed;
            let done = running.done_at(running.elapsed);
            if lands || done {
                running.end.write(&running.target, running.key);
                ticked.wrote = true;
                if done && !lands {
                    completed.push(Completed {
                        target: running.target.clone(),
                        key: running.key,
                        end: running.end,
                    });
                }
                return false;
            }
            // During the delay the start shows: written each step, so an
            // animation that stopped keying the property gives it back.
            running.value().write(&running.target, running.key);
            ticked.wrote = true;
            true
        });
        ticked.running = !self.running.is_empty();
        ticked
    }

    /// A reset of `root`: each running transition of an object under it, in
    /// its artboard or an occurrence it hosts, lands at its end. Whether
    /// one landed.
    pub(crate) fn land_under(&mut self, root: &CoreHandle) -> bool {
        // The reset puts the property back: what a transition completed no
        // longer shows.
        self.completed.retain(|completed| {
            completed.target.is_alive() && !ancestry(&completed.target).any(|node| node == *root)
        });
        let mut landed = false;
        self.running.retain(|running| {
            if !running.target.is_alive() {
                return false;
            }
            if !ancestry(&running.target).any(|node| node == *root) {
                return true;
            }
            running.end.write(&running.target, running.key);
            landed = true;
            false
        });
        landed
    }

    /// A flight took off: each running transition of an object in an
    /// instance it carries lands at its end, and the flight eases what the
    /// driver writes there.
    pub(crate) fn land_carried(&mut self, root: &RuntimeArtboardInstanceHandle) {
        self.completed.retain(|completed| {
            completed.target.is_alive() && !crate::live_move::carries(root, &completed.target)
        });
        if self.running.is_empty() {
            return;
        }
        self.running.retain(|running| {
            if !running.target.is_alive() {
                return false;
            }
            if !crate::live_move::carries(root, &running.target) {
                return true;
            }
            running.end.write(&running.target, running.key);
            false
        });
    }
}

/// `object`, then each object above it: its parent, and from an artboard
/// the host that holds it in the artboard above.
fn ancestry(object: &CoreHandle) -> impl Iterator<Item = CoreHandle> {
    std::iter::successors(Some(object.clone()), |node| {
        node.with(|o| match o.as_artboard() {
            Some(board) => board.host(),
            None => o.component_parent_handle(),
        })
        .flatten()
    })
}

/// Whether `target` has a before-change style (CSS Transitions 1, 3): it
/// is not hidden now, and no box at or above it was shown since
/// `presented`.
fn has_before_change_style(target: &CoreHandle, presented: u64) -> bool {
    !target
        .with(|object| effectively_hidden(object, None))
        .unwrap_or(true)
        && !shown_since(target, presented)
}

/// Whether a box at or above `target` was shown since `presented`.
fn shown_since(target: &CoreHandle, presented: u64) -> bool {
    ancestry(target).any(|node| {
        node.with(|o| o.as_layout_component().map(|l| l.shown_at()))
            .flatten()
            .is_some_and(|shown| shown != 0 && shown >= presented)
    })
}

/// A transition just started over `shown`, the value on screen: one that
/// starts part of the way in (a negative delay) shows its value at once,
/// written as the tick writes it in the steps after.
fn show_now(running: &Running, shown: Driven) {
    let now = running.value();
    if now != shown {
        now.write(&running.target, running.key);
    }
}

/// Whether reduced motion lands a transition whose `reducible` flag is set.
/// Shared by `Transitions` (driver writes and ticks) and `NumberTransition`
/// (`DragSource` spring-back).
pub(crate) fn lands_under_reduce_motion(reduce_motion: bool, reducible: bool) -> bool {
    reduce_motion && reducible
}

/// A standalone number transition driven by a `PropertyTransition` record on
/// `target`'s `key` (used by `DragSource` spring-back so it shares timing,
/// delay, cubic, spring, and Reduce Motion evaluation with CSS property
/// transitions).
pub(crate) struct NumberTransition {
    running: Running,
    end: f32,
}

impl NumberTransition {
    /// Start a number transition from `from` to `to` using the first
    /// `PropertyTransition` record under `target` for `key`. Returns `None`
    /// when no matching record exists, its combined duration and delay is not
    /// above zero, or `reduce_motion` lands a reducible record at once.
    pub(crate) fn start(
        target: &CoreHandle,
        key: u16,
        from: f32,
        to: f32,
        reduce_motion: bool,
    ) -> Option<Self> {
        let record = record_for(target, key)?;
        let timing = Timing::of(&record)?;
        if timing.duration + timing.delay <= 0.0
            || lands_under_reduce_motion(reduce_motion, timing.reducible)
        {
            return None;
        }
        let running = Running::new(
            target,
            key,
            (Driven::Number(from), Driven::Number(to)),
            (Driven::Number(from), 1.0),
            &timing,
        );
        Some(Self { running, end: to })
    }

    /// Whether this running transition lands at once under `reduce_motion`.
    pub(crate) fn lands_under_reduce_motion(&self, reduce_motion: bool) -> bool {
        lands_under_reduce_motion(reduce_motion, self.running.reducible)
    }

    /// The current eased value at `elapsed`.
    pub(crate) fn value(&self) -> f32 {
        match self.running.value() {
            Driven::Number(v) => v,
            _ => self.end,
        }
    }

    /// Advance by `elapsed_seconds` and return `(value, done)`. When `done` is
    /// true, `value` is the exact `end`.
    pub(crate) fn advance(&mut self, elapsed_seconds: f32) -> (f32, bool) {
        self.running.elapsed += elapsed_seconds.max(0.0);
        if self.running.done_at(self.running.elapsed) {
            (self.end, true)
        } else {
            (self.value(), false)
        }
    }
}

/// The `PropertyTransition` record of `target`'s `key`: the first in its
/// artboard's list whose parent is `target`.
fn record_for(target: &CoreHandle, key: u16) -> Option<CoreHandle> {
    let artboard = target
        .with(|o| o.as_component().and_then(|c| c.artboard_handle()))
        .flatten()?;
    let records = artboard.with_downcast::<crate::source::artboard::Artboard, _>(|a| {
        a.property_transitions().to_vec()
    })?;
    records.into_iter().find(|record| {
        record
            .with_downcast::<PropertyTransition, _>(|record| {
                record.property_key() == u32::from(key) && record.target().as_ref() == Some(target)
            })
            .unwrap_or(false)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    thread_local! {
        static ARENA: crate::source::core::CoreArena = crate::source::core::CoreArena::default();
    }

    fn running(start: f32, end: f32, duration: f32, delay: f32) -> Running {
        Running {
            target: ARENA.with(|arena| arena.insert(PropertyTransition::default())),
            key: 0,
            start: Driven::Number(start),
            end: Driven::Number(end),
            reversing_start: Driven::Number(start),
            shortening: 1.0,
            elapsed: 0.0,
            delay,
            duration,
            curve: None,
            physics: None,
            reducible: false,
            start_speed: 0.0,
        }
    }

    /// A transition from `start` to `end` that a write starts with `timing`.
    fn started(start: f32, end: f32, timing: &Timing) -> Running {
        let target = ARENA.with(|arena| arena.insert(PropertyTransition::default()));
        let (start, end) = (Driven::Number(start), Driven::Number(end));
        Running::new(&target, 0, (start, end), (start, 1.0), timing)
    }

    fn spring(set: impl FnOnce(&mut SpringInterpolator)) -> CoreHandle {
        let mut spring = SpringInterpolator::default();
        set(&mut spring);
        ARENA.with(|arena| arena.insert(spring))
    }

    /// The physics spring the tests use: underdamped (ζ ≈ 0.35), so it
    /// overshoots, resting after about 1.4 s.
    const PHYSICS: (f32, f32, f32) = (200.0, 10.0, 1.0);

    fn physics_spring() -> CoreHandle {
        spring(|spring| {
            spring.set_stiffness(PHYSICS.0);
            spring.set_damping(PHYSICS.1);
            spring.set_mass(PHYSICS.2);
        })
    }

    fn number(value: Driven) -> f32 {
        let Driven::Number(value) = value else {
            unreachable!("a number")
        };
        value
    }

    fn timing(curve: Option<CoreHandle>) -> Timing {
        Timing::new(1.0, 0.0, curve, false)
    }

    /// A value curve (`CubicValueInterpolator`) eases a number between its
    /// ends as it eases a number's key, and a color linearly, never asking
    /// it for the share it has not got. Oracle: with x1 = 1/3 and x2 = 2/3
    /// its time is the input progress, and its value the Bezier through 10,
    /// 110, 110 and 110: at a half, 10/8 + 3·110/8 + 3·110/8 + 110/8 = 97.5.
    #[test]
    fn a_value_curve_eases_a_number_by_value_and_a_color_linearly() {
        use crate::mechanical_port::source::animation::cubic_value_interpolator::CubicValueInterpolator;
        use crate::mechanical_port::source::generated::animation::cubic_interpolator_base::CubicInterpolatorBase;
        use crate::source::generated::core_registry::CoreRegistry;
        let curve = ARENA.with(|arena| arena.insert(CubicValueInterpolator::default()));
        for (key, value) in [
            (CubicInterpolatorBase::X1_PROPERTY_KEY, 1.0 / 3.0),
            (CubicInterpolatorBase::Y1_PROPERTY_KEY, 110.0),
            (CubicInterpolatorBase::X2_PROPERTY_KEY, 2.0 / 3.0),
            (CubicInterpolatorBase::Y2_PROPERTY_KEY, 110.0),
        ] {
            CoreRegistry::set_double_handle(&curve, i32::from(key), value);
        }
        curve.with_downcast_mut::<CubicValueInterpolator, _>(|c| c.base.base.initialize());

        let mut number_run = running(10.0, 110.0, 1.0, 0.0);
        number_run.curve = Some(curve.clone());
        let half = number(number_run.value_at(0.5));
        assert!((half - 97.5).abs() < 1e-3, "by value: {half}");
        assert_eq!(number_run.value_at(1.0), Driven::Number(110.0));

        let (red, blue) = (0xffff0000_u32, 0xff0000ff_u32);
        let mut color_run = running(0.0, 0.0, 1.0, 0.0);
        color_run.start = Driven::Color(red as i32);
        color_run.end = Driven::Color(blue as i32);
        color_run.curve = Some(curve);
        assert_eq!(
            color_run.value_at(0.25),
            Driven::Color(blend_color(red, blue, 0.25) as i32),
            "linear"
        );
    }

    /// A start speed shapes the way out and nothing else: the ends hold,
    /// and the first moment moves at the speed given. Oracle: a linear run
    /// from 50 to 0 that keeps 100 a second up moves 0.1 up in its first
    /// millisecond, less the 0.05 its own way down takes: 50.05.
    #[test]
    fn a_start_speed_bends_only_the_way_out() {
        let mut kept = running(50.0, 0.0, 1.0, 0.0);
        kept.start_speed = speed_share(100.0, Driven::Number(50.0), Driven::Number(0.0));
        assert_eq!(kept.start_speed, -2.0, "100 a second on a way of -50");
        assert_eq!(kept.value_at(0.0), Driven::Number(50.0));
        assert_eq!(kept.value_at(1.0), Driven::Number(0.0));
        let early = number(kept.value_at(0.001));
        assert!(
            (early - 50.05).abs() < 0.005,
            "keeps moving up first: {early}"
        );
    }

    /// The ruling of 2026-12-03 (an interrupted spring keeps its speed): a
    /// spring from 0 to 100 given 200 at 0.3s goes on from the value it
    /// shows, with no jump, at the speed it had there, and still lands on
    /// 200 at the end of its second.
    #[test]
    fn a_spring_retargeted_mid_run_keeps_its_speed() {
        let spring = ARENA.with(|arena| arena.insert(SpringInterpolator::default()));
        let mut old = running(0.0, 100.0, 1.0, 0.0);
        old.curve = Some(spring.clone());
        old.elapsed = 0.3;
        let (shown, speed) = (number(old.value()), old.value_speed());
        assert!(speed > 50.0, "the spring is moving: {speed}");

        let next = old.retarget(Driven::Number(200.0), &timing(Some(spring)));
        assert!(next.start_speed > 0.0, "it keeps a speed");
        assert_eq!(number(next.value_at(0.0)), shown, "no jump");
        let kept = next.value_speed();
        assert!(
            (kept - speed).abs() < speed * 0.02,
            "the same speed at the retarget: {speed} before, {kept} after"
        );
        assert_eq!(next.value_at(1.0), Driven::Number(200.0));
    }

    /// The duration form with a bounce, which overshoots: retargeted mid-run
    /// it goes on from the value shown at the speed it had, and lands on
    /// the new end at the end of its length.
    #[test]
    fn a_bouncy_duration_spring_retargeted_mid_run_keeps_its_speed() {
        let curve = spring(|spring| {
            spring.set_bounce(0.5);
        });
        let timing = timing(Some(curve));
        assert!(
            timing.spring && timing.physics.is_none(),
            "the duration form"
        );
        let mut old = started(0.0, 100.0, &timing);
        old.elapsed = 0.2;
        let (shown, speed) = (number(old.value()), old.value_speed());
        assert!(speed > 50.0, "the spring is moving: {speed}");

        let next = old.retarget(Driven::Number(200.0), &timing);
        assert_eq!(number(next.value_at(0.0)), shown, "no jump");
        let kept = next.value_speed();
        assert!(
            (kept - speed).abs() < speed * 0.02,
            "the same speed at the retarget: {speed} before, {kept} after"
        );
        assert_eq!(next.duration, 1.0, "the record's length");
        assert_eq!(next.value_at(1.0), Driven::Number(200.0));
    }

    /// A physics spring's transition lasts its rest time, whatever the
    /// record's `duration` says, and follows the oscillator in real time.
    /// Oracle: the spring module's `rest_time` and `physics_progress`, the
    /// physics form as a key plays it from rest.
    #[test]
    fn a_physics_spring_runs_for_its_rest_time() {
        let (k, c, m) = PHYSICS;
        let timing = Timing::new(5.0, 0.0, Some(physics_spring()), false);
        let rest = crate::spring_interpolator::rest_time(k, c, m) as f32;
        assert_eq!(timing.duration, rest, "its rest time, not 5 s");
        let run = started(0.0, 100.0, &timing);
        for t in [0.05_f32, 0.2, 0.5] {
            let want = 100.0 * crate::spring_interpolator::physics_progress(k, c, m, t);
            let got = number(run.value_at(t));
            assert!((got - want).abs() < 1e-3, "at {t}: {got} against {want}");
        }
        assert!(
            number(run.value_at(0.2)) > 100.0,
            "it overshoots in real time"
        );
        assert!(!run.done_at(rest - 0.01));
        assert!(run.done_at(rest));
        assert_eq!(run.value_at(rest), Driven::Number(100.0));
    }

    /// A physics spring given a new end mid-run goes on from its new state:
    /// from the value shown, at the speed it had there, until it rests from
    /// that start. Given its start back, it reverses at the speed it had and
    /// is not shortened: a spring runs until it rests.
    #[test]
    fn a_physics_spring_retargeted_mid_run_keeps_its_speed() {
        let (k, c, m) = PHYSICS;
        let timing = Timing::new(1.0, 0.0, Some(physics_spring()), false);
        let mut old = started(0.0, 100.0, &timing);
        old.elapsed = 0.06;
        let (shown, speed) = (number(old.value()), old.value_speed());
        assert!(speed > 100.0, "the spring is moving: {speed}");

        for end in [200.0_f32, 0.0] {
            let next = old.retarget(Driven::Number(end), &timing);
            assert_eq!(number(next.value_at(0.0)), shown, "no jump to {end}");
            let kept = next.value_speed();
            assert!(
                (kept - speed).abs() < speed.abs() * 0.02,
                "the same speed toward {end}: {speed} before, {kept} after"
            );
            let rest = rest_time_from(k, c, m, next.start_speed) as f32;
            assert_eq!(next.duration, rest, "its rest time from its new state");
            assert!(rest > 0.5, "{rest}");
            assert_eq!(next.value_at(rest), Driven::Number(end));
        }
    }

    /// A timed curve given a new target mid-run starts from the value it
    /// shows at rest, as CSS has it (rule 4.4): no speed is carried, so its
    /// first moment moves at the new run's own speed.
    #[test]
    fn a_timed_curve_retargeted_mid_run_starts_at_rest() {
        let mut old = running(0.0, 100.0, 1.0, 0.0);
        old.elapsed = 0.5;
        let next = old.retarget(Driven::Number(20.0), &timing(None));
        assert_eq!(next.start_speed, 0.0, "no speed carried");
        assert_eq!(
            next.value_at(0.0),
            Driven::Number(50.0),
            "from the value shown"
        );
        // Its own linear way, 50 to 20 over a second: -30 a second, not the
        // old run's +100.
        assert!(
            (next.value_speed() + 30.0).abs() < 0.5,
            "{}",
            next.value_speed()
        );
        assert_eq!(next.reversing_start, Driven::Number(50.0));
        assert_eq!(next.duration, 1.0, "not shortened");
    }
}
