use crate::mechanical_port::source::{
    artboard::Artboard,
    component::Component,
    component_dirt::ComponentDirt,
    core::{CoreHandle, CoreObject},
    focus_data::FocusData,
    generated::{focus_data_base::FocusDataBase, semantic::semantic_data_base::SemanticDataBase},
    layout_component::LayoutComponent,
    semantic::{
        semantic_dirt::SemanticDirt,
        semantic_inference_registry::{resolve_inferred_semantics, supports_inferred_semantics},
        semantic_listener::SemanticListener,
        semantic_manager::RuntimeSemanticManagerHandle,
        semantic_node::{SemanticNode, SemanticNodeRef},
        semantic_provider::semantic_bounds,
        semantic_snapshot::Bounds,
        semantic_state::SemanticState,
        semantic_trait::SemanticTrait,
    },
};
use std::{rc::Rc, vec::Vec};

pub type SemanticListenerRef = Rc<dyn SemanticListener>;

macro_rules! semantic_trait_flag {
    ($get:ident, $set:ident, $set_with_completion:ident, $mask:ident, $property:ident) => {
        pub fn $get(&self) -> bool {
            self.base.trait_flags() & SemanticDataBase::$mask != 0
        }
        pub fn $set(&mut self, value: bool) {
            let mut completion = crate::source::core::PropertySetterCompletion::default();
            self.$set_with_completion(value, &mut completion);
            completion.finish();
        }
        pub(crate) fn $set_with_completion(
            &mut self,
            value: bool,
            completion: &mut crate::source::core::PropertySetterCompletion,
        ) {
            let flags = if value {
                self.base.trait_flags() | SemanticDataBase::$mask
            } else {
                self.base.trait_flags() & !SemanticDataBase::$mask
            };
            if !self.base.set_trait_flags_value(flags) {
                return;
            }
            self.trait_flags_changed();
            completion.record(CoreObject::core(self), SemanticDataBase::$property);
        }
    };
}

macro_rules! semantic_state_flag {
    ($get:ident, $set:ident, $set_with_completion:ident, $mask:ident, $property:ident) => {
        pub fn $get(&self) -> bool {
            self.base.state_flags() & SemanticDataBase::$mask != 0
        }
        pub fn $set(&mut self, value: bool) {
            let mut completion = crate::source::core::PropertySetterCompletion::default();
            self.$set_with_completion(value, &mut completion);
            completion.finish();
        }
        pub(crate) fn $set_with_completion(
            &mut self,
            value: bool,
            completion: &mut crate::source::core::PropertySetterCompletion,
        ) {
            let flags = if value {
                self.base.state_flags() | SemanticDataBase::$mask
            } else {
                self.base.state_flags() & !SemanticDataBase::$mask
            };
            if !self.base.set_state_flags_value(flags) {
                return;
            }
            self.state_flags_changed();
            completion.record(CoreObject::core(self), SemanticDataBase::$property);
        }
    };
}

pub struct SemanticData {
    pub base: SemanticDataBase,
    semantic_node: Option<SemanticNodeRef>,
    semantic_listeners: Vec<SemanticListenerRef>,
    // Nuxie: the last artboard frame (`Artboard::frames_advanced`) in which
    // empty bounds are retried; `None` when no retry is pending.
    bounds_retry_until: Option<u64>,
    owner_hidden: bool,
    // Our layer: the owner is not a drawable and is at `visibility: hidden`
    // (css_layout/visibility.rs), which a drawable owner answers for itself.
    owner_hidden_in_place: bool,
}

impl Default for SemanticData {
    fn default() -> Self {
        Self {
            base: SemanticDataBase::default(),
            semantic_node: None,
            semantic_listeners: Vec::new(),
            bounds_retry_until: None,
            owner_hidden: false,
            owner_hidden_in_place: false,
        }
    }
}

impl SemanticData {
    fn component(&self) -> &Component {
        &self.base.base
    }

    fn component_mut(&mut self) -> &mut Component {
        &mut self.base.base
    }

    fn self_handle(&self) -> Option<CoreHandle> {
        CoreObject::core(self).handle()
    }

    pub fn existing_semantic_node(&self) -> Option<SemanticNodeRef> {
        self.semantic_node.clone()
    }

