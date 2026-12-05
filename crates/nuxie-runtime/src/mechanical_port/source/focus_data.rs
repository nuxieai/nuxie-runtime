use std::{
    cell::RefCell,
    rc::{Rc, Weak},
};

use crate::mechanical_port::source::{
    animation::{
        focus_listener_group::RuntimeFocusListenerGroupWeakHandle,
        gamepad_listener_group::RuntimeGamepadListenerGroupWeakHandle,
        keyboard_listener_group::RuntimeKeyboardListenerGroupWeakHandle,
        listener_invocation::ListenerInvocation,
    },
    artboard::Artboard,
    component::Component,
    component_dirt::ComponentDirt,
    constraints::scrolling::scroll_constraint::ScrollConstraint,
    core::CoreHandle,
    generated::{
        component_base::ComponentBaseCallbacks,
        focus_data_base::{FocusDataBase, FocusDataBaseCallbacks},
    },
    input::{
        focus_node::{FocusNode, FocusNodeRef, FocusableRef},
        focusable::{Focusable, Key, KeyModifiers},
        keyboard_listener::KeyboardListener,
    },
    layout_component::LayoutComponent,
    lazy_vector::LazyVector,
    math::{aabb::Aabb, vec2d::Vec2D},
    parent_traversal::ParentTraversal,
    semantic::{
        semantic_data::SemanticData, semantic_provider::root_transform_aabb,
        semantic_snapshot::Bounds,
    },
};

#[derive(Clone)]
pub struct RuntimeFocusListenerHandle {
    group: RuntimeFocusListenerGroupWeakHandle,
}

impl RuntimeFocusListenerHandle {
    pub fn new(group: RuntimeFocusListenerGroupWeakHandle) -> Self {
        Self { group }
    }

    fn is_alive(&self) -> bool {
        self.group.upgrade().is_some()
    }

    fn ptr_eq(&self, other: &Self) -> bool {
        self.group.ptr_eq(&other.group)
    }

    fn notify(&self, focused: bool) {
        if let Some(group) = self.group.upgrade() {
            group.with_group_mut(|group| {
                if focused {
                    group.on_focused();
                } else {
                    group.on_blurred();
                }
            });
        }
    }
}

/// Our layer (UNIV-7709): text of `target` when it is a pressable text input
/// (called only when a `PressableField` listener is registered on `FocusData`).
fn pressable_field_text(target: &CoreHandle) -> Option<String> {
    if !crate::mechanical_port::source::animation::press_group::is_pressable_field(target) {
        return None;
    }
    target
        .with(|target| {
            target
                .as_text_input()
                .map(|field| field.base.text().to_owned())
        })
        .flatten()
}

#[derive(Clone)]
pub struct RuntimeKeyboardListenerHandle {
    target: RuntimeKeyboardListenerTarget,
}

#[derive(Clone)]
enum RuntimeKeyboardListenerTarget {
    Group(RuntimeKeyboardListenerGroupWeakHandle),
    PressableField(RuntimeKeyboardListenerGroupWeakHandle),
    Listener(Weak<RefCell<dyn KeyboardListener<Key, KeyModifiers>>>),
}

impl RuntimeKeyboardListenerHandle {
    pub fn new(group: RuntimeKeyboardListenerGroupWeakHandle) -> Self {
        Self {
            target: RuntimeKeyboardListenerTarget::Group(group),
        }
    }

    pub fn new_pressable_field(group: RuntimeKeyboardListenerGroupWeakHandle) -> Self {
        Self {
            target: RuntimeKeyboardListenerTarget::PressableField(group),
        }
    }

    pub fn from_listener(listener: &Rc<RefCell<dyn KeyboardListener<Key, KeyModifiers>>>) -> Self {
        Self {
            target: RuntimeKeyboardListenerTarget::Listener(Rc::downgrade(listener)),
        }
    }

    fn is_pressable_field(&self) -> bool {
        matches!(
            self.target,
            RuntimeKeyboardListenerTarget::PressableField(_)
        )
    }

    fn field_edited(&self, field: &CoreHandle) {
        if let RuntimeKeyboardListenerTarget::PressableField(group) = &self.target
            && let Some(group) = group.upgrade()
        {
            group.with_group_mut(|group| group.field_edited(field));
        }
    }

    fn is_alive(&self) -> bool {
        match &self.target {
            RuntimeKeyboardListenerTarget::Group(group)
            | RuntimeKeyboardListenerTarget::PressableField(group) => group.upgrade().is_some(),
            RuntimeKeyboardListenerTarget::Listener(listener) => listener.upgrade().is_some(),
        }
    }

    fn ptr_eq(&self, other: &Self) -> bool {
        match (&self.target, &other.target) {
            (
                RuntimeKeyboardListenerTarget::Group(a)
                | RuntimeKeyboardListenerTarget::PressableField(a),
                RuntimeKeyboardListenerTarget::Group(b)
                | RuntimeKeyboardListenerTarget::PressableField(b),
            ) => a.ptr_eq(b),
            (
                RuntimeKeyboardListenerTarget::Listener(a),
                RuntimeKeyboardListenerTarget::Listener(b),
            ) => Weak::ptr_eq(a, b),
            _ => false,
        }
    }

