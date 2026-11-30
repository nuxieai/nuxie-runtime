use std::collections::HashSet;

use crate::css_layout::pointer::in_css;
use crate::mechanical_port::source::{
    artboard::Artboard,
    constraints::{
        draggable_constraint::{DraggableConstraintDirection, DraggableProxy},
        scrolling::scroll_constraint::ScrollConstraint,
    },
    core::CoreHandle,
    drawable::RuntimeDrawableOccurrence,
    math::vec2d::Vec2D,
    scroll_event::{ScrollEvent, ScrollPhase},
};

pub struct ViewportDraggableProxy {
    constraint: CoreHandle,
    hittable: RuntimeDrawableOccurrence,
    last_position: Vec2D,
    is_dragging: bool,
}

impl ViewportDraggableProxy {
    pub fn new(constraint: CoreHandle, hittable: RuntimeDrawableOccurrence) -> Self {
        Self {
            constraint,
            hittable,
            last_position: Vec2D::default(),
            is_dragging: false,
        }
    }

    /// Nuxie: whether a drag by `delta` from the press, which has just
    /// crossed `constraint`'s threshold, belongs to a scroll around it
    /// instead (docs/CSS_LAYOUT.md, 3). In CSS content a scroll that
    /// cannot move by it, being at its end that way or having nothing to
    /// scroll, leaves the drag to a CSS scroll around it that the drag also
    /// starts, which decides the same way, so the innermost scroll that can
    /// move takes the drag. When none can, the outermost one takes it and
    /// stretches. A Rive-made scroll keeps upstream's drag.
    fn leaves_drag_to_a_scroll_around(&self, constraint: &ScrollConstraint, delta: Vec2D) -> bool {
        !constraint.can_drag_content(delta)
            && in_css(&self.hittable)
            && constraint.viewport_handle().is_some_and(|viewport| {
                css_scroll_around_starts(&viewport, &self.constraint, delta)
            })
    }
}

/// Whether a drag by `delta` from the press has crossed `constraint`'s
/// threshold; None for a direction that has none.
fn crosses_threshold(constraint: &ScrollConstraint, delta: Vec2D) -> Option<bool> {
    match constraint.direction() {
        DraggableConstraintDirection::Vertical => Some(delta.y.abs() > constraint.threshold()),
        DraggableConstraintDirection::Horizontal => Some(delta.x.abs() > constraint.threshold()),
        DraggableConstraintDirection::All => Some(delta.length() > constraint.threshold()),
        _ => None,
    }
}

/// Nuxie: whether an interactive scroll in CSS content around `viewport`,
/// other than `own`, starts under a drag by `delta`: one whose content is
/// `viewport` or holds it, through the used components and list rows
/// hosting it (docs/CSS_LAYOUT.md, 3).
fn css_scroll_around_starts(viewport: &CoreHandle, own: &CoreHandle, delta: Vec2D) -> bool {
    let starts = |scroll: &CoreHandle| {
        scroll
            .with(|object| {
                let scroll = object.as_scroll_constraint()?;
                Some(
                    scroll.interactive()
                        && crosses_threshold(scroll, delta) == Some(true)
                        && scroll.viewport_handle().is_some_and(|viewport| {
                            in_css(&RuntimeDrawableOccurrence::Authored(viewport))
                        }),
                )
            })
            .flatten()
            .unwrap_or(false)
    };
    // A scroll is a child of its content, so each scroll around the
    // viewport is a child of one of its ancestors. Each is visited once.
    let mut visited = HashSet::new();
    let mut current = Some(viewport.clone());
    while let Some(component) = current {
        if !visited.insert(component.clone()) {
            break;
        }
        let (children, parent) = component
            .with(|object| {
                (
                    object
                        .as_container_component()
                        .map(|container| container.children().to_vec())
                        .unwrap_or_default(),
                    object
                        .component_parent_handle()
                        .or_else(|| object.as_artboard().and_then(Artboard::host)),
                )
            })
            .unwrap_or_default();
        if children.iter().any(|child| child != own && starts(child)) {
            return true;
        }
        current = parent;
    }
    false
}