    pub fn has_semantic_node(&self) -> bool {
        self.semantic_node.is_some()
    }

    pub fn is_collapsed(&self) -> bool {
        self.component().is_collapsed()
    }

    pub fn manager_is(&self, manager: &RuntimeSemanticManagerHandle) -> bool {
        self.semantic_node
            .as_ref()
            .and_then(|node| node.borrow().manager())
            .as_ref()
            .is_some_and(|current| current.ptr_eq(manager))
    }

    pub fn find_parent_semantic_data_handle(&self) -> Option<CoreHandle> {
        let mut current = self.component().parent_handle().and_then(|owner| {
            owner
                .with(|owner| owner.component_parent_handle())
                .flatten()
        });
        while let Some(component) = current {
            let found = component
                .with(|component| {
                    component.as_node()?.children().iter().find_map(|child| {
                        child
                            .is_type_of(SemanticDataBase::TYPE_KEY)
                            .then(|| child.clone())
                    })
                })
                .flatten();
            if found.is_some() {
                return found;
            }
            current = component
                .with(|component| component.component_parent_handle())
                .flatten();
        }
        None
    }

    pub(crate) fn find_closest_semantic_node_from_node(
        node: &crate::mechanical_port::source::node::Node,
    ) -> Option<SemanticNodeRef> {
        // The starting non-Artboard Node may be the active callback receiver.
        // Read its real children before walking the retained parent chain.
        for child in node.children() {
            if child.is_type_of(crate::mechanical_port::source::generated::semantic::semantic_data_base::SemanticDataBase::TYPE_KEY) {
                return child.with_mut(|child| {
                    child.as_semantic_data_mut().expect("SemanticData descendant").semantic_node()
                });
            }
        }
        Self::find_closest_semantic_node_handle(node.parent_handle())
    }

    pub fn find_closest_semantic_node_handle(start: Option<CoreHandle>) -> Option<SemanticNodeRef> {
        let mut current = start;
        while let Some(component) = current {
            if component.is_type_of(
                crate::mechanical_port::source::generated::artboard_base::ArtboardBase::TYPE_KEY,
            ) {
                return component
                    .with_downcast::<Artboard, _>(Artboard::semantic_boundary_node)
                    .flatten();
            }

            let semantic_data = component
                .with(|component| {
                    component.as_node()?.children().iter().find_map(|child| {
                        child
                            .is_type_of(SemanticDataBase::TYPE_KEY)
                            .then(|| child.clone())
                    })
                })
                .flatten();
            if let Some(semantic_data) = semantic_data {
                return semantic_data
                    .with_mut(|semantic_data| {
                        semantic_data
                            .as_semantic_data_mut()
                            .map(SemanticData::semantic_node)
                    })
                    .flatten();
            }
            current = component
                .with(|component| component.component_parent_handle())
                .flatten();
        }
        None
    }

    fn sibling_focus_data(&self) -> Option<CoreHandle> {
        self.component().parent_handle().and_then(|parent| {
            parent
                .with(|parent| {
                    parent.as_node()?.children().iter().find_map(|child| {
                        child
                            .is_type_of(FocusDataBase::TYPE_KEY)
                            .then(|| child.clone())
                    })
                })
                .flatten()
        })
    }

    pub fn semantic_node(&mut self) -> SemanticNodeRef {
        if let Some(node) = &self.semantic_node {
            return node.clone();
        }

        let node = SemanticNode::new(0);
        {
            let mut node = node.borrow_mut();
            node.core_owner = self.component().parent_handle();
            self.owner_hidden = self.is_drawable_hidden();
            node.semantic_data = self.self_handle();
            node.role = self.base.role();
            node.label = self.base.label().to_owned();
            node.value = self.base.value().to_owned();
            node.hint = self.base.hint().to_owned();
            node.heading_level = self.base.heading_level();
            node.state_flags = self.base.state_flags();
            node.trait_flags = self.base.trait_flags()
                | if self.sibling_focus_data().is_some() {
                    SemanticTrait::FOCUSABLE.0
                } else {
                    0
                };
        }
        self.semantic_node = Some(node.clone());
        self.apply_inferred_semantics_if_needed();
        self.arm_bounds_retry();
        self.update_world_bounds();
        node
    }