    fn key_input(
        &self,
        key: Key,
        modifiers: KeyModifiers,
        is_pressed: bool,
        is_repeat: bool,
    ) -> bool {
        match &self.target {
            RuntimeKeyboardListenerTarget::Group(group) => group
                .upgrade()
                .map(|group| {
                    group.with_group_mut(|group| {
                        group.key_input(key, modifiers, is_pressed, is_repeat)
                    })
                })
                .unwrap_or(false),
            RuntimeKeyboardListenerTarget::PressableField(group) => group
                .upgrade()
                .map(|group| {
                    group.with_group_mut(|group| group.field_key_input(key, modifiers, is_pressed))
                })
                .unwrap_or(false),
            RuntimeKeyboardListenerTarget::Listener(listener) => listener
                .upgrade()
                .map(|listener| {
                    listener
                        .borrow_mut()
                        .key_input(key, modifiers, is_pressed, is_repeat)
                })
                .unwrap_or(false),
        }
    }

    fn capture_key_input(
        &self,
        key: Key,
        modifiers: KeyModifiers,
        is_pressed: bool,
        is_repeat: bool,
    ) -> bool {
        match &self.target {
            RuntimeKeyboardListenerTarget::Group(group) => group
                .upgrade()
                .map(|group| {
                    group.with_group_mut(|group| {
                        group.capture_key_input(key, modifiers, is_pressed, is_repeat)
                    })
                })
                .unwrap_or(false),
            RuntimeKeyboardListenerTarget::PressableField(_) => false,
            RuntimeKeyboardListenerTarget::Listener(listener) => listener
                .upgrade()
                .map(|listener| {
                    listener
                        .borrow_mut()
                        .capture_key_input(key, modifiers, is_pressed, is_repeat)
                })
                .unwrap_or(false),
        }
    }

    fn text_input(&self, text: &str) -> bool {
        match &self.target {
            RuntimeKeyboardListenerTarget::Group(group) => group
                .upgrade()
                .map(|group| group.with_group_mut(|group| group.text_input(text)))
                .unwrap_or(false),
            RuntimeKeyboardListenerTarget::PressableField(_) => false,
            RuntimeKeyboardListenerTarget::Listener(listener) => listener
                .upgrade()
                .map(|listener| listener.borrow_mut().text_input(text))
                .unwrap_or(false),
        }
    }
}

#[derive(Clone)]
pub struct RuntimeGamepadListenerHandle {
    group: RuntimeGamepadListenerGroupWeakHandle,
}

impl RuntimeGamepadListenerHandle {
    pub fn new(group: RuntimeGamepadListenerGroupWeakHandle) -> Self {
        Self { group }
    }

    fn is_alive(&self) -> bool {
        self.group.upgrade().is_some()
    }

    fn ptr_eq(&self, other: &Self) -> bool {
        self.group.ptr_eq(&other.group)
    }

    fn dispatch(
        &self,
        invocation: &ListenerInvocation,
        out_dispatched_scripted_drawable: Option<&mut Option<CoreHandle>>,
    ) -> bool {
        self.group
            .upgrade()
            .map(|group| {
                group.with_group_mut(|group| {
                    group.gamepad_dispatch(invocation, out_dispatched_scripted_drawable)
                })
            })
            .unwrap_or(false)
    }
}

struct FocusDataFocusable {
    owner: Option<CoreHandle>,
}

/// Whether `component` lets focus through. `own` says whether it is the
/// focusable's own owner (or a host whose content it is), which
/// `visibility: hidden` stops, or an ancestor further up, which it does
/// not: a child whose record says visible is focused under a hidden
/// parent, as CSS's is (`Drawable::is_hidden_except_in_place`).
fn component_allows_focus_traversal(
    component: &crate::mechanical_port::source::core::CoreHandle,
    own: bool,
) -> bool {
    // Our layer: a plain group keeps no `visibility: hidden` bit, so its
    // resolved value is read here (a drawable's is in `is_hidden`).
    if own
        && component.with(|object| object.as_drawable().is_none()) == Some(true)
        && crate::css_layout::visibility::is_hidden_in_place(component)
    {
        return false;
    }
    component
        .with(|component| {
            let Some(base) = component.as_component() else {
                return false;
            };
            if base.is_collapsed() {
                return false;
            }
            if component.as_drawable().is_some_and(|drawable| {
                if own {
                    drawable.is_hidden()
                } else {
                    drawable.is_hidden_except_in_place()
                }
            }) {
                return false;
            }
            if component
                .as_transform_component()
                .is_some_and(|component| component.render_opacity() <= 0.0)
            {
                return false;
            }
            true
        })
        .unwrap_or(false)
}

impl FocusData {
    pub fn detach_focusable(&mut self) {
        if let Some(node) = &self.focus_node {
            node.borrow_mut().clear_focusable();
        }
    }

    pub fn is_eligible_for_focus_traversal(&self) -> bool {
        if self.component().is_collapsed() {
            return false;
        }
        // Our layer (UNIV-7710): a leaving element takes no focus, nor
        // anything mounted in it.
        if self
            .component()
            .parent_handle()
            .is_some_and(|parent| LayoutComponent::is_within_leaving(&parent))
        {
            return false;
        }
        let mut traversal = ParentTraversal::from_component(self.component());
        // The first parent is the focusable's owner.
        let mut own = true;
        loop {
            let Some(parent) = traversal.next() else {
                break;
            };
            if !component_allows_focus_traversal(&parent, own) {
                return false;
            }
            own = false;
            if traversal.did_cross_boundary() {
                if let Some(host) = traversal.crossing_host() {
                    let allowed = host
                        .with(|host| {
                            let host = host.as_artboard_host()?;
                            let component = host.host_component()?;
                            Some(
                                component_allows_focus_traversal(&component, true)
                                    && !component
                                        .with(|component| {
                                            component.nested_artboard_is_paused().unwrap_or(false)
                                        })
                                        .unwrap_or(false),
                            )
                        })
                        .flatten()
                        .unwrap_or(false);
                    if !allowed {
                        return false;
                    }
                }
            }
        }
        true
    }

