//! Read-only public labels from a global on this GPUI renderer, not a session/role grant.

mod state;
mod wire;

use crate::linux::{DisplayConnection, WaylandClientStatePtr};
use futures::channel::oneshot;
use gpui::{LawnDisplayInstanceObservation, WaylandLifetimeOwner};
use state::Bindings;
use std::{cell::RefCell, rc::Rc};
use wayland_client::{
    Connection, Dispatch, Proxy, QueueHandle, globals::GlobalList, protocol::wl_registry,
};
use wire::lawn_display_instance_v1::{Event, LawnDisplayInstanceV1};

// The connection wrapper and event dispatch share this state. Reading it does not
// borrow WaylandClientState: platform callbacks can run under an outer mutable borrow.
#[derive(Clone)]
pub(crate) struct Observer(Rc<RefCell<State>>);

struct State {
    bindings: Bindings<LawnDisplayInstanceV1>,
    revision: WaylandLifetimeOwner,
}

impl Observer {
    pub(crate) fn new(globals: &GlobalList, qh: &QueueHandle<WaylandClientStatePtr>) -> Self {
        let mut observer = State {
            bindings: Bindings::new(),
            revision: Default::default(),
        };
        globals.contents().with_list(|list| {
            for global in list {
                if global.interface == LawnDisplayInstanceV1::interface().name {
                    observer.add(globals.registry(), qh, global.name, global.version);
                }
            }
        });
        Self(Rc::new(RefCell::new(observer)))
    }

    fn snapshot(
        &self,
        host: &gpui::WaylandConnectionObservation,
    ) -> Option<LawnDisplayInstanceObservation> {
        host.is_current().then(|| {
            let state = self.0.borrow();
            state
                .revision
                .lawn_display_instance(host, state.bindings.labels())
        })
    }
}

impl State {
    fn add(
        &mut self,
        registry: &wl_registry::WlRegistry,
        qh: &QueueHandle<WaylandClientStatePtr>,
        name: u32,
        version: u32,
    ) {
        if let Some(old) = self.bindings.add(name, || {
            (version >= 1).then(|| registry.bind(name, 1, qh, name))
        }) {
            old.destroy();
        }
    }

    // Invalidate immediately; wake after releasing the client state borrow.
    fn advance(&mut self) -> Option<oneshot::Sender<()>> {
        std::mem::take(&mut self.revision).retire()
    }
}

pub(crate) fn registry_event(
    client: &WaylandClientStatePtr,
    registry: &wl_registry::WlRegistry,
    event: &wl_registry::Event,
    qh: &QueueHandle<WaylandClientStatePtr>,
) -> bool {
    let relevant_add = matches!(event, wl_registry::Event::Global { interface, .. }
        if interface == LawnDisplayInstanceV1::interface().name);
    if !relevant_add && !matches!(event, wl_registry::Event::GlobalRemove { .. }) {
        return false;
    }
    let Some(client) = client.try_get_client() else {
        return false;
    };
    let shared = client.borrow().fast_display_instance.clone();
    let mut observer = shared.0.borrow_mut();
    match event {
        wl_registry::Event::Global { name, version, .. } => {
            observer.add(registry, qh, *name, *version)
        }
        wl_registry::Event::GlobalRemove { name } => match observer.bindings.remove(*name) {
            Some(Some(p)) => p.destroy(),
            Some(None) => (),
            None => return false,
        },
        _ => return false,
    }
    let notify = observer.advance();
    drop(observer);
    drop(notify);
    true
}

impl Dispatch<LawnDisplayInstanceV1, u32> for WaylandClientStatePtr {
    fn event(
        this: &mut Self,
        proxy: &LawnDisplayInstanceV1,
        event: Event,
        name: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some(client) = this.try_get_client() else {
            return;
        };
        let Event::Identity {
            instance_id,
            seat_id,
        } = event;
        let shared = client.borrow().fast_display_instance.clone();
        let mut observer = shared.0.borrow_mut();
        if observer
            .bindings
            .identity(*name, proxy, instance_id, seat_id)
        {
            let notify = observer.advance();
            drop(observer);
            drop(notify);
        }
    }
}

pub(crate) fn snapshot(connection: &DisplayConnection) -> Option<LawnDisplayInstanceObservation> {
    let DisplayConnection::Wayland(connection) = connection else {
        return None;
    };
    connection.2.snapshot(&connection.1)
}