    pub fn semantic_id(&self) -> u32 {
        self.semantic_node
            .as_ref()
            .map_or(0, |node| node.borrow().id())
    }

    pub fn set_focused_state(&mut self, focused: bool) {
        let Some(node) = &self.semantic_node else {
            return;
        };
        let mut node = node.borrow_mut();
        if focused {
            node.state_flags |= SemanticState::FOCUSED.0;
        } else {
            node.state_flags &= !SemanticState::FOCUSED.0;
        }
        drop(node);
        self.mark_content_dirty();
    }

    pub fn request_focus_handle(owner: &CoreHandle) -> bool {
        let Some(focus_data) = owner
            .with_downcast::<Self, _>(Self::sibling_focus_data)
            .flatten()
        else {
            return false;
        };
        let Some(focus_manager) = owner
            .with_downcast::<Self, _>(|data| {
                data.component()
                    .with_artboard(Artboard::focus_manager_handle)
                    .flatten()
            })
            .flatten()
        else {
            return false;
        };
        let Some(focus_node) = focus_data.with_downcast_mut::<FocusData, _>(FocusData::focus_node)
        else {
            return false;
        };
        // setFocus synchronously calls FocusData::focused, which writes this
        // same SemanticData. No semantic owner borrow may cross that callback.
        focus_manager.with_focus_manager_mut(|manager| manager.set_focus(focus_node));
        true
    }

    fn resolve_parent_node(&mut self) -> Option<SemanticNodeRef> {
        if let Some(parent) = self.find_parent_semantic_data_handle() {
            let parent = parent
                .with_mut(|parent| {
                    parent
                        .as_semantic_data_mut()
                        .map(SemanticData::semantic_node)
                })
                .flatten();
            if parent.is_some() {
                return parent;
            }
        }
        self.component()
            .with_artboard(Artboard::semantic_boundary_node)
            .flatten()
    }

    pub fn register_with_manager(
        &mut self,
        manager: RuntimeSemanticManagerHandle,
        fallback_parent: Option<SemanticNodeRef>,
    ) -> SemanticNodeRef {
        let parent = self.resolve_parent_node().or(fallback_parent);
        let node = self.semantic_node();
        manager.add_child(parent, node.clone());
        node
    }

    pub fn detach_if_managed_by(&mut self, manager: &RuntimeSemanticManagerHandle) {
        let Some(node) = self.semantic_node.as_ref() else {
            return;
        };
        if node
            .borrow()
            .manager()
            .as_ref()
            .is_some_and(|current| current.ptr_eq(manager))
        {
            manager.remove_child(node);
        }
    }

    pub fn collapse_after_component(&mut self, _value: bool) {
        self.sync_semantic_tree_visibility();
    }

    pub fn build_dependencies(&mut self) {
        self.component_mut().build_dependencies();
        let (Some(parent), Some(this)) = (self.component().parent_handle(), self.self_handle())
        else {
            return;
        };
        parent.with_mut(|parent| {
            parent.component_add_dependent(this);
        });
    }

    pub fn update(&mut self, value: ComponentDirt) {
        if Component::has_dirt_in(value, ComponentDirt::COLLAPSED) {
            self.sync_semantic_tree_visibility();
        }
        if Component::has_dirt_in(value, ComponentDirt::WORLD_TRANSFORM) {
            self.apply_inferred_semantics_if_needed();
            self.update_world_bounds();
        }
        if Component::has_dirt_in(value, ComponentDirt::PATH) {
            self.update_world_bounds();
        }
    }

    fn apply_inferred_semantics_if_needed(&mut self) {
        if self.base.role() != 0 || !self.base.label().is_empty() || self.semantic_node.is_none() {
            return;
        }
        let parent = self.component().parent_handle();
        let mut inferred = Default::default();
        if !resolve_inferred_semantics(parent.as_ref(), &mut inferred)
            && !supports_inferred_semantics(parent.as_ref())
        {
            return;
        }
        // A supported provider with no current content (for example empty Text)
        // withdraws its previous inference. Keep authored role/label overrides
        // above, and leave unavailable providers alone.

        let Some(node) = &self.semantic_node else {
            return;
        };
        if node.borrow().role == inferred.role && node.borrow().label == inferred.label {
            return;
        }
        let mut node = node.borrow_mut();
        node.role = inferred.role;
        node.label = inferred.label;
        drop(node);
        self.mark_content_dirty();
    }

