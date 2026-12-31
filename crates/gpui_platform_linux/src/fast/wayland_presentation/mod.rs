//! Tracks one-shot wp_presentation objects for one native wl_surface.
//!
//! wgpu 31 does not expose the Vulkan WSI present result. If another commit
//! can consume a request before its own commit has been observed, cancel it
//! locally rather than assigning another frame's feedback to this frame.
//! The existing PresentationState enum is draw retry/pacing, not wire evidence.

mod pending;
use crate::linux::{
    Globals, WaylandClientStatePtr,
    wayland::window::{
        FrameLoop, PresentationState, RawWindow, WaylandWindow, WaylandWindowState,
        WaylandWindowStatePtr,
    },
};
use gpui::{FramePresentationRequest, PresentationSurfaceOwner, Scene};
use std::ops::Deref;
use wayland_backend::client::ObjectId;
use wayland_client::{
    Connection, Dispatch, Proxy, QueueHandle, delegate_noop, globals::GlobalList,
};
use wayland_protocols::wp::presentation_time::client::{wp_presentation, wp_presentation_feedback};

#[derive(Clone)]
pub(crate) struct Manager(wp_presentation::WpPresentation);

pub(crate) fn bind(
    globals: &GlobalList,
    qh: &QueueHandle<WaylandClientStatePtr>,
) -> Option<Manager> {
    globals.bind(qh, 1..=1, ()).ok().map(Manager)
}

#[derive(Clone)]
struct FeedbackTag {
    surface: ObjectId,
    submission: u64,
}

#[derive(Default)]
pub(crate) struct SurfaceFeedback {
    owner: PresentationSurfaceOwner,
    frames: pending::Pending<FramePresentationRequest, ObjectId>,
}

pub(crate) fn surface_feedback(globals: &Globals) -> Option<SurfaceFeedback> {
    globals
        .fast_presentation
        .as_ref()
        .map(|_| SurfaceFeedback::default())
}

pub(crate) fn take_surface_feedback(state: &mut WaylandWindowState) -> Option<SurfaceFeedback> {
    state.fast_feedback.take()
}

pub(crate) fn retire(window: &WaylandWindowStatePtr) {
    // The role can be closed before the application drops its native window.
    let retired = take_surface_feedback(&mut window.state.borrow_mut());
    drop(retired);
}

fn sync_output(window: &WaylandWindowStatePtr, id: u64, output: Option<ObjectId>) {
    if let Some(feedback) = &mut window.state.borrow_mut().fast_feedback {
        feedback.frames.sync_output(id, output);
    }
}

fn take_feedback(
    window: &WaylandWindowStatePtr,
    id: u64,
) -> Option<(FramePresentationRequest, Option<ObjectId>)> {
    window
        .state
        .borrow_mut()
        .fast_feedback
        .as_mut()?
        .frames
        .finish(id)
}

// State-only commits must never complete an earlier failed GPU submission.
pub(crate) fn commit_surface_state(
    window: &WaylandWindowStatePtr,
    state: impl Deref<Target = WaylandWindowState>,
) {
    // The role's setters may hold either a Ref or a RefMut already.
    drop(state);
    let cancelled = {
        let mut state = window.state.borrow_mut();
        let cancelled = state
            .fast_feedback
            .as_mut()
            .and_then(|f| f.frames.before_commit());
        state.surface.commit();
        cancelled
    };
    drop(cancelled);
}

pub(crate) fn callback_done(window: &WaylandWindowStatePtr, callback: &ObjectId) {
    if let Some(feedback) = &mut window.state.borrow_mut().fast_feedback {
        feedback.frames.callback_done(callback);
    }
}

pub(crate) fn presentation_surface(window: &WaylandWindow) -> Option<gpui::PresentationSurface> {
    let state = window.borrow();
    if !state
        .renderer
        .as_ref()?
        .supports_wayland_presentation_feedback()
    {
        return None;
    }
    Some(state.fast_feedback.as_ref()?.owner.surface())
}

