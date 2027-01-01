//! Sample the compositor's preferred GPU on the connection that will render,
//! including when its inherited socket does not match `WAYLAND_DISPLAY`.

use crate::linux::WaylandClientStatePtr;
use anyhow::Context as _;
use std::sync::Mutex;
use wayland_client::{
    Connection, Dispatch, Proxy, QueueHandle, delegate_noop, globals::GlobalList,
};
use wayland_protocols::wp::linux_dmabuf::zv1::client::{
    zwp_linux_dmabuf_feedback_v1::{Event, ZwpLinuxDmabufFeedbackV1},
    zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1,
};

/// A startup-only feedback object, including when a later attach step fails.
pub(crate) struct Probe(ZwpLinuxDmabufFeedbackV1);

impl Drop for Probe {
    fn drop(&mut self) {
        self.0.destroy();
    }
}

#[derive(Default)]
struct Device {
    pending: Option<u64>,
    complete: Option<u64>,
}

impl Device {
    fn observe(&mut self, event: Event) {
        match event {
            Event::MainDevice { device } => {
                self.pending = device.as_slice().try_into().ok().map(u64::from_ne_bytes);
            }
            Event::Done => self.complete = self.pending.take(),
            _ => {}
        }
    }
}

pub(crate) fn request(
    globals: &GlobalList,
    qh: &QueueHandle<WaylandClientStatePtr>,
) -> Option<Probe> {
    let factory: ZwpLinuxDmabufV1 = globals.bind(qh, 4..=4, ()).ok()?;
    let feedback = factory.get_default_feedback(qh, Mutex::new(Device::default()));
    // The protocol keeps the factory's children valid after its destruction.
    factory.destroy();
    Some(Probe(feedback))
}

pub(crate) fn finish(probe: Option<Probe>, conn: &Connection) -> anyhow::Result<Option<u64>> {
    if let Some(error) = conn.backend().last_error() {
        return Err(error).context("initial Wayland connection failed");
    }
    Ok(probe.and_then(|probe| probe.0.data::<Mutex<Device>>()?.lock().ok()?.complete))
}

delegate_noop!(WaylandClientStatePtr: ignore ZwpLinuxDmabufV1);

impl Dispatch<ZwpLinuxDmabufFeedbackV1, Mutex<Device>> for WaylandClientStatePtr {
    fn event(
        _: &mut Self,
        _: &ZwpLinuxDmabufFeedbackV1,
        event: Event,
        data: &Mutex<Device>,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        data.lock().unwrap().observe(event);
    }
}

#[cfg(test)]
mod tests {
    use super::{Device, Event};

    #[test]
    fn only_complete_feedback_with_a_native_device_updates_the_hint() {
        let mut state = Device::default();
        state.observe(Event::MainDevice {
            device: 42u64.to_ne_bytes().to_vec(),
        });
        assert_eq!(state.complete, None);
        state.observe(Event::Done);
        assert_eq!(state.complete, Some(42));
        state.observe(Event::MainDevice { device: vec![0] });
        assert_eq!(state.complete, Some(42));
        state.observe(Event::Done);
        assert_eq!(state.complete, None);
    }
}
