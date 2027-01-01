//! Read-only incarnations, not role grants, compositor session epochs, or presentation receipts.

use crate::{App, Window};
use futures::{
    FutureExt as _,
    channel::oneshot,
    future::{self, Shared},
};
use std::{
    fmt,
    future::Future,
    sync::{Arc, Weak},
};

#[derive(Clone)]
pub(super) struct Lifetime {
    identity: Weak<()>,
    ended: Shared<oneshot::Receiver<()>>,
}

impl Lifetime {
    pub(super) fn is_current(&self) -> bool {
        self.identity.strong_count() != 0
    }

    pub(super) fn invalidated(&self) -> impl Future<Output = ()> + use<> {
        self.ended.clone().map(|_| ())
    }
}

impl PartialEq for Lifetime {
    fn eq(&self, other: &Self) -> bool {
        self.identity.ptr_eq(&other.identity)
    }
}
impl Eq for Lifetime {}

/// Private platform seam. Only the native owner holds the strong identity and sender.
#[doc(hidden)]
pub struct WaylandLifetimeOwner {
    identity: Option<Arc<()>>,
    lifetime: Lifetime,
    notify: Option<oneshot::Sender<()>>,
}

impl Default for WaylandLifetimeOwner {
    fn default() -> Self {
        let identity = Arc::new(());
        let (tx, rx) = oneshot::channel();
        Self {
            lifetime: Lifetime {
                identity: Arc::downgrade(&identity),
                ended: rx.shared(),
            },
            identity: Some(identity),
            notify: Some(tx),
        }
    }
}

impl WaylandLifetimeOwner {
    pub(super) fn lifetime(&self) -> Lifetime {
        self.lifetime.clone()
    }

    /// Mark stale synchronously. Drop the sender **after** releasing native-state borrows.
    #[must_use]
    pub fn retire(&mut self) -> Option<oneshot::Sender<()>> {
        self.identity.take();
        self.notify.take()
    }

    /// The predicate must inspect the original backend without keeping it alive or doing I/O.
    pub fn connection(
        &self,
        healthy: impl Fn() -> bool + Send + Sync + 'static,
    ) -> WaylandConnectionObservation {
        WaylandConnectionObservation {
            lifetime: self.lifetime(),
            healthy: Arc::new(healthy),
        }
    }

    /// Observes this root for the lifetime of its original connection, never its replacement.
    pub fn surface(&self, connection: &WaylandConnectionObservation) -> WaylandSurfaceObservation {
        WaylandSurfaceObservation {
            lifetime: self.lifetime(),
            connection: connection.clone(),
        }
    }
}

/// One incarnation of the Wayland connection used by the running GPUI app.
/// Equality is process-local; holding a clone neither owns the connection nor grants access to it.
#[derive(Clone)]
pub struct WaylandConnectionObservation {
    lifetime: Lifetime,
    healthy: Arc<dyn Fn() -> bool + Send + Sync>,
}

impl WaylandConnectionObservation {
    /// False once GPUI observes disconnect or retires this connection. Not a liveness probe.
    pub fn is_current(&self) -> bool {
        self.lifetime.is_current() && (self.healthy)()
    }

    /// Resolves on retirement, including if retirement preceded registration. Shutdown code
    /// must also check `is_current`: a stopped foreground executor may no longer poll tasks.
    pub fn retired(&self) -> impl Future<Output = ()> + use<> {
        let this = self.clone();
        async move {
            if this.is_current() {
                this.lifetime.invalidated().await;
            }
        }
    }
}

impl PartialEq for WaylandConnectionObservation {
    fn eq(&self, other: &Self) -> bool {
        self.lifetime == other.lifetime
    }
}
impl Eq for WaylandConnectionObservation {}
impl fmt::Debug for WaylandConnectionObservation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WaylandConnectionObservation")
            .field("current", &self.is_current())
            .finish_non_exhaustive()
    }
}

/// One native root surface and its owning rendering connection. Independent of configure,
/// output inventory, frame presentation support, and the surface's assigned role.
#[derive(Clone, PartialEq, Eq)]
pub struct WaylandSurfaceObservation {
    lifetime: Lifetime,
    connection: WaylandConnectionObservation,
}

impl WaylandSurfaceObservation {
    /// The original connection, even after it has been retired.
    pub fn connection(&self) -> &WaylandConnectionObservation {
        &self.connection
    }

    /// False permanently on root retirement or loss of its owning connection.
    pub fn is_current(&self) -> bool {
        self.lifetime.is_current() && self.connection.is_current()
    }