    pub fn world_position(&self, out_position: &mut Vec2D) -> bool {
        let Some(local_position) = self
            .component()
            .parent_handle()
            .and_then(|parent| {
                parent.with(|parent| {
                    parent
                        .as_world_transform_component()
                        .map(|component| component.world_translation())
                })
            })
            .flatten()
        else {
            return false;
        };
        *out_position = self
            .component()
            .with_artboard_mut(|artboard| artboard.root_transform(local_position))
            .unwrap_or(local_position);
        true
    }

    /// Root-space bounds computed at call time; the FocusNode's cached bounds
    /// go stale when an ancestor host moves this artboard instance.
    pub fn world_bounds(&self) -> Option<Bounds> {
        let bounds = self.component().parent_handle().and_then(|parent| {
            // Test type metadata before borrowing: a TextInput can lazily
            // create this focus node from its own focused callback.
            if !parent.is_type_of(
                crate::mechanical_port::source::generated::layout_component_base::LayoutComponentBase::TYPE_KEY,
            ) {
                return None;
            }
            parent
                .with(|parent| {
                    parent
                        .as_layout_component()
                        .map(LayoutComponent::world_bounds)
                })
                .flatten()
        })?;
        let bounds = Bounds {
            min_x: bounds.left(),
            min_y: bounds.top(),
            max_x: bounds.right(),
            max_y: bounds.bottom(),
        };
        Some(
            self.component()
                .artboard_handle()
                .as_ref()
                .map_or(bounds, |artboard| root_transform_aabb(artboard, bounds)),
        )
    }

    pub fn accepts_keyboard_input(&self) -> bool {
        self.capture_keyboard_listeners
            .iter()
            .any(RuntimeKeyboardListenerHandle::is_alive)
            || self
                .keyboard_listeners
                .iter()
                .any(RuntimeKeyboardListenerHandle::is_alive)
            || self
                .text_input_listeners
                .iter()
                .any(RuntimeKeyboardListenerHandle::is_alive)
    }

    /// How many live keyboard groups registered here for keys, for keys in
    /// the capture phase, and for text (tests).
    #[cfg(test)]
    pub(crate) fn keyboard_registrations(&self) -> (usize, usize, usize) {
        let live = |listeners: &LazyVector<RuntimeKeyboardListenerHandle>| {
            listeners
                .iter()
                .filter(|listener| listener.is_alive())
                .count()
        };
        (
            live(&self.keyboard_listeners),
            live(&self.capture_keyboard_listeners),
            live(&self.text_input_listeners),
        )
    }

    pub fn accepts_text_input(&self) -> bool {
        self.component().parent_handle().is_some_and(|parent| {
            parent.is_type_of(crate::mechanical_port::source::text::text_input::TextInput::TYPE_KEY)
        })
    }

    pub fn blurs_on_outside_press(&self) -> bool {
        self.component().parent_handle().and_then(|parent| {
            parent.with_downcast::<crate::mechanical_port::source::text::text_input::TextInput, _>(|input| input.blurs_on_outside_press())
        }).unwrap_or(false)
    }

    pub fn hit_test_focusable(&mut self, position: Vec2D) -> bool {
        if let Some(hit) = self.component().parent_handle().and_then(|parent| {
            parent.with_downcast_mut::<crate::mechanical_port::source::text::text_input::TextInput, _>(|input| input.hit_test_focusable(position))
        }) { return hit; }
        self.world_bounds().is_some_and(|bounds| {
            position.x >= bounds.min_x
                && position.x <= bounds.max_x
                && position.y >= bounds.min_y
                && position.y <= bounds.max_y
        })
    }

    pub fn focusable_artboard(&self) -> Option<CoreHandle> {
        self.component().artboard_handle()
    }

    pub fn name_changed(&mut self) {
        if let Some(node) = &self.focus_node {
            node.borrow_mut().name = self.base.base.base.name().to_owned();
        }
    }

    pub fn build_dependencies(&mut self) {
        self.component_mut().build_dependencies();
        let Some(this) = crate::mechanical_port::source::core::CoreObject::core(self).handle()
        else {
            return;
        };
        if let Some(parent) = self.component().parent_handle() {
            parent.with_mut(|parent| parent.component_add_dependent(this));
        }
    }

    pub fn update(&mut self, value: ComponentDirt) {
        if value.contains(ComponentDirt::WORLD_TRANSFORM) {
            self.update_world_bounds();
        }
    }

    fn update_world_bounds(&mut self) {
        let Some(node) = self.focus_node.clone() else {
            return;
        };
        if let Some(bounds) = self.world_bounds() {
            node.borrow_mut().world_bounds = bounds;
        } else {
            node.borrow_mut().clear_world_bounds();
        }
    }
}

