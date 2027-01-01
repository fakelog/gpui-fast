//! An entry is allocated when its registry global appears, not when enough
//! wl_output events have arrived to make an ordinary GPUI display.

use gpui::{
    DisplayId, WaylandOutput, WaylandOutputOwner, WaylandOutputRevision,
    WaylandOutputRevisionOwner, WaylandOutputSnapshot, WaylandOutputToken,
};
use std::collections::{BTreeMap, HashSet};

pub(super) enum Change<'a> {
    Name(&'a str),
    Property,
    Done,
}

struct Binding<K> {
    object: Option<K>,
    version: u32,
    owner: WaylandOutputOwner,
    name: Option<String>,
    settled: bool,
    conflicting_names: bool,
}

pub(super) struct Inventory<K> {
    // Registry order is only for reproducible diagnostics, never to pick an output.
    bindings: BTreeMap<u32, Binding<K>>,
    revision: WaylandOutputRevisionOwner,
}

impl<K: PartialEq> Inventory<K> {
    pub(super) fn new() -> Self {
        Self {
            bindings: BTreeMap::new(),
            revision: WaylandOutputRevisionOwner::new(),
        }
    }

    pub(super) fn revision(&self) -> WaylandOutputRevision {
        self.revision.revision()
    }

    pub(super) fn bind(
        &mut self,
        global: u32,
        version: u32,
        object: Option<K>,
    ) -> WaylandOutputRevisionOwner {
        self.bindings.insert(
            global,
            Binding {
                object,
                version,
                owner: WaylandOutputOwner::new(),
                name: None,
                settled: false,
                conflicting_names: false,
            },
        );
        std::mem::take(&mut self.revision)
    }

    pub(super) fn remove(&mut self, global: u32) -> Option<WaylandOutputRevisionOwner> {
        self.bindings
            .remove(&global)
            .map(|_| std::mem::take(&mut self.revision))
    }

    pub(super) fn change(
        &mut self,
        object: &K,
        change: Change<'_>,
    ) -> Option<WaylandOutputRevisionOwner> {
        let binding = self
            .bindings
            .values_mut()
            .find(|b| b.object.as_ref() == Some(object))?;
        let was_settled = binding.settled;
        match change {
            Change::Name(name) => {
                // Since v4 the name is unique and immutable over the global's lifetime.
                if binding
                    .name
                    .as_deref()
                    .is_some_and(|previous| previous != name)
                {
                    binding.conflicting_names = true;
                } else if binding.name.is_none() {
                    binding.name = Some(name.to_owned());
                }
                binding.settled = false;
            }
            Change::Property => binding.settled = false,
            Change::Done => binding.settled = true,
        }
        (was_settled != binding.settled).then(|| std::mem::take(&mut self.revision))
    }

    pub(super) fn settling(&self) -> bool {
        self.bindings.values().any(|b| b.version >= 4 && !b.settled)
    }

    pub(super) fn snapshot(
        &self,
        display: impl Fn(&K) -> Option<DisplayId>,
    ) -> anyhow::Result<WaylandOutputSnapshot> {
        let mut names = HashSet::new();
        let mut outputs = Vec::with_capacity(self.bindings.len());
        for binding in self.bindings.values() {
            anyhow::ensure!(
                binding.version >= 4,
                "exact Wayland inventory requires wl_output v4"
            );
            anyhow::ensure!(binding.settled, "Wayland output event batch is incomplete");
            anyhow::ensure!(
                !binding.conflicting_names,
                "conflicting names on one wl_output"
            );
            let name = binding
                .name
                .as_deref()
                .filter(|n| !n.is_empty())
                .ok_or_else(|| anyhow::anyhow!("wl_output did not provide a literal name"))?;
            anyhow::ensure!(names.insert(name), "ambiguous wl_output name");
            let display_id =
                binding.object.as_ref().and_then(&display).ok_or_else(|| {
                    anyhow::anyhow!("Wayland output not ready for native placement")
                })?;
            outputs.push(WaylandOutput {
                name: name.to_owned(),
                target: binding.owner.token(),
                display_id,
            });
        }
        Ok(WaylandOutputSnapshot {
            revision: self.revision(),
            outputs,
        })
    }

    pub(super) fn resolve(
        &self,
        target: &WaylandOutputToken,
        display: impl Fn(&K) -> Option<DisplayId>,
    ) -> Option<DisplayId> {
        self.snapshot(display)
            .ok()?
            .outputs
            .into_iter()
            .find(|row| &row.target == target)
            .map(|row| row.display_id)
    }
}