    fn mark_content_dirty(&self) {
        let Some(node) = &self.semantic_node else {
            return;
        };
        let Some(manager) = node.borrow().manager() else {
            return;
        };
        if self.component().parent_handle().is_none() {
            return;
        }
        manager.with_semantic_manager_mut(|manager| {
            manager.mark_node_dirty(self.semantic_id(), SemanticDirt::CONTENT)
        });
    }

    /// Whether the owner is hidden: a drawable's own answer
    /// (`Drawable::is_hidden`, through `drawable_is_hidden`), or, our layer,
    /// a group owner at `visibility: hidden`.
    fn is_drawable_hidden(&self) -> bool {
        self.component().parent_handle().is_some_and(|parent| {
            parent
                .with(|parent| {
                    if parent.as_drawable().is_some() {
                        parent.drawable_is_hidden()
                    } else {
                        self.owner_hidden_in_place
                    }
                })
                .unwrap_or(false)
        })
    }

    /// Our layer: this node is left out of the reading order only because
    /// its owner is at `visibility: hidden`. The node is not read, but a
    /// node under it whose owner sets itself visible still is, as CSS reads
    /// a visible child of a hidden element (css_layout/visibility.rs).
    pub(crate) fn is_hidden_in_place_only(&self) -> bool {
        if !self.owner_hidden
            || self.is_collapsed()
            || self.base.state_flags() & SemanticState::HIDDEN.0 != 0
        {
            return false;
        }
        let Some(parent) = self.component().parent_handle() else {
            return false;
        };
        // A leaving element is out of the tree with all it holds (UNIV-7710),
        // so nothing under it is passed through.
        if LayoutComponent::is_within_leaving_or_sleeping_in_artboard(&parent) {
            return false;
        }
        parent
            .with(|parent| {
                if parent.component_is_collapsed() {
                    return false;
                }
                match parent.as_drawable() {
                    Some(drawable) => {
                        drawable.is_hidden_in_place()
                            && !drawable.is_hidden_except_in_place()
                            && !parent
                                .as_layout_component()
                                .is_some_and(|layout| layout.is_collapsed())
                    }
                    None => self.owner_hidden_in_place,
                }
            })
            .unwrap_or(false)
    }

    /// Our layer: the owner's `visibility` was resolved
    /// (css_layout/visibility.rs). `owner_in_place` is a group owner's
    /// value; a drawable owner's is its own bit. The reading order hears of
    /// the node when that shows or hides its owner.
    pub(crate) fn owner_visibility_resolved(&mut self, owner_in_place: bool) {
        self.owner_hidden_in_place = owner_in_place;
        if self.is_drawable_hidden() != self.owner_hidden {
            self.sync_semantic_tree_visibility();
        }
    }

    pub fn is_excluded_from_semantic_tree(&self) -> bool {
        if self.is_collapsed() || self.base.state_flags() & SemanticState::HIDDEN.0 != 0 {
            return true;
        }
        let Some(parent) = self.component().parent_handle() else {
            return false;
        };
        let hidden = parent
            .with(|parent| {
                // Upstream does not exclude opacity-zero or clipped content:
                // authored semantic Hidden is the explicit accessibility gate.
                parent.component_is_collapsed() || self.owner_hidden
            })
            .unwrap_or(false);
        // Our layer (UNIV-7710): a leaving element is out of the tree. Up
        // this artboard only: what holds the artboard is its boundary
        // node's to answer (`SemanticManager::is_hidden_node`), and a
        // record syncs here while its artboard's host may be held.
        hidden || LayoutComponent::is_within_leaving_or_sleeping_in_artboard(&parent)
    }

    fn sync_semantic_tree_visibility(&mut self) {
        self.owner_hidden = self.is_drawable_hidden();
        let Some(node) = self.semantic_node.clone() else {
            return;
        };
        let Some(manager) = node.borrow().manager() else {
            return;
        };
        manager.with_semantic_manager_mut(|manager| manager.mark_dirty(SemanticDirt::STRUCTURE));
        if self.is_excluded_from_semantic_tree() {
            return;
        }
        self.arm_bounds_retry();
        self.update_world_bounds();
        self.component_mut()
            .add_dirt(ComponentDirt::WORLD_TRANSFORM, false);
        self.apply_inferred_semantics_if_needed();
    }