pub(crate) fn draw_scene(
    window: &WaylandWindow,
    scene: &Scene,
    mut request: Option<gpui::FramePresentationRequest>,
) {
    // Keep all deferred wakeups outside the window's RefCell borrow.
    let mut cancelled = None;
    let mut unavailable = None;
    let mut window_state = window.borrow_mut();
    let state = &mut *window_state;
    let Some(renderer) = &mut state.renderer else {
        return;
    };

    if renderer.device_lost() {
        let cancelled = state
            .fast_feedback
            .as_mut()
            .and_then(|f| f.frames.before_commit());
        let raw_window = RawWindow {
            window: state.surface.id().as_ptr().cast::<std::ffi::c_void>(),
            display: state
                .surface
                .backend()
                .upgrade()
                .unwrap()
                .display_ptr()
                .cast::<std::ffi::c_void>(),
        };
        match renderer.recover(&raw_window) {
            Ok(()) => {
                crate::fast::composition::wayland::Composition::renderers_lost(
                    &state.fast_composition,
                );
            }
            Err(err) => {
                log::warn!("GPU recovery failed, will retry on next frame: {err}");
            }
        }

        state.redraw_requested = true;
        drop(window_state);
        drop(cancelled);
        return;
    }

    // Surface state changed during this GPUI tick is included in this presentation.
    state.redraw_requested = false;
    let supports_feedback = request.is_some() && renderer.supports_wayland_presentation_feedback();
    let frame_callback = &mut state.pending_frame_callback;
    let surface = &state.surface;
    let globals = &state.globals;
    let feedback = &mut state.fast_feedback;
    // Keep legacy pacing even for an unobserved frame or a failed draw.
    if request.is_none() && frame_callback.is_none() {
        *frame_callback = Some(surface.frame(&globals.qh, surface.id()));
    }
    let submitted = renderer.draw_with_before_present(scene, || {
        let fresh_callback = if frame_callback.is_none() {
            let callback = surface.frame(&globals.qh, surface.id());
            let id = callback.id();
            *frame_callback = Some(callback);
            Some(id)
        } else {
            None
        };
        let (Some(feedback), Some(presentation)) = (feedback, &globals.fast_presentation) else {
            unavailable = request.take();
            return;
        };
        cancelled = feedback.frames.before_commit();
        if let Some(ticket) = request.take() {
            if !supports_feedback {
                unavailable = Some(ticket);
            } else if *ticket.surface() != feedback.owner.surface() {
                request = Some(ticket); // stale incarnation
            } else {
                match feedback.frames.arm(ticket, fresh_callback) {
                    Ok(submission) => {
                        presentation.0.feedback(
                            surface,
                            &globals.qh,
                            FeedbackTag {
                                surface: surface.id(),
                                submission,
                            },
                        );
                    }
                    Err(full) => request = Some(full),
                }
            }
        }
    });
    if frame_callback.is_none() {
        *frame_callback = Some(surface.frame(&globals.qh, surface.id()));
    }
    if submitted {
        state.presentation = PresentationState::Presented;
        window.0.frame_loop.set(FrameLoop::AwaitingCallback);
    } else {
        state.presentation = state.presentation.failed();
        window.0.frame_loop.set(FrameLoop::PresentationFailed);
    }

    if renderer.needs_redraw() {
        state.redraw_requested = true;
    }
    drop(window_state);
    drop(cancelled);
    if let Some(ticket) = unavailable {
        ticket.complete(gpui::FramePresentationOutcome::Unavailable);
    }
}

// We expose no timestamps; the presentation clock_id is intentionally unused.
delegate_noop!(WaylandClientStatePtr: ignore wp_presentation::WpPresentation);

impl Dispatch<wp_presentation_feedback::WpPresentationFeedback, FeedbackTag>
    for WaylandClientStatePtr
{
    fn event(
        this: &mut Self,
        _: &wp_presentation_feedback::WpPresentationFeedback,
        event: wp_presentation_feedback::Event,
        tag: &FeedbackTag,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some(client) = this.try_get_client() else {
            return;
        };
        let state = client.borrow();
        // ObjectId carries the backend generation; a recycled protocol id
        // cannot route feedback to a replacement surface.
        let Some(window) = state.windows.get(&tag.surface).cloned() else {
            return;
        };
        use wp_presentation_feedback::Event;
        let presented = match event {
            Event::SyncOutput { output } => {
                let id = output.id();
                sync_output(
                    &window,
                    tag.submission,
                    state.wl_outputs.contains_key(&id).then_some(id),
                );
                return;
            }
            Event::Presented { .. } => true,
            Event::Discarded => false,
            _ => return,
        };
        if let Some((request, output)) = take_feedback(&window, tag.submission) {
            let output = output
                .filter(|id| state.outputs.contains_key(id))
                .map(|id| gpui::DisplayId::new(id.protocol_id() as u64));
            drop(state);
            request.complete(if presented {
                gpui::FramePresentationOutcome::Presented { output }
            } else {
                gpui::FramePresentationOutcome::Discarded
            });
        }
    }
}
