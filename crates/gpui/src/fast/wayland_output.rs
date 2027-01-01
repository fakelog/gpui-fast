//! Evidence from the rendering connection, not output identity across processes or sessions.

use crate::{App, AsyncApp, DisplayId, Entity, Render, Task, Window, WindowHandle, WindowOptions};
use anyhow::{Result, anyhow, ensure};
use futures::{
    FutureExt as _,
    channel::oneshot,
    future::{LocalBoxFuture, Shared},
};
use std::{
    fmt,
    future::Future,
    sync::{
        Arc, Weak,
        atomic::{AtomicU64, Ordering},
    },
};

/// An opaque incarnation of one bound Wayland output. A name, display id or native object
/// number cannot recreate this token. Keeping it does not keep the binding alive.
#[derive(Clone)]
pub struct WaylandOutputToken {
    id: u64,
    owner: Weak<()>,
}

impl WaylandOutputToken {
    /// Nonzero, process-local correlation key. Never compare across process restarts.
    pub fn id(&self) -> u64 {
        self.id
    }

    /// False permanently once this binding has been retired locally.
    pub fn is_live(&self) -> bool {
        self.owner.strong_count() != 0
    }
}

impl PartialEq for WaylandOutputToken {
    fn eq(&self, other: &Self) -> bool {
        Weak::ptr_eq(&self.owner, &other.owner)
    }
}
impl Eq for WaylandOutputToken {}

impl fmt::Debug for WaylandOutputToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("WaylandOutputToken").field(&self.id).finish()
    }
}

/// Platform-side owner. Mint on bind and drop on removal or connection retirement.
#[doc(hidden)]
pub struct WaylandOutputOwner {
    id: u64,
    owner: Arc<()>,
}

impl WaylandOutputOwner {
    /// Starts a distinct incarnation. Never wrap into a previously published key.
    pub fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let id = NEXT
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
            .expect("Wayland output identity space exhausted");
        Self {
            id,
            owner: Arc::new(()),
        }
    }

    /// The identity observed by clients of the owning backend.
    pub fn token(&self) -> WaylandOutputToken {
        WaylandOutputToken {
            id: self.id,
            owner: Arc::downgrade(&self.owner),
        }
    }
}

impl Default for WaylandOutputOwner {
    fn default() -> Self {
        Self::new()
    }
}

/// Version of the whole output inventory on one connection, not the geometry epoch of
/// the compositor. Even an unrelated bind or the first event of a new batch invalidates it.
#[derive(Clone)]
pub struct WaylandOutputRevision {
    stamp: WaylandOutputToken,
    invalidated: Shared<oneshot::Receiver<()>>,
}

impl WaylandOutputRevision {
    /// Nonzero, process-local revision key for consumers storing a snapshot.
    pub fn id(&self) -> u64 {
        self.stamp.id()
    }

    /// Whether this inventory is still current on its original connection.
    /// Compare with the app's current revision as well if it may have changed connections.
    pub fn is_current(&self) -> bool {
        self.stamp.is_live()
    }

    /// Wakes even if invalidation happened before the caller started waiting.
    pub fn invalidated(&self) -> impl Future<Output = ()> + use<> {
        self.invalidated.clone().map(|_| ())
    }
}

impl PartialEq for WaylandOutputRevision {
    fn eq(&self, other: &Self) -> bool {
        self.stamp == other.stamp
    }
}
impl Eq for WaylandOutputRevision {}

impl fmt::Debug for WaylandOutputRevision {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("WaylandOutputRevision")
            .field(&self.id())
            .finish()
    }
}

/// Platform-side revision lifetime. Replace on relevant wire changes and drop on disconnect.
#[doc(hidden)]
pub struct WaylandOutputRevisionOwner {
    stamp: WaylandOutputOwner,
    invalidated: Shared<oneshot::Receiver<()>>,
    // Fields are dropped in order: publish staleness before waking subscribers.
    _notify: oneshot::Sender<()>,
}

impl WaylandOutputRevisionOwner {
    /// Starts a fresh revision of the inventory.
    pub fn new() -> Self {
        let (tx, rx) = oneshot::channel();
        Self {
            stamp: WaylandOutputOwner::new(),
            invalidated: rx.shared(),
            _notify: tx,
        }
    }

    /// A revision handle that can never hide a later invalidation.
    pub fn revision(&self) -> WaylandOutputRevision {
        WaylandOutputRevision {
            stamp: self.stamp.token(),
            invalidated: self.invalidated.clone(),
        }
    }
}

impl Default for WaylandOutputRevisionOwner {
    fn default() -> Self {
        Self::new()
    }
}