    /// The artboard frames this record's artboard has advanced, 0 without
    /// an artboard.
    fn frames_advanced(&self) -> u64 {
        self.component()
            .artboard_handle()
            .and_then(|artboard| artboard.with_downcast::<Artboard, _>(Artboard::frames_advanced))
            .unwrap_or(0)
    }

    /// Upstream's `m_boundsRetryPending = true`: empty bounds are retried
    /// until the end of the next frame the artboard advances.
    fn arm_bounds_retry(&mut self) {
        self.bounds_retry_until = Some(self.frames_advanced() + 1);
    }

    fn update_world_bounds(&mut self) {
        if self.semantic_node.is_none() {
            return;
        }
        let Some(parent) = self.component().parent_handle() else {
            return;
        };
        let bounds = semantic_bounds(Some(&parent));
        if bounds.is_empty_or_nan()
            && self
                .bounds_retry_until
                .is_some_and(|until| self.frames_advanced() <= until)
        {
            // Nuxie: the record's update can run before its shape's path is
            // built in the same update pass, and nothing marks the record
            // again once the path is built, so empty bounds are read again
            // on the next update. Upstream retries for as long as the bounds
            // stay empty, so a record over a box that stays empty (a text
            // with no words) is dirtied on every update and its page never
            // settles (UNIV-7008). Here the retry ends with the next frame
            // the artboard advances, whose update passes (at most the
            // settle loop's) have built the paths; a later update keeps the
            // bounds, empty or not.
            //
            // The empty bounds read here are written while the retry runs,
            // so the node's box is the one the retry will keep, not the
            // unmeasured placeholder, and a page whose box stays empty keeps
            // its tree version when the retry ends (UNIV-7138). A box with a
            // NaN side is written as the empty box at the origin, so it
            // reads as unchanged on the next update.
            let bounds = if [bounds.min_x, bounds.min_y, bounds.max_x, bounds.max_y]
                .iter()
                .any(|value| value.is_nan())
            {
                Bounds::default()
            } else {
                bounds
            };
            self.write_bounds(bounds);
            self.component_mut()
                .add_dirt(ComponentDirt::WORLD_TRANSFORM, false);
            return;
        }
        self.bounds_retry_until = None;
        self.write_bounds(bounds);
    }

    /// The node's box becomes `bounds`, its manager told only when they
    /// differ from what it holds.
    fn write_bounds(&mut self, bounds: Bounds) {
        let Some(node) = &self.semantic_node else {
            return;
        };
        if node.borrow().bounds == bounds {
            return;
        }
        node.borrow_mut().bounds = bounds;
        let manager = { node.borrow().manager() };
        if let Some(manager) = manager {
            manager.with_semantic_manager_mut(|manager| {
                manager.mark_node_dirty(self.semantic_id(), SemanticDirt::BOUNDS)
            });
        }
    }

    fn notify_property_changed(&mut self, property_key: u16) {
        self.base
            .base
            .base
            .base
            .notify_property_changed(property_key);
    }

    pub fn role_changed(&mut self) {
        let Some(node) = &self.semantic_node else {
            return;
        };
        if node.borrow().role == self.base.role() {
            return;
        }
        node.borrow_mut().role = self.base.role();
        self.mark_content_dirty();
    }

    pub fn label_changed(&mut self) {
        let Some(node) = &self.semantic_node else {
            return;
        };
        if node.borrow().label == self.base.label() {
            return;
        }
        node.borrow_mut().label = self.base.label().to_owned();
        self.mark_content_dirty();
    }

    pub fn value_changed(&mut self) {
        let Some(node) = &self.semantic_node else {
            return;
        };
        if node.borrow().value == self.base.value() {
            return;
        }
        node.borrow_mut().value = self.base.value().to_owned();
        self.mark_content_dirty();
    }

    pub fn hint_changed(&mut self) {
        let Some(node) = &self.semantic_node else {
            return;
        };
        if node.borrow().hint == self.base.hint() {
            return;
        }
        node.borrow_mut().hint = self.base.hint().to_owned();
        self.mark_content_dirty();
    }