impl FocusDataBaseCallbacks for FocusData {
    fn notify_property_changed(&mut self, property_key: u16) {
        self.base
            .base
            .base
            .base
            .notify_property_changed(property_key);
    }

    fn focus_flags_changed(&mut self) {
        FocusData::focus_flags_changed(self);
    }

    fn edge_behavior_value_changed(&mut self) {
        FocusData::edge_behavior_value_changed(self);
    }
}

impl ComponentBaseCallbacks for FocusData {
    fn notify_property_changed(&mut self, property_key: u16) {
        self.base
            .base
            .base
            .base
            .notify_property_changed(property_key);
    }

    fn name_changed(&mut self) {
        FocusData::name_changed(self);
    }
}

impl Focusable for FocusDataFocusable {
    fn blurs_on_outside_press(&self) -> bool {
        self.owner
            .as_ref()
            .and_then(|owner| {
                owner.with_downcast::<FocusData, _>(FocusData::blurs_on_outside_press)
            })
            .unwrap_or(false)
    }

    fn hit_test_focusable(&mut self, position: Vec2D) -> bool {
        self.owner
            .as_ref()
            .and_then(|owner| {
                owner.with_downcast_mut::<FocusData, _>(|owner| owner.hit_test_focusable(position))
            })
            .unwrap_or(false)
    }
    fn accepts_text_input(&self) -> bool {
        self.owner
            .as_ref()
            .and_then(|owner| owner.with_downcast::<FocusData, _>(FocusData::accepts_text_input))
            .unwrap_or(false)
    }

    fn gamepad_dispatch_owner(&self) -> Option<CoreHandle> {
        self.owner.clone()
    }

    fn selected_text(&self) -> Option<String> {
        self.owner
            .as_ref()
            .and_then(|owner| owner.with_downcast::<FocusData, _>(FocusData::selected_text))
            .unwrap_or_default()
    }

    fn focusable_artboard(&self) -> Option<CoreHandle> {
        self.owner.as_ref().and_then(|owner| {
            owner
                .with_downcast::<FocusData, _>(FocusData::focusable_artboard)
                .flatten()
        })
    }

    fn key_input(
        &mut self,
        key: Key,
        modifiers: KeyModifiers,
        is_pressed: bool,
        is_repeat: bool,
    ) -> bool {
        self.owner.as_ref().is_some_and(|owner| {
            FocusData::key_input_occurrence(owner, key, modifiers, is_pressed, is_repeat)
        })
    }

    fn capture_key_input(
        &mut self,
        key: Key,
        modifiers: KeyModifiers,
        is_pressed: bool,
        is_repeat: bool,
    ) -> bool {
        self.owner.as_ref().is_some_and(|owner| {
            FocusData::capture_key_input_occurrence(owner, key, modifiers, is_pressed, is_repeat)
        })
    }

    fn text_input(&mut self, text: &str) -> bool {
        self.owner
            .as_ref()
            .is_some_and(|owner| FocusData::text_input_occurrence(owner, text))
    }

    fn gamepad_dispatch(
        &mut self,
        invocation: &ListenerInvocation,
        out_dispatched_scripted_drawable: Option<&mut Option<CoreHandle>>,
    ) -> bool {
        self.owner.as_ref().is_some_and(|owner| {
            FocusData::gamepad_dispatch_occurrence(
                owner,
                invocation,
                out_dispatched_scripted_drawable,
            )
        })
    }

    fn focused(&mut self) {
        if let Some(owner) = &self.owner {
            FocusData::focused_occurrence(owner);
        }
    }

    fn blurred(&mut self) {
        if let Some(owner) = &self.owner {
            owner.with_downcast_mut::<FocusData, _>(FocusData::blurred);
        }
    }

    fn world_position(&self) -> Option<(f32, f32)> {
        let mut position = Vec2D::default();
        self.owner
            .as_ref()
            .and_then(|owner| {
                owner.with_downcast::<FocusData, _>(|owner| owner.world_position(&mut position))
            })
            .unwrap_or(false)
            .then_some((position.x, position.y))
    }

    fn world_bounds(&self) -> Option<Bounds> {
        self.owner.as_ref().and_then(|owner| {
            owner
                .with_downcast::<FocusData, _>(FocusData::world_bounds)
                .flatten()
        })
    }

    fn is_eligible_for_focus_traversal(&self) -> bool {
        self.owner
            .as_ref()
            .and_then(|owner| {
                owner.with_downcast::<FocusData, _>(FocusData::is_eligible_for_focus_traversal)
            })
            .unwrap_or(false)
    }

    fn accepts_keyboard_input(&self) -> bool {
        self.owner
            .as_ref()
            .and_then(|owner| {
                owner.with_downcast::<FocusData, _>(FocusData::accepts_keyboard_input)
            })
            .unwrap_or(false)
    }
}

pub struct FocusData {
    pub base: FocusDataBase,
    focus_node: Option<FocusNodeRef>,
    focus_listeners: LazyVector<RuntimeFocusListenerHandle>,
    keyboard_listeners: LazyVector<RuntimeKeyboardListenerHandle>,
    capture_keyboard_listeners: LazyVector<RuntimeKeyboardListenerHandle>,
    text_input_listeners: LazyVector<RuntimeKeyboardListenerHandle>,
    gamepad_listeners: LazyVector<RuntimeGamepadListenerHandle>,
}

