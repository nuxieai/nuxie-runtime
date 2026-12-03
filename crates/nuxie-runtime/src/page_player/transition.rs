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
//! move's flight carrying its instance land a running transition at its end.
use crate::live_move::{Driven, blend_color, effectively_hidden};
use crate::mechanical_port::source::animation::keyframe_interpolator::transform_occurrence;
use crate::property_transition::PropertyTransition;
use crate::spring_interpolator::SpringInterpolator;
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
    reducible: bool,
    /// The share of the way per second it starts with. See
    /// [`retarget_speed`]: zero for every transition today.
    start_speed: f32,
}

/// A record's numbers, read when a write starts a transition: the running
/// transition keeps them.
#[derive(Clone)]
struct Timing {
    /// Seconds, not below zero.
    duration: f32,
    delay: f32,
    curve: Option<CoreHandle>,
    reducible: bool,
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
            duration: timing.duration * shortening,
            curve: timing.curve.clone(),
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
        next.start_speed = retarget_speed(self, current, value, timing.curve.as_ref());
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
    /// `f` itself with no curve or one that has gone.
    fn output(&self, f: f32) -> f32 {
        let eased = self
            .curve
            .as_ref()
            .filter(|curve| curve.is_alive())
            .and_then(|curve| transform_occurrence(curve, f))
            .unwrap_or(f);
        if self.start_speed == 0.0 || f >= 1.0 {
            return eased;
        }
        // The speed it starts with fades out by the end: a Hermite term
        // whose slope at the start is `start_speed` and which is zero, with
        // zero slope, at the end.
        eased + self.start_speed * self.duration * f * (1.0 - f) * (1.0 - f)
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
        const STEP: f32 = 1.0 / 1000.0;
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
/// started over `running` from `from` to `to` along `curve` starts with.
/// This is the one place it is decided (Levi, 2026-12-03, recorded in
/// DECISIONS-settled: an interrupted spring keeps its speed). A spring
/// (`SpringInterpolator`, 60004) carries the running value's speed into
/// the new run, so it goes on at the speed it had, as an iOS spring does.
/// Every timed curve (linear, cubic, elastic and the rest) starts from the
/// value shown at rest, as CSS has it (rule 4.4). Only a number has a
/// speed; a color starts at rest.
fn retarget_speed(running: &Running, from: Driven, to: Driven, curve: Option<&CoreHandle>) -> f32 {
    let spring = curve.is_some_and(|curve| curve.is_type_of(SpringInterpolator::TYPE_KEY));
    if !spring {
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

/// The player's running transitions, and what decides whether a write
/// eases.
#[derive(Default)]
pub(crate) struct Transitions {
    running: Vec<Running>,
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
    /// artboard, where its record is found.
    pub(crate) fn write(&mut self, target: &CoreHandle, key: u16, value: Driven) -> Option<bool> {
        let at = self.position(target, key);
        let record = record_for(target, key);
        let lands = match &record {
            None => true,
            Some(record) => self.lands_at_once(record, target),
        };
        if lands {
            if let Some(at) = at {
                self.running.remove(at);
            }
            return None;
        }
        let record = record?;
        let timing = record.with_downcast::<PropertyTransition, _>(|record| Timing {
            duration: record.duration().max(0.0),
            delay: record.delay(),
            curve: record.interpolator(),
            reducible: record.reducible(),
        })?;
        match at {
            None => {
                // Rule 1: the before-change value, read where any animation
                // already applied this step, differs from the written one.
                let before = value.read(target, key)?;
                if before == value {
                    return None;
                }
                self.running.push(Running::new(
                    target,
                    key,
                    (before, value),
                    (before, 1.0),
                    &timing,
                ));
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
                if old.value() == value {
                    self.running.remove(at);
                    return None;
                }
                // Rules 4.3 and 4.4.
                self.running[at] = old.retarget(value, &timing);
                Some(true)
            }
        }
    }

    /// Whether a write under `record` lands at once.
    fn lands_at_once(&self, record: &CoreHandle, target: &CoreHandle) -> bool {
        let Some((duration, delay, reducible, attached_at)) = record
            .with_downcast::<PropertyTransition, _>(|record| {
                (
                    record.duration(),
                    record.delay(),
                    record.reducible(),
                    record.attached_at(),
                )
            })
        else {
            return true;
        };
        duration.max(0.0) + delay <= 0.0
            || (self.reduce_motion && reducible)
            || attached_at >= self.presented
            || target
                .with(|object| effectively_hidden(object, None))
                .unwrap_or(true)
            || shown_since(target, self.presented)
    }

    /// One step's tick, `elapsed` seconds on, before its playback advance:
    /// each running transition writes its value through the property's
    /// setter, and those that land, whose object has gone, that a flight
    /// carries (`root` is the player's artboard), or that reduced motion now
    /// lands, write their end and stop.
    pub(crate) fn tick(&mut self, root: &RuntimeArtboardInstanceHandle, elapsed: f32) -> Ticked {
        let mut ticked = Ticked::default();
        if self.running.is_empty() {
            return ticked;
        }
        let reduce_motion = self.reduce_motion;
        self.running.retain_mut(|running| {
            if !running.target.is_alive() {
                return false;
            }
            let lands = (reduce_motion && running.reducible)
                || crate::live_move::carries(root, &running.target);
            running.elapsed += elapsed;
            if lands || running.done_at(running.elapsed) {
                running.end.write(&running.target, running.key);
                ticked.wrote = true;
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
    /// its artboard or an occurrence it hosts, lands at its end.
    pub(crate) fn land_under(&mut self, root: &CoreHandle) {
        self.running.retain(|running| {
            if !running.target.is_alive() {
                return false;
            }
            if !ancestry(&running.target).any(|node| node == *root) {
                return true;
            }
            running.end.write(&running.target, running.key);
            false
        });
    }

    /// A flight took off: each running transition of an object in an
    /// instance it carries lands at its end, and the flight eases what the
    /// driver writes there.
    pub(crate) fn land_carried(&mut self, root: &RuntimeArtboardInstanceHandle) {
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

/// Whether a box at or above `target` was shown since `presented`.
fn shown_since(target: &CoreHandle, presented: u64) -> bool {
    ancestry(target).any(|node| {
        node.with(|o| o.as_layout_component().map(|l| l.shown_at()))
            .flatten()
            .is_some_and(|shown| shown != 0 && shown >= presented)
    })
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
            reducible: false,
            start_speed: 0.0,
        }
    }

    fn number(value: Driven) -> f32 {
        let Driven::Number(value) = value else {
            unreachable!("a number")
        };
        value
    }

    fn timing(curve: Option<CoreHandle>) -> Timing {
        Timing {
            duration: 1.0,
            delay: 0.0,
            curve,
            reducible: false,
        }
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