    pub fn heading_level_changed(&mut self) {
        let Some(node) = &self.semantic_node else {
            return;
        };
        if node.borrow().heading_level == self.base.heading_level() {
            return;
        }
        node.borrow_mut().heading_level = self.base.heading_level();
        self.mark_content_dirty();
    }

    pub fn trait_flags_changed(&mut self) {
        let Some(node) = &self.semantic_node else {
            return;
        };
        if node.borrow().trait_flags == self.base.trait_flags() {
            return;
        }
        node.borrow_mut().trait_flags = self.base.trait_flags();
        self.mark_content_dirty();
    }

    pub fn state_flags_changed(&mut self) {
        // Our layer (UNIV-8194): every state write ends here, so a press
        // held under this data hears it turn disabled or hidden at once,
        // with or without a semantic node.
        if self.blocks_activation() {
            for listener in &self.semantic_listeners {
                listener.on_semantic_activation_blocked();
            }
        }
        let Some(node) = &self.semantic_node else {
            return;
        };
        if node.borrow().state_flags == self.base.state_flags() {
            return;
        }
        let was_hidden = node.borrow().state_flags & SemanticState::HIDDEN.0 != 0;
        node.borrow_mut().state_flags = self.base.state_flags();
        self.mark_content_dirty();
        if was_hidden != (self.base.state_flags() & SemanticState::HIDDEN.0 != 0) {
            self.sync_semantic_tree_visibility();
        }
    }

    pub fn set_role(&mut self, value: u32) {
        if self.base.set_role_value(value) {
            self.role_changed();
            self.notify_property_changed(SemanticDataBase::ROLE_PROPERTY_KEY);
        }
    }

    pub fn set_label(&mut self, value: String) {
        if self.base.set_label_value(value) {
            self.label_changed();
            self.notify_property_changed(SemanticDataBase::LABEL_PROPERTY_KEY);
        }
    }

    pub fn set_value(&mut self, value: String) {
        if self.base.set_value_value(value) {
            self.value_changed();
            self.notify_property_changed(SemanticDataBase::VALUE_PROPERTY_KEY);
        }
    }

    pub fn set_hint(&mut self, value: String) {
        if self.base.set_hint_value(value) {
            self.hint_changed();
            self.notify_property_changed(SemanticDataBase::HINT_PROPERTY_KEY);
        }
    }

    pub fn set_heading_level(&mut self, value: u32) {
        if self.base.set_heading_level_value(value) {
            self.heading_level_changed();
            self.notify_property_changed(SemanticDataBase::HEADING_LEVEL_PROPERTY_KEY);
        }
    }

    pub fn set_trait_flags(&mut self, value: u32) {
        if self.base.set_trait_flags_value(value) {
            self.trait_flags_changed();
            self.notify_property_changed(SemanticDataBase::TRAIT_FLAGS_PROPERTY_KEY);
        }
    }

    pub fn set_state_flags(&mut self, value: u32) {
        if self.base.set_state_flags_value(value) {
            self.state_flags_changed();
            self.notify_property_changed(SemanticDataBase::STATE_FLAGS_PROPERTY_KEY);
        }
    }