impl Default for FocusData {
    fn default() -> Self {
        Self {
            base: FocusDataBase::default(),
            focus_node: None,
            focus_listeners: LazyVector::default(),
            keyboard_listeners: LazyVector::default(),
            capture_keyboard_listeners: LazyVector::default(),
            text_input_listeners: LazyVector::default(),
            gamepad_listeners: LazyVector::default(),
        }
    }
}

impl Drop for FocusData {
    fn drop(&mut self) {
        let Some(node) = self.focus_node.take() else {
            return;
        };
        node.borrow_mut().clear_focusable();
        let mut manager = node.borrow().manager();
        if manager.is_none() {
            let mut parent = node.borrow().parent();
            while let Some(ancestor) = parent {
                let (ancestor_manager, next_parent) = {
                    let ancestor = ancestor.borrow();
                    (ancestor.manager(), ancestor.parent())
                };
                if ancestor_manager.is_some() {
                    manager = ancestor_manager;
                    break;
                }
                parent = next_parent;
            }
        }
        if let Some(manager) = manager {
            manager.with_focus_manager_mut(|manager| manager.remove_child(&node));
        } else {
            FocusNode::remove_from_parent(&node);
        }
    }
}

impl FocusData {
    pub const TYPE_KEY: u16 = FocusDataBase::TYPE_KEY;

    fn component(&self) -> &Component {
        &self.base.base
    }

    fn component_mut(&mut self) -> &mut Component {
        &mut self.base.base
    }

    pub fn focus_node(&mut self) -> FocusNodeRef {
        if self.focus_node.is_none() {
            let owner = crate::mechanical_port::source::core::CoreObject::core(self).handle();
            let focusable: FocusableRef = Rc::new(RefCell::new(FocusDataFocusable { owner }));
            let node = FocusNode::new(Some(focusable));
            {
                let mut node_ref = node.borrow_mut();
                node_ref
                    .set_can_focus(self.base.focus_flags() & FocusDataBase::CAN_FOCUS_BITMASK != 0);
                node_ref
                    .set_can_touch(self.base.focus_flags() & FocusDataBase::CAN_TOUCH_BITMASK != 0);
                node_ref.set_can_traverse(
                    self.base.focus_flags() & FocusDataBase::CAN_TRAVERSE_BITMASK != 0,
                );
                node_ref.set_edge_behavior_raw(self.base.edge_behavior_value() as u8);
                node_ref.set_captures_key_input(!self.capture_keyboard_listeners.empty());
                node_ref.name = self.base.base.base.name().to_owned();
            }
            self.focus_node = Some(node);
            self.update_world_bounds();
        }
        self.focus_node.as_ref().unwrap().clone()
    }

    pub fn existing_focus_node(&self) -> Option<FocusNodeRef> {
        self.focus_node.clone()
    }

    pub fn add_focus_listener(&mut self, listener: RuntimeFocusListenerHandle) {
        self.focus_listeners.push_back(listener);
    }

    pub fn remove_focus_listener(&mut self, listener: RuntimeFocusListenerHandle) {
        self.focus_listeners
            .erase_if(|value| value.ptr_eq(&listener));
    }

    pub fn add_keyboard_listener(&mut self, listener: RuntimeKeyboardListenerHandle) {
        self.keyboard_listeners.push_back(listener);
    }

    pub fn remove_keyboard_listener(&mut self, listener: RuntimeKeyboardListenerHandle) {
        self.keyboard_listeners
            .erase_if(|value| value.ptr_eq(&listener));
    }

    pub fn add_capture_keyboard_listener(&mut self, listener: RuntimeKeyboardListenerHandle) {
        self.capture_keyboard_listeners.push_back(listener);
        if let Some(node) = &self.focus_node {
            node.borrow_mut().set_captures_key_input(true);
        }
    }
    pub fn remove_capture_keyboard_listener(&mut self, listener: RuntimeKeyboardListenerHandle) {
        self.capture_keyboard_listeners
            .erase_if(|value| value.ptr_eq(&listener));
        if let Some(node) = &self.focus_node {
            node.borrow_mut()
                .set_captures_key_input(!self.capture_keyboard_listeners.empty());
        }
    }

    pub fn add_text_input_listener(&mut self, listener: RuntimeKeyboardListenerHandle) {
        self.text_input_listeners.push_back(listener);
    }

    pub fn remove_text_input_listener(&mut self, listener: RuntimeKeyboardListenerHandle) {
        self.text_input_listeners
            .erase_if(|value| value.ptr_eq(&listener));
    }

    pub fn add_gamepad_listener(&mut self, listener: RuntimeGamepadListenerHandle) {
        self.gamepad_listeners.push_back(listener);
    }

    pub fn remove_gamepad_listener(&mut self, listener: RuntimeGamepadListenerHandle) {
        self.gamepad_listeners
            .erase_if(|value| value.ptr_eq(&listener));
    }

    pub fn focus(&mut self) {}

