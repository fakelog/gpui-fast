//! Owner lifetime and exact-open entry point; protocol traffic is tested separately.
use crate::{WaylandOutputOwner, WaylandOutputRevisionOwner};
use futures::FutureExt as _;
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    task::{Wake, Waker},
};

#[derive(Default)]
struct WakeFlag(AtomicBool);
impl Wake for WakeFlag {
    fn wake(self: Arc<Self>) {
        self.0.store(true, Ordering::SeqCst);
    }
}

#[test]
fn revisions_wake_waiters_and_stale_ids_cannot_become_live_again() {
    let out = WaylandOutputOwner::new();
    let target = out.token();
    let owner = WaylandOutputRevisionOwner::new();
    let revision = owner.revision();
    assert_eq!(target, out.token());
    assert_eq!(revision, owner.revision());
    assert!(revision.is_current());
    let flag = Arc::new(WakeFlag::default());
    let waker = Waker::from(flag.clone());
    let mut waiter = Box::pin(revision.invalidated());
    let mut context = std::task::Context::from_waker(&waker);
    assert!(waiter.as_mut().poll(&mut context).is_pending());
    drop(owner); // even an unrelated output change invalidates this snapshot
    assert!(!revision.is_current());
    assert!(
        flag.0.load(Ordering::SeqCst),
        "pending waiter must be scheduled"
    );
    assert!(waiter.as_mut().poll(&mut context).is_ready());
    assert!(revision.invalidated().now_or_never().is_some());
    assert!(target.is_live());
    drop(out);
    let replacement = WaylandOutputOwner::new();
    assert!(!target.is_live());
    assert_ne!(target, replacement.token());
    assert_ne!(target.id(), replacement.token().id());
    assert_ne!(revision.id(), 0);
}

#[cfg(all(any(target_os = "linux", target_os = "freebsd"), feature = "wayland"))]
mod layer {
    use super::{WaylandOutputOwner, WaylandOutputRevisionOwner};
    use crate::{
        AppContext as _, Context, DisplayId, Empty, IntoElement, Render, TestAppContext, Window,
        WindowOptions,
    };
    use std::{cell::Cell, rc::Rc};
    struct Probe;
    impl Render for Probe {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            Empty
        }
    }

    #[gpui::test]
    async fn platform_without_wayland_inventory_cannot_implicitly_open_a_layer(
        cx: &mut TestAppContext,
    ) {
        let (out, epoch) = (WaylandOutputOwner::new(), WaylandOutputRevisionOwner::new());
        assert!(cx.read(|cx| cx.wayland_output_revision()).is_none());
        assert!(cx.read(|cx| cx.wayland_output_barrier()).await.is_err());
        let built = Rc::new(Cell::new(false));
        let called = built.clone();
        let result = cx
            .update(|cx| {
                cx.open_layer_window_on_output(
                    WindowOptions {
                        kind: crate::WindowKind::LayerShell(Default::default()),
                        display_id: Some(DisplayId::new(1)),
                        ..Default::default()
                    },
                    out.token(),
                    epoch.revision(),
                    move |_, cx| {
                        called.set(true);
                        cx.new(|_| Probe)
                    },
                )
            })
            .await;
        assert!(result.is_err(), "numeric display alone is never a fallback");
        assert!(!built.get());
    }
}