/// An output whose literal `wl_output.name` was received and whose current batch completed.
#[derive(Clone, Debug)]
pub struct WaylandOutput {
    /// Verbatim protocol v4 name, not a guess from model, UUID or geometry.
    pub name: String,
    /// Exact binding; use this, rather than the display ID, to select the output.
    pub target: WaylandOutputToken,
    /// GPUI's display ID for this incarnation only. It can be recycled.
    pub display_id: DisplayId,
}

/// A complete inventory as of a `wl_display.sync` on the actual rendering connection.
/// An empty successful snapshot differs from an unavailable or incomplete inventory (error).
#[derive(Clone, Debug)]
pub struct WaylandOutputSnapshot {
    /// Invalidate the entire result, including the empty case, when this revision changes.
    pub revision: WaylandOutputRevision,
    /// All live bindings; no incomplete records or guessed names.
    pub outputs: Vec<WaylandOutput>,
}

/// Asynchronous, owner-thread result; never spins or dispatches a nested Wayland event loop.
pub type WaylandOutputBarrier = LocalBoxFuture<'static, Result<WaylandOutputSnapshot>>;

pub(crate) fn unsupported() -> WaylandOutputBarrier {
    Box::pin(async { Err(anyhow!("Wayland output inventory unavailable")) })
}

impl App {
    /// Starts a fresh barrier on the rendering connection. Call after receiving the first
    /// geometry snapshot; awaiting a pre-existing request is not post-read evidence.
    pub fn wayland_output_barrier(&self) -> WaylandOutputBarrier {
        self.platform.wayland_output_barrier()
    }

    /// Reads the current local stamp without an extra protocol roundtrip. This alone does
    /// not certify a complete inventory; obtain one with [Self::wayland_output_barrier].
    pub fn wayland_output_revision(&self) -> Option<WaylandOutputRevision> {
        self.platform.wayland_output_revision()
    }

    /// Requests a LayerShell role on the exact, locally live output. Pass the token and
    /// revision from the barrier used for mapping. A revision read alone does not prove
    /// that a barrier or the consumer's geometry checks ran.
    ///
    /// The revision and binding are checked in the native role request's event-loop turn.
    /// No missing or stale target falls back to automatic placement. Success is not a
    /// server acknowledgment, presentation, or permission to accept input.
    pub fn open_layer_window_on_output<V: 'static + Render>(
        &mut self,
        mut options: WindowOptions,
        target: WaylandOutputToken,
        revision: WaylandOutputRevision,
        build_root_view: impl FnOnce(&mut Window, &mut App) -> Entity<V> + 'static,
    ) -> Task<Result<WindowHandle<V>>> {
        schedule_open(
            self,
            move |cx| {
                #[cfg(all(any(target_os = "linux", target_os = "freebsd"), feature = "wayland"))]
                let is_layer = matches!(&options.kind, crate::WindowKind::LayerShell(_));
                #[cfg(not(all(
                    any(target_os = "linux", target_os = "freebsd"),
                    feature = "wayland"
                )))]
                let is_layer = false;
                ensure!(
                    is_layer,
                    "exact Wayland output requires a LayerShell window"
                );
                ensure!(
                    revision.is_current()
                        && cx.wayland_output_revision().as_ref() == Some(&revision),
                    "Wayland output inventory changed"
                );
                ensure!(target.is_live(), "Wayland output has been removed");
                let id = cx
                    .platform
                    .resolve_wayland_output(&target)
                    .ok_or_else(|| anyhow!("Wayland output is not ready on this connection"))?;
                ensure!(
                    options.display_id.is_none_or(|requested| requested == id),
                    "conflicting explicit Wayland output"
                );
                options.display_id = Some(id);
                Ok(options)
            },
            build_root_view,
        )
    }
}

// Both entry points preserve open_window's quit/cancel behavior. Nothing calls out to user
// code or yields between resolving the native target and constructing the platform window.
pub(crate) fn schedule_open<V: 'static + Render>(
    cx: &mut App,
    prepare: impl FnOnce(&App) -> Result<WindowOptions> + 'static,
    build: impl FnOnce(&mut Window, &mut App) -> Entity<V> + 'static,
) -> Task<Result<WindowHandle<V>>> {
    if cx.quitting {
        return Task::ready(Err(anyhow!("app is quitting")));
    }
    cx.spawn(async move |cx: &mut AsyncApp| {
        cx.update(|cx| {
            ensure!(!cx.quitting, "app is quitting");
            let options = prepare(cx)?;
            cx.open_window_sync(options, build)
        })
    })
}