    pub fn key_input_occurrence(
        owner: &CoreHandle,
        value: Key,
        modifiers: KeyModifiers,
        is_pressed: bool,
        is_repeat: bool,
    ) -> bool {
        let (listeners, text_target) = owner
            .with_downcast_mut::<Self, _>(|owner| {
                owner
                    .keyboard_listeners
                    .erase_if(|listener| !RuntimeKeyboardListenerHandle::is_alive(listener));
                let target = if !owner.keyboard_listeners.empty()
                    || !owner.capture_keyboard_listeners.empty()
                {
                    owner.component().parent_handle()
                } else {
                    None
                };
                (owner.keyboard_listeners.snapshot(), target)
            })
            .expect("live FocusData");
        // A claim stops ancestor bubbling, not dispatch to peers on this node.
        // TextInput edits once before all normal listeners, with FocusData released.
        let track_pressable = listeners
            .iter()
            .any(RuntimeKeyboardListenerHandle::is_pressable_field);
        let before = if track_pressable {
            text_target.as_ref().and_then(pressable_field_text)
        } else {
            None
        };
        let mut claimed = text_target
            .as_ref()
            .and_then(|target| {
                target
                    .with_mut(|target| {
                        target
                            .as_text_input_mut()
                            .map(|text| text.key_input(value, modifiers, is_pressed, is_repeat))
                    })
                    .flatten()
            })
            .unwrap_or(false);
        let edited = match (text_target.as_ref(), before) {
            (Some(target), Some(before))
                if pressable_field_text(target).as_ref() != Some(&before) =>
            {
                Some(target)
            }
            _ => None,
        };
        for listener in listeners {
            if let Some(target) = edited {
                listener.field_edited(target);
            }
            if listener.key_input(value, modifiers, is_pressed, is_repeat) {
                claimed = true;
            }
        }
        claimed
    }

    pub fn capture_key_input_occurrence(
        owner: &CoreHandle,
        value: Key,
        modifiers: KeyModifiers,
        is_pressed: bool,
        is_repeat: bool,
    ) -> bool {
        let listeners = owner
            .with_downcast_mut::<Self, _>(|owner| {
                owner
                    .capture_keyboard_listeners
                    .erase_if(|listener| !RuntimeKeyboardListenerHandle::is_alive(listener));
                owner.capture_keyboard_listeners.snapshot()
            })
            .expect("live FocusData");
        // A claim stops ancestor bubbling, not dispatch to peers on this node.
        let mut claimed = false;
        for listener in listeners {
            if listener.capture_key_input(value, modifiers, is_pressed, is_repeat) {
                claimed = true;
            }
        }
        claimed
    }

    pub fn selected_text(&self) -> Option<String> {
        self.component()
            .parent_handle()
            .and_then(|parent| {
                parent.with(|parent| {
                    parent
                        .as_text_input()
                        .and_then(|text_input| text_input.selected_text())
                })
            })
            .flatten()
    }

    pub fn text_input_occurrence(owner: &CoreHandle, text: &str) -> bool {
        let (listeners, text_target) = owner
            .with_downcast_mut::<Self, _>(|owner| {
                owner
                    .text_input_listeners
                    .erase_if(|listener| !RuntimeKeyboardListenerHandle::is_alive(listener));
                let target = if !owner.text_input_listeners.empty() {
                    owner.component().parent_handle()
                } else {
                    None
                };
                (owner.text_input_listeners.snapshot(), target)
            })
            .expect("live FocusData");
        // The same shape as key_input_occurrence: a TextInput inserts the text
        // once, before every listener on it, with FocusData released, and only
        // when a text listener opted it into text. Then every listener runs its
        // actions, as peers; a claim stops ancestor bubbling, not dispatch to
        // peers on this node.
        let track_pressable = listeners
            .iter()
            .any(RuntimeKeyboardListenerHandle::is_pressable_field);
        let before = if track_pressable {
            text_target.as_ref().and_then(pressable_field_text)
        } else {
            None
        };
        let mut claimed = text_target
            .as_ref()
            .and_then(|target| {
                target
                    .with_mut(|target| {
                        target
                            .as_text_input_mut()
                            .map(|text_input| text_input.text_input(text))
                    })
                    .flatten()
            })
            .unwrap_or(false);
        let edited = match (text_target.as_ref(), before) {
            (Some(target), Some(before))
                if pressable_field_text(target).as_ref() != Some(&before) =>
            {
                Some(target)
            }
            _ => None,
        };
        for listener in listeners {
            if let Some(target) = edited {
                listener.field_edited(target);
            }
            if listener.text_input(text) {
                claimed = true;
            }
        }
        claimed
    }

    pub fn gamepad_dispatch_occurrence(
        owner: &CoreHandle,
        invocation: &ListenerInvocation,
        out_dispatched_scripted_drawable: Option<&mut Option<CoreHandle>>,
    ) -> bool {
        let listeners = owner
            .with_downcast_mut::<Self, _>(|owner| {
                owner
                    .gamepad_listeners
                    .erase_if(|listener| !RuntimeGamepadListenerHandle::is_alive(listener));
                owner.gamepad_listeners.snapshot()
            })
            .expect("live FocusData");
        let mut output = out_dispatched_scripted_drawable;
        for listener in listeners {
            if listener.dispatch(invocation, output.as_deref_mut()) {
                return true;
            }
        }
        false
    }
}

fn find_sibling_semantic_data(component: &Component) -> Option<CoreHandle> {
    component
        .parent_handle()?
        .with(|parent| {
            parent
                .as_node()?
                .children()
                .iter()
                .find(|child| {
                    child.is_type_of(crate::mechanical_port::source::generated::semantic::semantic_data_base::SemanticDataBase::TYPE_KEY)
                })
                .cloned()
        })
        .flatten()
}

