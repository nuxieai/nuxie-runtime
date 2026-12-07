use crate::mechanical_port::source::{
    component::{Component, ComponentOccurrenceHandle},
    core::CoreHandle,
    generated::{
        container_component_base::ContainerComponentBase, core_registry::CoreCapabilities,
    },
    math::vec2d::Vec2D,
};

pub struct ContainerComponent {
    pub base: ContainerComponentBase,
    children: Vec<CoreHandle>,
    component_children: Vec<ComponentOccurrenceHandle>,
}

impl Default for ContainerComponent {
    fn default() -> Self {
        Self {
            base: ContainerComponentBase::default(),
            children: Vec::new(),
            component_children: Vec::new(),
        }
    }
}

impl ContainerComponent {
    pub fn children(&self) -> &[CoreHandle] {
        &self.children
    }

    pub fn children_typed<T: crate::mechanical_port::source::core::CoreType>(
        &self,
    ) -> crate::mechanical_port::source::typed_children::TypedChildren<'_, T> {
        crate::mechanical_port::source::typed_children::TypedChildren::from_handles(&self.children)
    }

    pub fn add_child(&mut self, component: CoreHandle) {
        self.component_children.push(component.clone().into());
        self.children.push(component);
    }

    /// Our layer (UNIV-7604): take `component` out of this container's
    /// children, for an element dropped by command. Both lists drop it, so
    /// they stay in step. Answers whether it was a child.
    pub(crate) fn remove_child(&mut self, component: &CoreHandle) -> bool {
        let Some(at) = self.children.iter().position(|child| child == component) else {
            return false;
        };
        self.children.remove(at);
        let authored = ComponentOccurrenceHandle::Authored(component.clone());
        if let Some(at) = self
            .component_children
            .iter()
            .position(|child| child == &authored)
        {
            self.component_children.remove(at);
        }
        true
    }

    /// Our layer (UNIV-7604): remove every child in `leaving` from both child
    /// lists in one linear pass.
    pub(crate) fn remove_children(&mut self, leaving: &std::collections::HashSet<CoreHandle>) {
        if leaving.is_empty() {
            return;
        }
        self.children.retain(|child| !leaving.contains(child));
        self.component_children.retain(|entry| match entry {
            ComponentOccurrenceHandle::Authored(child) => !leaving.contains(child),
            _ => true,
        });
    }

    /// Our layer (UNIV-7604): move the child `component` to `index` among
    /// the children, for an element created by command at a place other
    /// than the end. Its entry among the component children moves to just
    /// after the entry of the child now before it (or to the front), so the
    /// two lists keep the same order. Answers whether it was a child.
    pub(crate) fn place_child(&mut self, component: &CoreHandle, index: usize) -> bool {
        let Some(at) = self.children.iter().rposition(|child| child == component) else {
            return false;
        };
        let target = index.min(self.children.len().saturating_sub(1));
        if at != target {
            let child = self.children.remove(at);
            self.children.insert(target, child);
        }
        let authored = ComponentOccurrenceHandle::Authored(component.clone());
        if let Some(cc_at) = self
            .component_children
            .iter()
            .rposition(|child| child == &authored)
        {
            let before = target
                .checked_sub(1)
                .and_then(|before| self.children.get(before))
                .map(|before| ComponentOccurrenceHandle::Authored(before.clone()));
            let already_in_place = match &before {
                None => cc_at == 0,
                Some(before) => cc_at
                    .checked_sub(1)
                    .and_then(|prev| self.component_children.get(prev))
                    .is_some_and(|prev| prev == before),
            };
            if !already_in_place {
                let entry = self.component_children.remove(cc_at);
                let place = before
                    .and_then(|before| {
                        self.component_children
                            .iter()
                            .position(|child| child == &before)
                    })
                    .map_or(0, |before| before + 1);
                self.component_children.insert(place, entry);
            }
        }
        true
    }

    /// Our layer (UNIV-7604): seat all `placements` (`(element, after)`) that
    /// are already present in this container in batch order, in one linear pass
    /// over `children` and `component_children`. Matches calling `place_element`
    /// for each entry in order, including placing `after: None` after a leading
    /// `LayoutComponentStyle`.
    pub(crate) fn place_children(&mut self, placements: &[(CoreHandle, Option<CoreHandle>)]) {
        use crate::mechanical_port::source::generated::layout::layout_component_style_base::LayoutComponentStyleBase;
        use std::collections::{HashMap, HashSet};

        if placements.is_empty() {
            return;
        }
        let present: HashSet<&CoreHandle> = self.children.iter().collect();
        let mut valid: Vec<(&CoreHandle, Option<&CoreHandle>)> =
            Vec::with_capacity(placements.len());
        let mut placed_set: HashSet<&CoreHandle> = HashSet::with_capacity(placements.len());
        for (element, after) in placements {
            if present.contains(element) && placed_set.insert(element) {
                valid.push((element, after.as_ref()));
            }
        }
        if valid.is_empty() {
            return;
        }
        let old: Vec<CoreHandle> = self
            .children
            .iter()
            .filter(|child| !placed_set.contains(child))
            .cloned()
            .collect();
        let old_len = old.len();
        let total = old_len + valid.len();
        let mut nodes: Vec<CoreHandle> = Vec::with_capacity(total);
        nodes.extend(old);
        for (element, _) in &valid {
            nodes.push((*element).clone());
        }
        let mut prev: Vec<Option<usize>> = vec![None; total];
        let mut next: Vec<Option<usize>> = vec![None; total];
        for i in 0..old_len {
            if i > 0 {
                prev[i] = Some(i - 1);
            }
            if i + 1 < old_len {
                next[i] = Some(i + 1);
            }
        }
        let mut head: Option<usize> = (old_len > 0).then_some(0);
        let mut tail: Option<usize> = old_len.checked_sub(1);
        let mut index_of: HashMap<CoreHandle, usize> = HashMap::with_capacity(total);
        for (i, handle) in nodes[..old_len].iter().enumerate() {
            index_of.insert(handle.clone(), i);
        }

        let insert_after = |anchor: usize,
                            node: usize,
                            prev: &mut [Option<usize>],
                            next: &mut [Option<usize>],
                            tail: &mut Option<usize>| {
            let after_anchor = next[anchor];
            prev[node] = Some(anchor);
            next[node] = after_anchor;
            next[anchor] = Some(node);
            if let Some(right) = after_anchor {
                prev[right] = Some(node);
            } else {
                *tail = Some(node);
            }
        };

        for (k, (element, after)) in valid.iter().enumerate() {
            let node = old_len + k;
            match after {
                Some(after) => {
                    if let Some(&anchor) = index_of.get(*after) {
                        insert_after(anchor, node, &mut prev, &mut next, &mut tail);
                    } else if let Some(last) = tail {
                        insert_after(last, node, &mut prev, &mut next, &mut tail);
                    } else {
                        head = Some(node);
                        tail = Some(node);
                    }
                }
                None => {
                    if let Some(first) = head {
                        if nodes[first].is_type_of(LayoutComponentStyleBase::TYPE_KEY) {
                            insert_after(first, node, &mut prev, &mut next, &mut tail);
                        } else {
                            next[node] = Some(first);
                            prev[first] = Some(node);
                            head = Some(node);
                        }
                    } else {
                        head = Some(node);
                        tail = Some(node);
                    }
                }
            }
            index_of.insert((*element).clone(), node);
        }

        let mut new_children: Vec<CoreHandle> = Vec::with_capacity(total);
        let mut cursor = head;
        while let Some(idx) = cursor {
            new_children.push(nodes[idx].clone());
            cursor = next[idx];
        }

        // Rebuild `component_children` in one pass: each contiguous run of
        // placed children goes right after the preceding unplaced authored
        // child (or at the front when none precedes it).
        let mut old_in_cc: HashSet<CoreHandle> = HashSet::new();
        let mut placed_in_cc: HashSet<CoreHandle> = HashSet::new();
        for entry in &self.component_children {
            if let ComponentOccurrenceHandle::Authored(child) = entry {
                if placed_set.contains(child) {
                    placed_in_cc.insert(child.clone());
                } else {
                    old_in_cc.insert(child.clone());
                }
            }
        }
        let mut leading: Vec<ComponentOccurrenceHandle> = Vec::new();
        let mut after_old: HashMap<CoreHandle, Vec<ComponentOccurrenceHandle>> = HashMap::new();
        let mut anchor: Option<CoreHandle> = None;
        for child in &new_children {
            if placed_set.contains(child) {
                if placed_in_cc.contains(child) {
                    let entry = ComponentOccurrenceHandle::Authored(child.clone());
                    match &anchor {
                        Some(old_child) => {
                            after_old.entry(old_child.clone()).or_default().push(entry)
                        }
                        None => leading.push(entry),
                    }
                }
            } else {
                anchor = old_in_cc.contains(child).then(|| child.clone());
            }
        }
        let old_cc = std::mem::take(&mut self.component_children);
        let mut new_cc = Vec::with_capacity(old_cc.len());
        new_cc.extend(leading);
        for entry in old_cc {
            if let ComponentOccurrenceHandle::Authored(child) = &entry {
                if placed_set.contains(child) {
                    continue;
                }
                let key = child.clone();
                new_cc.push(entry);
                if let Some(run) = after_old.remove(&key) {
                    new_cc.extend(run);
                }
            } else {
                new_cc.push(entry);
            }
        }
        self.children = new_children;
        self.component_children = new_cc;
    }

    pub(crate) fn add_runtime_child(&mut self, component: ComponentOccurrenceHandle) {
        assert!(component.authored().is_none());
        self.component_children.push(component);
    }

    pub fn component_children(&self) -> &[ComponentOccurrenceHandle] {
        &self.component_children
    }

    pub fn collapse(&mut self, value: bool) -> bool {
        CoreCapabilities::component_collapse(self, value)
    }

    pub(crate) fn collapse_after_component(&mut self, value: bool) {
        for child in self.component_children.iter().cloned() {
            child.collapse(value);
        }
    }

    pub fn for_all(this: &CoreHandle, mut predicate: impl FnMut(CoreHandle) -> bool) -> bool {
        if !predicate(this.clone()) {
            return false;
        }
        Self::for_each_child(this, predicate);
        true
    }

    pub fn for_each_child(this: &CoreHandle, mut predicate: impl FnMut(CoreHandle) -> bool) {
        Self::for_each_child_with(this, &mut predicate);
    }

    fn for_each_child_with(this: &CoreHandle, predicate: &mut impl FnMut(CoreHandle) -> bool) {
        // C++ callbacks may mutate the visited object. Release its arena borrow
        // before invoking them, retaining only the ordered child identities.
        let children = this
            .with(|object| {
                object
                    .as_container_component()
                    .expect("ContainerComponent traversal owner")
                    .children
                    .clone()
            })
            .expect("live ContainerComponent traversal owner");
        for child in children {
            if !predicate(child.clone()) {
                continue;
            }
            if child.is_type_of(ContainerComponentBase::TYPE_KEY) {
                Self::for_each_child_with(&child, predicate);
            }
        }
    }

    pub fn hit_test_point(
        &self,
        position: &Vec2D,
        skip_on_unclipped: bool,
        is_primary_hit: bool,
    ) -> bool {
        self.base
            .base
            .hit_test_point(position, skip_on_unclipped, is_primary_hit)
    }
}

impl std::ops::Deref for ContainerComponent {
    type Target = ContainerComponentBase;

    fn deref(&self) -> &Self::Target {
        &self.base
    }
}

impl std::ops::DerefMut for ContainerComponent {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.base
    }
}
