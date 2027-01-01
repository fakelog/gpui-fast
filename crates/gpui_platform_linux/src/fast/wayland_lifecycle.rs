use crate::linux::{
    DisplayConnection,
    wayland::window::{WaylandWindow, WaylandWindowState, WaylandWindowStatePtr},
};
use gpui::WaylandLifetimeOwner;
pub(crate) use gpui::{
    WaylandConnectionObservation as ConnectionObservation,
    WaylandSurfaceObservation as SurfaceObservation,
};
use wayland_client::Connection;

pub(crate) fn host(conn: &Connection) -> (WaylandLifetimeOwner, ConnectionObservation) {
    let owner = WaylandLifetimeOwner::default();
    let backend = conn.backend().downgrade();
    let observed =
        owner.connection(move || backend.upgrade().is_some_and(|b| b.last_error().is_none()));
    (owner, observed)
}

pub(crate) fn current(connection: &DisplayConnection) -> Option<ConnectionObservation> {
    let DisplayConnection::Wayland(connection) = connection else {
        return None;
    };
    let observed = &connection.1;
    observed.is_current().then(|| observed.clone())
}

pub(crate) fn window(ptr: WaylandWindowStatePtr) -> WaylandWindow {
    let observed = {
        let state = ptr.state.borrow();
        state.fast_root_lifetime.surface(&state.globals.fast_host)
    };
    WaylandWindow(ptr, observed)
}

pub(crate) fn surface(window: &WaylandWindow) -> Option<SurfaceObservation> {
    window.1.is_current().then(|| window.1.clone())
}

// Mark all evidence stale under one borrow, then deliver cancellation outside it.
pub(crate) fn take_root(
    state: &mut WaylandWindowState,
) -> (
    Option<crate::fast::wayland_presentation::SurfaceFeedback>,
    Option<futures::channel::oneshot::Sender<()>>,
) {
    if let Some(owner) = &mut state.layer_configure {
        owner.retire();
    }
    (
        state.fast_feedback.take(),
        state.fast_root_lifetime.retire(),
    )
}

pub(crate) fn retire_root(window: &WaylandWindowStatePtr) {
    let retired = take_root(&mut window.state.borrow_mut());
    drop(retired);
}
