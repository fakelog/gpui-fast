//! Tracks one-shot wp_presentation objects for one native wl_surface.
//!
//! wgpu 31 does not expose the Vulkan WSI present result. If another commit
//! can consume a request before its own commit has been observed, cancel it
//! locally rather than assigning another frame's feedback to this frame.

use gpui::{FramePresentationRequest, PresentationSurfaceOwner};
mod pending;
use wayland_backend::client::ObjectId;

#[derive(Clone)]
pub(super) struct FeedbackTag {
    pub(super) surface: ObjectId,
    pub(super) submission: u64,
}

#[derive(Default)]
pub(super) struct SurfaceFeedback {
    pub(super) owner: PresentationSurfaceOwner,
    pub(super) frames: pending::Pending<FramePresentationRequest, ObjectId>,
}
