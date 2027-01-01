//! A barrier on the rendering connection, not proof of a compositor session,
//! presentation, or the requesting client's permission to show UI.

mod inventory;
#[cfg(test)]
mod tests;

use crate::linux::{
    DisplayConnection, WaylandClientState, WaylandClientStatePtr, WaylandConnection,
};
use futures::{
    channel::oneshot,
    future::{self, Either},
};
use gpui::{
    BackgroundExecutor, DisplayId, WaylandOutputBarrier, WaylandOutputRevision,
    WaylandOutputRevisionOwner, WaylandOutputSnapshot, WaylandOutputToken,
};
use gpui_util::collections::FxHashMap;
use inventory::{Change, Inventory};
use std::{
    cell::RefCell,
    time::{Duration, Instant},
};
use wayland_backend::client::ObjectId;
use wayland_client::{
    Connection, Dispatch, Proxy, QueueHandle,
    protocol::{wl_callback, wl_output},
};

const TIMEOUT: Duration = Duration::from_secs(2);
type Reply = anyhow::Result<WaylandOutputSnapshot>;

pub(crate) struct Outputs {
    inventory: Inventory<ObjectId>,
    slot: Slot,
    conn: Connection,
    closed: bool,
}

#[derive(Clone, Copy)]
struct Sync {
    follow_up: bool,
}

#[derive(Default)]
struct Slot(Option<(oneshot::Sender<Reply>, Instant)>);

enum Completion {
    Ignore,
    Retry,
    Reply(oneshot::Sender<Reply>, bool),
}

impl Slot {
    fn begin(&mut self, now: Instant) -> Option<oneshot::Receiver<Reply>> {
        if self.0.is_some() {
            return None;
        }
        let (send, receive) = oneshot::channel();
        self.0 = Some((send, now + TIMEOUT));
        Some(receive)
    }

    fn done(&mut self, now: Instant, settling: bool, sync: Sync) -> Completion {
        let Some((send, deadline)) = self.0.take() else {
            return Completion::Ignore;
        };
        if send.is_canceled() {
            return Completion::Ignore;
        }
        let expired = now >= deadline;
        if settling && !sync.follow_up && !expired {
            self.0 = Some((send, deadline));
            Completion::Retry
        } else {
            Completion::Reply(send, expired)
        }
    }
}

impl Outputs {
    pub(crate) fn new(
        conn: &Connection,
        globals: &FxHashMap<u32, ObjectId>,
        outputs: &FxHashMap<ObjectId, wl_output::WlOutput>,
    ) -> Self {
        let mut inventory = Inventory::new();
        for (global, id) in globals {
            if let Some(output) = outputs.get(id) {
                inventory.bind(*global, output.version(), Some(id.clone()));
            } else {
                inventory.bind(*global, 0, None);
            }
        }
        Self {
            inventory,
            slot: Slot::default(),
            conn: conn.clone(),
            closed: false,
        }
    }

    fn available(&self) -> bool {
        !self.closed && self.conn.backend().last_error().is_none()
    }

    fn barrier(
        &mut self,
        qh: &QueueHandle<WaylandClientStatePtr>,
        executor: BackgroundExecutor,
    ) -> WaylandOutputBarrier {
        if !self.available() {
            return Box::pin(future::ready(Err(anyhow::anyhow!(
                "Wayland connection unavailable"
            ))));
        }
        // Busy persists even after caller cancellation/timeout until the outstanding
        // wire callback retires (or the connection is dropped). Never attach a new
        // caller to a sync that may have preceded that caller's G1.
        let Some(receive) = self.slot.begin(Instant::now()) else {
            return Box::pin(future::ready(Err(anyhow::anyhow!(
                "Wayland output barrier busy"
            ))));
        };
        // The normal calloop source flushes this request, including under socket backpressure.
        self.conn.display().sync(qh, Sync { follow_up: false });
        let timer = executor.timer(TIMEOUT);
        Box::pin(async move {
            match future::select(receive, Box::pin(timer)).await {
                Either::Left((result, _)) => {
                    result.map_err(|_| anyhow::anyhow!("Wayland output connection closed"))?
                }
                Either::Right(_) => Err(anyhow::anyhow!("Wayland output barrier timed out")),
            }
        })
    }
}

// Return the retired revision to the caller. Drop after releasing the RefMut
// (and before GPUI callbacks): invalidation may synchronously wake a custom Waker.
pub(crate) fn unsupported(
    state: &mut WaylandClientState,
    global: u32,
    version: u32,
) -> Option<WaylandOutputRevisionOwner> {
    Some(state.fast_outputs.inventory.bind(global, version, None))
}