    semantic_trait_flag!(
        is_expandable,
        set_is_expandable,
        set_is_expandable_with_completion,
        IS_EXPANDABLE_BITMASK,
        IS_EXPANDABLE_PROPERTY_KEY
    );
    semantic_trait_flag!(
        is_selectable,
        set_is_selectable,
        set_is_selectable_with_completion,
        IS_SELECTABLE_BITMASK,
        IS_SELECTABLE_PROPERTY_KEY
    );
    semantic_trait_flag!(
        is_checkable,
        set_is_checkable,
        set_is_checkable_with_completion,
        IS_CHECKABLE_BITMASK,
        IS_CHECKABLE_PROPERTY_KEY
    );
    semantic_trait_flag!(
        is_toggleable,
        set_is_toggleable,
        set_is_toggleable_with_completion,
        IS_TOGGLEABLE_BITMASK,
        IS_TOGGLEABLE_PROPERTY_KEY
    );
    semantic_trait_flag!(
        is_requirable,
        set_is_requirable,
        set_is_requirable_with_completion,
        IS_REQUIRABLE_BITMASK,
        IS_REQUIRABLE_PROPERTY_KEY
    );
    semantic_trait_flag!(
        is_enablable,
        set_is_enablable,
        set_is_enablable_with_completion,
        IS_ENABLABLE_BITMASK,
        IS_ENABLABLE_PROPERTY_KEY
    );
    semantic_trait_flag!(
        is_focusable,
        set_is_focusable,
        set_is_focusable_with_completion,
        IS_FOCUSABLE_BITMASK,
        IS_FOCUSABLE_PROPERTY_KEY
    );
    semantic_state_flag!(
        is_expanded,
        set_is_expanded,
        set_is_expanded_with_completion,
        IS_EXPANDED_BITMASK,
        IS_EXPANDED_PROPERTY_KEY
    );
    semantic_state_flag!(
        is_selected,
        set_is_selected,
        set_is_selected_with_completion,
        IS_SELECTED_BITMASK,
        IS_SELECTED_PROPERTY_KEY
    );
    pub fn is_checked(&self) -> u8 {
        ((self.base.state_flags() & SemanticDataBase::IS_CHECKED_FIELD_MASK)
            >> SemanticDataBase::IS_CHECKED_BIT_OFFSET) as u8
    }

    pub fn set_is_checked(&mut self, value: u8) {
        let mut completion = crate::source::core::PropertySetterCompletion::default();
        self.set_is_checked_with_completion(value, &mut completion);
        completion.finish();
    }
    pub(crate) fn set_is_checked_with_completion(
        &mut self,
        value: u8,
        completion: &mut crate::source::core::PropertySetterCompletion,
    ) {
        if self.is_checked() == value {
            return;
        }
        let flags = (self.base.state_flags() & !SemanticDataBase::IS_CHECKED_FIELD_MASK)
            | ((u32::from(value) << SemanticDataBase::IS_CHECKED_BIT_OFFSET)
                & SemanticDataBase::IS_CHECKED_FIELD_MASK);
        self.base.set_state_flags_value(flags);
        self.state_flags_changed();
        completion.record(
            CoreObject::core(self),
            SemanticDataBase::STATE_FLAGS_PROPERTY_KEY,
        );
    }

    semantic_state_flag!(
        is_toggled,
        set_is_toggled,
        set_is_toggled_with_completion,
        IS_TOGGLED_BITMASK,
        IS_TOGGLED_PROPERTY_KEY
    );
    semantic_state_flag!(
        is_required,
        set_is_required,
        set_is_required_with_completion,
        IS_REQUIRED_BITMASK,
        IS_REQUIRED_PROPERTY_KEY
    );
    semantic_state_flag!(
        is_disabled,
        set_is_disabled,
        set_is_disabled_with_completion,
        IS_DISABLED_BITMASK,
        IS_DISABLED_PROPERTY_KEY
    );
    semantic_state_flag!(
        is_focused,
        set_is_focused,
        set_is_focused_with_completion,
        IS_FOCUSED_BITMASK,
        IS_FOCUSED_PROPERTY_KEY
    );
    semantic_state_flag!(
        is_hidden,
        set_is_hidden,
        set_is_hidden_with_completion,
        IS_HIDDEN_BITMASK,
        IS_HIDDEN_PROPERTY_KEY
    );
    semantic_state_flag!(
        is_live_region,
        set_is_live_region,
        set_is_live_region_with_completion,
        IS_LIVE_REGION_BITMASK,
        IS_LIVE_REGION_PROPERTY_KEY
    );
    semantic_state_flag!(
        is_read_only,
        set_is_read_only,
        set_is_read_only_with_completion,
        IS_READ_ONLY_BITMASK,
        IS_READ_ONLY_PROPERTY_KEY
    );
    semantic_state_flag!(
        is_modal,
        set_is_modal,
        set_is_modal_with_completion,
        IS_MODAL_BITMASK,
        IS_MODAL_PROPERTY_KEY
    );
    semantic_state_flag!(
        is_obscured,
        set_is_obscured,
        set_is_obscured_with_completion,
        IS_OBSCURED_BITMASK,
        IS_OBSCURED_PROPERTY_KEY
    );
    semantic_state_flag!(
        is_multiline,
        set_is_multiline,
        set_is_multiline_with_completion,
        IS_MULTILINE_BITMASK,
        IS_MULTILINE_PROPERTY_KEY
    );