    /// Resolves on the first of root retirement and connection retirement.
    pub fn retired(&self) -> impl Future<Output = ()> + use<> {
        let this = self.clone();
        async move {
            if this.is_current() {
                let connection = this.connection.retired();
                futures::pin_mut!(connection);
                let _ = future::select(this.lifetime.invalidated(), connection).await;
            }
        }
    }
}

impl fmt::Debug for WaylandSurfaceObservation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WaylandSurfaceObservation")
            .field("current", &self.is_current())
            .finish_non_exhaustive()
    }
}

impl App {
    /// Observes the existing rendering connection. `None` on other backends or after teardown.
    pub fn wayland_connection_observation(&self) -> Option<WaylandConnectionObservation> {
        self.platform.wayland_connection_observation()
    }
}

impl Window {
    /// Observes this window's current native Wayland root, not a numeric protocol object ID.
    /// Consumers combining output/configure/frame evidence must check this observation is
    /// still current, even if an older receipt or a configure snapshot is retained.
    pub fn wayland_surface_observation(&self) -> Option<WaylandSurfaceObservation> {
        self.platform_window.wayland_surface_observation()
    }
}

#[cfg(test)]
mod tests {
    use super::WaylandLifetimeOwner;
    use futures::FutureExt as _;
    use std::{
        pin::pin,
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        },
        task::{Context, Wake, Waker},
    };

    #[derive(Default)]
    struct Woken(AtomicBool);
    impl Wake for Woken {
        fn wake(self: Arc<Self>) {
            self.0.store(true, Ordering::Relaxed);
        }
    }

    #[test]
    fn closing_one_root_retires_exactly_that_incarnation() {
        let host = WaylandLifetimeOwner::default();
        let conn = host.connection(|| true);
        let mut old = WaylandLifetimeOwner::default();
        let replacement = WaylandLifetimeOwner::default();
        let a = old.surface(&conn);
        let b = replacement.surface(&conn);
        assert_eq!(a.connection(), &conn);
        assert_eq!(a, old.surface(&conn));
        assert_ne!(a, b);
        let mut pending = pin!(a.retired());
        let flag = Arc::new(Woken::default());
        let waker = Waker::from(flag.clone());
        let mut cx = Context::from_waker(&waker);
        assert!(pending.as_mut().poll_unpin(&mut cx).is_pending());

        let notify = old.retire();
        assert!(!a.is_current()); // Already stale while native teardown still holds its borrow.
        assert!(b.is_current() && conn.is_current());
        assert!(!flag.0.load(Ordering::Relaxed));
        drop(notify);
        assert!(flag.0.load(Ordering::Relaxed));
        assert!(pending.as_mut().poll_unpin(&mut cx).is_ready());
        assert!(a.retired().now_or_never().is_some()); // Late subscriber.
        assert!(b.retired().now_or_never().is_none());
    }

    #[test]
    fn connection_loss_retires_every_old_root_but_not_reconnected_host() {
        let old = WaylandLifetimeOwner::default();
        let conn = old.connection(|| true);
        let root = WaylandLifetimeOwner::default();
        let retained = root.surface(&conn);
        let mut waiting = pin!(retained.retired());
        let flag = Arc::new(Woken::default());
        let waker = Waker::from(flag.clone());
        let mut cx = Context::from_waker(&waker);
        assert!(waiting.as_mut().poll_unpin(&mut cx).is_pending());
        drop(old);
        assert!(flag.0.load(Ordering::Relaxed));
        let fresh = WaylandLifetimeOwner::default();
        let reconnected = fresh.connection(|| true);
        assert_ne!(conn, reconnected);
        assert!(!conn.is_current() && !retained.is_current());
        assert!(conn.retired().now_or_never().is_some());
        assert!(waiting.as_mut().poll_unpin(&mut cx).is_ready());
        assert!(reconnected.is_current());
    }

    #[test]
    fn retained_observation_rejects_known_backend_error_before_loop_exits() {
        let healthy = Arc::new(AtomicBool::new(true));
        let host = WaylandLifetimeOwner::default();
        let conn = host.connection({
            let healthy = healthy.clone();
            move || healthy.load(Ordering::Relaxed)
        });
        let root = WaylandLifetimeOwner::default();
        let surface = root.surface(&conn);
        healthy.store(false, Ordering::Relaxed);
        assert!(!conn.is_current() && !surface.is_current());
        assert!(surface.retired().now_or_never().is_some());
    }
}