impl FocusData {
    /// Scroll every scroller above `layout_component`'s nearest layout box,
    /// across the artboards hosting it, by the smallest move that shows the
    /// box. Nuxie: also starts a reveal from a semantic node
    /// (`semantic_reveal`), moving each scroller with `move_to` (a focus
    /// keeps upstream's `scroll_to_position`), and answers whether any
    /// scroller's effective offset (its target while it settles) changed.
    pub(crate) fn scroll_into_view(
        mut layout_component: Option<CoreHandle>,
        mut traversal: ParentTraversal,
        move_to: fn(&mut ScrollConstraint, Vec2D),
    ) -> bool {
        while let Some(component) = layout_component.clone() {
            if component
                .with(|component| component.as_layout_component().is_some())
                .unwrap_or(false)
            {
                break;
            }
            layout_component = component
                .with(|component| component.as_component()?.parent_handle())
                .flatten();
        }
        let Some(layout_component) = layout_component else {
            return false;
        };
        let Some(mut element_bounds) = layout_component
            .with(|component| {
                component
                    .as_layout_component()
                    .map(LayoutComponent::world_bounds)
            })
            .flatten()
        else {
            return false;
        };
        let mut moved = false;

        while let Some(parent) = traversal.next() {
            if traversal.did_cross_boundary() {
                if let (Some(host), Some(source_artboard)) =
                    (traversal.crossing_host(), traversal.source_artboard())
                {
                    if let Some(host_transform) = host
                        .with(|host| {
                            host.as_artboard_host().map(|host| {
                                host.world_transform_for_artboard(source_artboard.clone())
                            })
                        })
                        .flatten()
                    {
                        let minimum = host_transform
                            * Vec2D::new(element_bounds.left(), element_bounds.top());
                        let maximum = host_transform
                            * Vec2D::new(element_bounds.right(), element_bounds.bottom());
                        element_bounds = Aabb::new(minimum.x, minimum.y, maximum.x, maximum.y);
                    }
                }
            }
            let constraints = parent
                .with(|parent| {
                    parent
                        .as_transform_component()
                        .map(|component| component.constraints().to_vec())
                })
                .flatten();
            let Some(constraints) = constraints else {
                continue;
            };
            for constraint in constraints {
                moved |= constraint
                    .with_downcast_mut::<ScrollConstraint, _>(|scroll_constraint| {
                        Self::scroll_constraint_to_show_bounds(
                            scroll_constraint,
                            element_bounds,
                            move_to,
                        )
                    })
                    .unwrap_or(false);
            }
        }
        moved
    }

    /// Whether the constraint's effective offset changed.
    fn scroll_constraint_to_show_bounds(
        constraint: &mut ScrollConstraint,
        element_bounds: Aabb,
        move_to: fn(&mut ScrollConstraint, Vec2D),
    ) -> bool {
        let Some(_content) = constraint.content_handle() else {
            return false;
        };
        let Some(viewport) = constraint.viewport_handle() else {
            return false;
        };
        let Some(viewport_transform) = viewport
            .with(|viewport| {
                viewport
                    .as_layout_component()
                    .map(|viewport| viewport.world_transform())
            })
            .flatten()
        else {
            return false;
        };
        let scrollport = constraint.css_scrollport();
        let viewport_world_x = viewport_transform[4] + scrollport.map_or(0.0, |port| port.left());
        let viewport_world_y = viewport_transform[5] + scrollport.map_or(0.0, |port| port.top());
        let viewport_width = constraint.viewport_width();
        let viewport_height = constraint.viewport_height();
        let viewport_left = element_bounds.left() - viewport_world_x;
        let viewport_top = element_bounds.top() - viewport_world_y;
        let viewport_right = element_bounds.right() - viewport_world_x;
        let viewport_bottom = element_bounds.bottom() - viewport_world_y;
        let effective_scroll_x = constraint.effective_scroll_offset_x();
        let effective_scroll_y = constraint.effective_scroll_offset_y();
        let mut delta_x = 0.0;
        let mut delta_y = 0.0;
        if constraint.base.constrains_horizontal() {
            let element_width = viewport_right - viewport_left;
            if element_width > viewport_width {
                delta_x = -viewport_left;
            } else if viewport_left < 0.0 {
                delta_x = -viewport_left;
            } else if viewport_right > viewport_width {
                delta_x = -(viewport_right - viewport_width);
            }
        }
        if constraint.base.constrains_vertical() {
            let element_height = viewport_bottom - viewport_top;
            if element_height > viewport_height {
                delta_y = -viewport_top;
            } else if viewport_top < 0.0 {
                delta_y = -viewport_top;
            } else if viewport_bottom > viewport_height {
                delta_y = -(viewport_bottom - viewport_height);
            }
        }
        if delta_x != 0.0 || delta_y != 0.0 {
            let current = Vec2D::new(effective_scroll_x, effective_scroll_y);
            let delta = constraint.logical_scroll_delta(Vec2D::new(delta_x, delta_y));
            let target = current + delta;
            let snapped = constraint.nearest_snap_offset_in_direction(current, target);
            move_to(constraint, snapped);
            return Vec2D::new(
                constraint.effective_scroll_offset_x(),
                constraint.effective_scroll_offset_y(),
            ) != current;
        }
        false
    }