pub(crate) fn bound(
    state: &mut WaylandClientState,
    global: u32,
    output: &wl_output::WlOutput,
) -> Option<WaylandOutputRevisionOwner> {
    Some(
        state
            .fast_outputs
            .inventory
            .bind(global, output.version(), Some(output.id())),
    )
}

pub(crate) fn removed(
    state: &mut WaylandClientState,
    global: u32,
) -> Option<WaylandOutputRevisionOwner> {
    state.fast_outputs.inventory.remove(global)
}

pub(crate) fn event(
    state: &mut WaylandClientState,
    output: &wl_output::WlOutput,
    event: &wl_output::Event,
) -> Option<WaylandOutputRevisionOwner> {
    let change = match event {
        wl_output::Event::Name { name } => Change::Name(name),
        wl_output::Event::Done => Change::Done,
        _ => Change::Property,
    };
    state.fast_outputs.inventory.change(&output.id(), change)
}

type RetiredConnection = (Inventory<ObjectId>, Slot, Option<oneshot::Sender<()>>);

fn take_retired(connection: &WaylandConnection) -> Option<RetiredConnection> {
    // A native observer may still hold an upgraded Rc. Stop serving new
    // requests and revoke the prior revision and pending callback explicitly.
    let mut state = connection.0.borrow_mut();
    if std::mem::replace(&mut state.fast_outputs.closed, true) {
        return None;
    }
    let notify = state.fast_host_lifetime.retire();
    Some((
        std::mem::replace(&mut state.fast_outputs.inventory, Inventory::new()),
        std::mem::take(&mut state.fast_outputs.slot),
        notify,
    ))
}

pub(crate) fn retire(connection: &WaylandConnection) {
    drop(take_retired(connection));
}

pub(crate) fn loop_ended(current: &RefCell<DisplayConnection>) {
    // WaylandSource can fail during read/flush without calling Dispatch.
    // Do not leave an old receipt "current" in a shutdown/quit callback.
    let retired = match &*current.borrow() {
        DisplayConnection::Wayland(connection) => take_retired(connection),
        _ => None,
    };
    drop(retired);
}

impl Dispatch<wl_callback::WlCallback, Sync> for WaylandClientStatePtr {
    fn event(
        this: &mut Self,
        _: &wl_callback::WlCallback,
        _: wl_callback::Event,
        sync: &Sync,
        connection: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        let Some(client) = this.try_get_client() else {
            return;
        };
        let mut state = client.borrow_mut();
        let settling = state.fast_outputs.inventory.settling();
        let (send, expired) = match state
            .fast_outputs
            .slot
            .done(Instant::now(), settling, *sync)
        {
            Completion::Ignore => return,
            Completion::Retry => {
                connection.display().sync(qh, Sync { follow_up: true });
                return;
            }
            Completion::Reply(send, expired) => (send, expired),
        };
        let result = if expired || connection.backend().last_error().is_some() {
            Err(anyhow::anyhow!(
                "Wayland output barrier expired or disconnected"
            ))
        } else {
            state
                .fast_outputs
                .inventory
                .snapshot(|id| native_display(&state, id))
        };
        drop(state);
        let _ = send.send(result);
    }
}

fn native_display(state: &WaylandClientState, id: &ObjectId) -> Option<DisplayId> {
    (state.wl_outputs.get(id)?.is_alive() && state.outputs.contains_key(id))
        .then(|| DisplayId::new(u64::from(id.protocol_id())))
}

pub(crate) fn barrier(connection: &DisplayConnection) -> WaylandOutputBarrier {
    let DisplayConnection::Wayland(connection) = connection else {
        return Box::pin(future::ready(Err(anyhow::anyhow!(
            "no rendering Wayland connection"
        ))));
    };
    let mut state = connection.0.borrow_mut();
    let qh = state.globals.qh.clone();
    let executor = state.globals.executor.background_executor();
    state.fast_outputs.barrier(&qh, executor)
}

pub(crate) fn revision(connection: &DisplayConnection) -> Option<WaylandOutputRevision> {
    let DisplayConnection::Wayland(connection) = connection else {
        return None;
    };
    let state = connection.0.borrow();
    state
        .fast_outputs
        .available()
        .then(|| state.fast_outputs.inventory.revision())
}

pub(crate) fn resolve(
    connection: &DisplayConnection,
    target: &WaylandOutputToken,
) -> Option<DisplayId> {
    let DisplayConnection::Wayland(connection) = connection else {
        return None;
    };
    let state = connection.0.borrow();
    if !state.fast_outputs.available() {
        return None;
    }
    state
        .fast_outputs
        .inventory
        .resolve(target, |id| native_display(&state, id))
}