    pub fn add_semantic_listener(&mut self, listener: SemanticListenerRef) {
        self.semantic_listeners.push(listener);
    }

    pub fn remove_semantic_listener(&mut self, listener: &SemanticListenerRef) {
        if let Some(index) = self
            .semantic_listeners
            .iter()
            .position(|current| Rc::ptr_eq(current, listener))
        {
            self.semantic_listeners.remove(index);
        }
    }

    pub fn fire_semantic_tap(&self) {
        for listener in &self.semantic_listeners {
            listener.on_semantic_tap();
        }
    }

    /// Whether this data stops a press on its owner, or below it, from
    /// acting: it is disabled or hidden.
    pub(crate) fn blocks_activation(&self) -> bool {
        self.is_disabled() || self.is_hidden()
    }

    pub fn supports_semantic_action(&self, action: u8) -> bool {
        !self.blocks_activation()
            && self
                .semantic_listeners
                .iter()
                .any(|listener| listener.supports_semantic_action(action))
    }

    pub fn fire_semantic_increase(&self) {
        for listener in &self.semantic_listeners {
            listener.on_semantic_increase();
        }
    }

    pub fn fire_semantic_decrease(&self) {
        for listener in &self.semantic_listeners {
            listener.on_semantic_decrease();
        }
    }
}

impl Drop for SemanticData {
    fn drop(&mut self) {
        let Some(node) = self.semantic_node.as_ref() else {
            return;
        };
        let manager = { node.borrow().manager() };
        if let Some(manager) = manager {
            manager.remove_child(node);
        }
    }
}

#[cfg(test)]
#[path = "semantic_bounds_retry_tests.rs"]
mod semantic_bounds_retry_tests;

#[cfg(test)]
mod inference_tests {
    use super::*;
    use crate::mechanical_port::source::{
        core::CoreArena,
        core_context::CoreContext,
        text::{text::Text, text_value_run::TextValueRun},
    };

    struct Context {
        arena: CoreArena,
        text: CoreHandle,
    }
    impl CoreContext for Context {
        fn core_arena(&self) -> &CoreArena {
            &self.arena
        }
        fn resolve_handle(&self, id: u32) -> Option<CoreHandle> {
            (id == 1).then(|| self.text.clone())
        }
    }

    #[test]
    fn inferred_label_tracks_text_becoming_empty_and_reappearing() {
        let arena = CoreArena::default();
        let run = arena.insert(TextValueRun::default());
        let text = arena.insert(Text::default());
        text.with_downcast_mut::<Text, _>(|text| text.add_run(run.clone()))
            .unwrap();
        let data = arena.insert(SemanticData::default());
        let mut context = Context { arena, text };
        data.with_downcast_mut::<SemanticData, _>(|data| {
            data.component_mut().base.set_parent_id_value(1);
            data.component_mut().on_added_dirty(&mut context);
        })
        .unwrap();
        let manager = RuntimeSemanticManagerHandle::new(
            crate::mechanical_port::source::semantic::semantic_manager::SemanticManager::new(),
        );
        let mut registered = false;
        for value in ["Current offer", "", "Updated offer"] {
            run.with_downcast_mut::<TextValueRun, _>(|run| {
                run.base.set_text_value(value.to_owned());
            })
            .unwrap();
            let node = data
                .with_downcast_mut::<SemanticData, _>(|data| {
                    data.semantic_node();
                    data.update(ComponentDirt::WORLD_TRANSFORM);
                    data.existing_semantic_node().unwrap()
                })
                .unwrap();
            assert_eq!(
                node.borrow().label,
                value,
                "inferred label must follow visible text"
            );
            if !registered {
                manager.add_child(None, node.clone());
                registered = true;
                manager.with_semantic_manager_mut(|manager| manager.drain_diff());
            } else {
                let diff = manager.with_semantic_manager_mut(|manager| manager.drain_diff());
                assert!(
                    diff.updated_semantic
                        .iter()
                        .any(|item| item.id == node.borrow().id && item.label == value)
                );
            }
        }
    }
}