    pub fn focused_occurrence(owner: &CoreHandle) {
        let Some((parent, traversal)) = owner.with_downcast::<Self, _>(|focus| {
            (
                focus.component().parent_handle(),
                ParentTraversal::from_component(focus.component()),
            )
        }) else {
            return;
        };
        // Scroll dirt can return through descendants to this FocusData.
        // Release its arena borrow before moving the content.
        let _ = Self::scroll_into_view(parent, traversal, |constraint, target| {
            constraint.scroll_to_position(target.x, target.y)
        });
        owner.with_downcast_mut::<Self, _>(Self::focused_after_scroll);
    }

    fn focused_after_scroll(&mut self) {
        self.focus_listeners
            .erase_if(|listener| !RuntimeFocusListenerHandle::is_alive(listener));
        for listener in self.focus_listeners.iter() {
            listener.notify(true);
        }
        if let Some(sibling) = find_sibling_semantic_data(self.component()) {
            sibling.with_downcast_mut::<SemanticData, _>(|sibling| sibling.set_focused_state(true));
        }
        if let Some(parent) = self.component().parent_handle() {
            parent.with_mut(|parent| {
                if let Some(text_input) = parent.as_text_input_mut() {
                    text_input.focused_with_focus_data(Some(self));
                }
            });
        }
    }

    pub fn blurred(&mut self) {
        self.focus_listeners
            .erase_if(|listener| !RuntimeFocusListenerHandle::is_alive(listener));
        for listener in self.focus_listeners.iter() {
            listener.notify(false);
        }
        if let Some(sibling) = find_sibling_semantic_data(self.component()) {
            sibling
                .with_downcast_mut::<SemanticData, _>(|sibling| sibling.set_focused_state(false));
        }
        if let Some(parent) = self.component().parent_handle() {
            parent.with_mut(|parent| {
                if let Some(text_input) = parent.as_text_input_mut() {
                    text_input.blurred();
                }
            });
        }
    }

    pub fn focus_flags_changed(&mut self) {
        if let Some(node) = &self.focus_node {
            let mut node = node.borrow_mut();
            node.set_can_focus(self.base.focus_flags() & FocusDataBase::CAN_FOCUS_BITMASK != 0);
            node.set_can_touch(self.base.focus_flags() & FocusDataBase::CAN_TOUCH_BITMASK != 0);
            node.set_can_traverse(
                self.base.focus_flags() & FocusDataBase::CAN_TRAVERSE_BITMASK != 0,
            );
        }
    }

    pub fn edge_behavior_value_changed(&mut self) {
        if let Some(node) = &self.focus_node {
            node.borrow_mut()
                .set_edge_behavior_raw(self.base.edge_behavior_value() as u8);
        }
    }

    pub fn find_parent_focus_data(&self) -> Option<CoreHandle> {
        let this = crate::mechanical_port::source::core::CoreObject::core(self).handle();
        let mut current = self.component().parent_handle();
        while let Some(parent) = current {
            let children = parent
                .with(|parent| parent.as_node().map(|parent| parent.children().to_vec()))
                .flatten()
                .unwrap_or_default();
            for child in children {
                if Some(&child) != this.as_ref()
                    && child.is_type_of(crate::mechanical_port::source::generated::focus_data_base::FocusDataBase::TYPE_KEY)
                {
                    return Some(child);
                }
            }
            current = parent
                .with(|parent| parent.as_component()?.parent_handle())
                .flatten();
        }
        None
    }

    pub fn find_closest_focus_node_handle(
        component: crate::mechanical_port::source::core::CoreHandle,
    ) -> Option<FocusNodeRef> {
        let parent = component
            .with(|component| component.as_component()?.parent_handle())
            .flatten();
        Self::find_closest_focus_node_from_parent(parent)
    }

    pub(crate) fn find_closest_focus_node_from_parent(
        mut current: Option<CoreHandle>,
    ) -> Option<FocusNodeRef> {
        while let Some(parent) = current {
            if parent.is_type_of(
                crate::mechanical_port::source::generated::artboard_base::ArtboardBase::TYPE_KEY,
            ) {
                if let Some(host) = parent
                    .with_downcast::<Artboard, _>(Artboard::host)
                    .flatten()
                {
                    let host_component = host
                        .with(|host| host.as_artboard_host()?.host_component())
                        .flatten();
                    if host_component.as_ref().is_some_and(|component| {
                        component
                            .with(|component| component.as_container_component().is_some())
                            .unwrap_or(false)
                    }) {
                        current = host_component;
                        continue;
                    }
                }
                #[cfg(feature = "tools")]
                if let Some(external_node) = parent
                    .with_downcast::<Artboard, _>(Artboard::external_parent_focus_node)
                    .flatten()
                {
                    return Some(external_node);
                }
                return None;
            }
            let children = parent
                .with(|parent| parent.as_node().map(|node| node.children().to_vec()))
                .flatten()
                .unwrap_or_default();
            for child in children {
                if child.is_type_of(FocusDataBase::TYPE_KEY)
                    && let Some(node) =
                        child.with_downcast_mut::<FocusData, _>(FocusData::focus_node)
                {
                    return Some(node);
                }
            }
            current = parent
                .with(|parent| parent.as_component()?.parent_handle())
                .flatten();
        }
        None
    }
}

impl std::ops::Deref for FocusData {
    type Target = FocusDataBase;

    fn deref(&self) -> &Self::Target {
        &self.base
    }
}

impl std::ops::DerefMut for FocusData {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.base
    }
}