impl DraggableProxy for ViewportDraggableProxy {
    fn is_opaque(&self) -> bool {
        false
    }
    fn drag(&mut self, mouse_position: Vec2D, time_stamp: f32) -> bool {
        let handle = self.constraint.clone();
        handle
            .with_downcast_mut::<ScrollConstraint, _>(|constraint| {
                if !constraint.interactive() {
                    return false;
                }
                let delta_position = mouse_position - self.last_position;
                if !self.is_dragging {
                    let crossed = crosses_threshold(constraint, delta_position);
                    if let Some(crossed) = crossed {
                        if crossed {
                            // Nuxie: in CSS content a scroll that cannot
                            // move this way as its drag starts does not
                            // start, and leaves the whole drag to a scroll
                            // around it (docs/CSS_LAYOUT.md, 3).
                            if self.leaves_drag_to_a_scroll_around(constraint, delta_position) {
                                return false;
                            }
                            self.is_dragging = true;
                        } else {
                            return false;
                        }
                    }
                }
                constraint.drag_view(delta_position, time_stamp, true);
                self.last_position = mouse_position;
                true
            })
            .expect("live ScrollConstraint occurrence")
    }
    fn start_drag(&mut self, mouse_position: Vec2D, _time_stamp: f32) -> bool {
        let handle = self.constraint.clone();
        handle
            .with_downcast_mut::<ScrollConstraint, _>(|constraint| {
                if !constraint.interactive() {
                    return false;
                }
                self.is_dragging = false;
                constraint.init_physics();
                self.last_position = mouse_position;
                true
            })
            .expect("live ScrollConstraint occurrence")
    }
    fn end_drag(&mut self, _mouse_position: Vec2D, _time_stamp: f32) -> bool {
        self.constraint
            .with_downcast_mut::<ScrollConstraint, _>(|constraint| {
                if !constraint.interactive() {
                    return false;
                }
                constraint.run_physics();
                true
            })
            .expect("live ScrollConstraint occurrence")
    }
    fn hittable(&self) -> Option<RuntimeDrawableOccurrence> {
        Some(self.hittable.clone())
    }
    fn claims_on_press(&self) -> bool {
        false
    }
    fn takes_drag(&self) -> bool {
        self.constraint
            .with_downcast::<ScrollConstraint, _>(ScrollConstraint::interactive)
            .unwrap_or(false)
    }
    fn wants_scroll(&mut self, event: &ScrollEvent) -> bool {
        self.constraint
            .with_downcast::<ScrollConstraint, _>(|c| {
                if event.phase == ScrollPhase::InertiaCancel {
                    return c.wheel_enabled() && (c.is_scrolling() || physics_running(c));
                }
                if event.precise {
                    return c.can_consume(event.delta) || c.can_stretch(event.delta);
                }
                c.can_consume(event.delta)
            })
            .expect("live ScrollConstraint occurrence")
    }
    fn accepts_scroll(&mut self) -> bool {
        self.constraint
            .with_downcast::<ScrollConstraint, _>(ScrollConstraint::wheel_enabled)
            .expect("live ScrollConstraint occurrence")
    }
    fn cancel_scroll(&mut self) {
        self.constraint
            .with_downcast_mut::<ScrollConstraint, _>(|c| {
                c.stop_physics();
                c.clear_velocity();
                c.end_scroll_gesture();
            })
            .expect("live ScrollConstraint occurrence");
    }
    fn is_scroll_gesture_active(&mut self) -> bool {
        self.constraint
            .with_downcast::<ScrollConstraint, _>(ScrollConstraint::is_scrolling)
            .expect("live ScrollConstraint occurrence")
    }
    fn scroll(&mut self, event: &ScrollEvent, time_stamp: f32) -> bool {
        self.constraint
            .with_downcast_mut::<ScrollConstraint, _>(|c| {
                if !c.wheel_enabled() {
                    return false;
                }
                match event.phase {
                    ScrollPhase::InertiaCancel => {
                        c.stop_physics();
                        c.clear_velocity();
                        c.end_scroll_gesture();
                    }
                    ScrollPhase::Begin => {
                        c.begin_scroll_gesture();
                        c.prime_physics();
                        c.mark_physics_time(time_stamp);
                    }
                    ScrollPhase::Update => {
                        if event.precise {
                            let started = c.begin_scroll_gesture();
                            let running = physics_running(c);
                            let mut primed = started || running;
                            if primed {
                                c.prime_physics();
                            } else {
                                primed = c.ensure_physics_primed();
                            }
                            c.drag_view(event.delta, time_stamp, !primed);
                        } else {
                            if physics_running(c) {
                                c.stop_physics();
                            }
                            c.begin_scroll_gesture();
                            c.scroll_by(event.delta);
                        }
                    }
                    ScrollPhase::Momentum => {
                        let settling = physics_running(c);
                        if c.is_overscrolled() || settling {
                            if !settling {
                                c.prime_physics();
                                c.start_physics();
                            }
                            c.mark_scroll_activity();
                            return true;
                        }
                        c.begin_scroll_gesture();
                        if c.can_stretch(event.delta) && c.can_consume(event.delta) {
                            // Track the coast like a finger: crossing an end stretches
                            // the band, then releases at the coast's speed. A view
                            // already at its end stays put. A primed clock has no
                            // earlier sample to measure against.
                            let primed = c.ensure_physics_primed();
                            c.drag_view(event.delta, time_stamp, !primed);
                            // Landing exactly on the end must release too: the next
                            // delta could not move it past the end.
                            if c.is_overscrolled() || !c.can_consume(event.delta) {
                                c.start_physics();
                            }
                        } else {
                            c.scroll_by(event.delta);
                        }
                    }
                    ScrollPhase::End => {
                        c.start_physics();
                        c.end_scroll_gesture();
                    }
                }
                true
            })
            .expect("live ScrollConstraint occurrence")
    }
}

fn physics_running(constraint: &ScrollConstraint) -> bool {
    constraint.physics().is_some_and(|physics| {
        physics
            .with(|object| {
                super::scroll_physics::from_core(object)
                    .expect("ScrollPhysics-derived occurrence")
                    .is_running()
            })
            .expect("live ScrollPhysics occurrence")
    })
}
