//! One-shot feedback for content sent to a window's own native surface.

use futures::{FutureExt as _, channel::oneshot, future::Shared};
use std::{
    fmt,
    future::Future,
    pin::Pin,
    task::{Context, Poll},
};

/// Native identity, distinct even when a backend recycles the same surface handle.
#[derive(Clone)]
pub struct PresentationSurface(Shared<oneshot::Receiver<()>>);

impl PartialEq for PresentationSurface {
    fn eq(&self, other: &Self) -> bool {
        // Identity handles are never polled; receipts poll a separate clone.
        self.0.ptr_eq(&other.0)
    }
}
impl Eq for PresentationSurface {}

impl fmt::Debug for PresentationSurface {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("PresentationSurface(..)")
    }
}

/// Keep one owner per native surface. Dropping it cancels even receipts whose
/// frames are still being prepared, without waiting for another draw.
pub struct PresentationSurfaceOwner {
    surface: PresentationSurface,
    _lifetime: oneshot::Sender<()>,
}

impl PresentationSurfaceOwner {
    /// Starts a new surface incarnation.
    pub fn new() -> Self {
        let (lifetime, ended) = oneshot::channel();
        Self {
            surface: PresentationSurface(ended.shared()),
            _lifetime: lifetime,
        }
    }

    /// An opaque identity that does not keep this incarnation alive.
    pub fn surface(&self) -> PresentationSurface {
        self.surface.clone()
    }
}

impl Default for PresentationSurfaceOwner {
    fn default() -> Self {
        Self::new()
    }
}

/// Terminal result for the single frame that registered the receipt.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FramePresentationOutcome {
    /// The display server confirmed presentation of this specific submission.
    Presented {
        /// Output reported by the display server, never inferred from window
        /// geometry. `None` means unknown. A display ID alone does not prove
        /// current output membership or an unchanged output configuration.
        output: Option<crate::DisplayId>,
    },
    /// The display server explicitly discarded this specific submission.
    Discarded,
    /// This rendering path cannot provide presentation feedback.
    Unavailable,
    /// Local tracking ended without an attributable result (for example, a
    /// superseded frame, an ambiguous commit, or a retired surface). This
    /// does not assert that the display server discarded the frame.
    Cancelled,
}

/// Why no receipt could be registered.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum FramePresentationError {
    /// There is no scene being authored; does not subscribe to a later scene.
    #[error("frame presentation must be requested while rendering a window")]
    NotDrawing,
    /// The platform or current surface does not offer presentation feedback.
    #[error("native presentation feedback is unavailable")]
    Unsupported,
}

/// A single observation of the frame being authored. This does not request a redraw.
/// Distinct authored frames never share a receipt, even when their pixels match.
#[must_use = "await the receipt for the display server's result"]
pub struct FramePresentation {
    surface: PresentationSurface,
    ended: Shared<oneshot::Receiver<()>>,
    feedback: oneshot::Receiver<FramePresentationOutcome>,
}

impl FramePresentation {
    /// The native surface instance on which this frame may be presented.
    pub fn surface(&self) -> &PresentationSurface {
        &self.surface
    }
}

impl Future for FramePresentation {
    type Output = FramePresentationOutcome;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.get_mut();
        if Pin::new(&mut this.ended).poll(cx).is_ready() {
            return Poll::Ready(FramePresentationOutcome::Cancelled);
        }
        Pin::new(&mut this.feedback)
            .poll(cx)
            .map(|result| result.unwrap_or(FramePresentationOutcome::Cancelled))
    }
}

/// Platform-side completion for exactly one scene. Dropping it cancels all
/// observers. Never carry this request over to a later commit after a failed draw.
pub struct FramePresentationRequest {
    surface: PresentationSurface,
    observers: Vec<oneshot::Sender<FramePresentationOutcome>>,
}

impl FramePresentationRequest {
    pub(crate) fn observe(
        slot: &mut Option<Self>,
        surface: PresentationSurface,
    ) -> FramePresentation {
        if slot
            .as_ref()
            .is_some_and(|request| request.surface != surface)
        {
            *slot = None;
        }
        let (send, feedback) = oneshot::channel();
        slot.get_or_insert_with(|| Self {
            surface: surface.clone(),
            observers: Vec::new(),
        })
        .observers
        .push(send);
        FramePresentation {
            ended: surface.0.clone(),
            surface,
            feedback,
        }
    }

    /// The exact surface chosen while authoring the scene.
    pub fn surface(&self) -> &PresentationSurface {
        &self.surface
    }

    /// Completes the request once. Only native presentation evidence is positive.
    pub fn complete(self, outcome: FramePresentationOutcome) {
        for observer in self.observers {
            let _ = observer.send(outcome);
        }
    }

    pub(crate) fn count(&self) -> usize {
        self.observers.len()
    }

    pub(crate) fn rollback(slot: &mut Option<Self>, count: usize) {
        if count == 0 {
            *slot = None;
        } else if let Some(request) = slot {
            request.observers.truncate(count);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_scene_outcomes_can_arrive_in_reverse_order() {
        let owner = PresentationSurfaceOwner::new();
        let mut older = None;
        let mut newer = None;
        let old = FramePresentationRequest::observe(&mut older, owner.surface());
        let new = FramePresentationRequest::observe(&mut newer, owner.surface());

        let presented = FramePresentationOutcome::Presented {
            output: Some(crate::DisplayId::new(14)),
        };
        newer.unwrap().complete(presented);
        assert_eq!(new.now_or_never(), Some(presented));
        older.unwrap().complete(FramePresentationOutcome::Discarded);
        assert_eq!(
            old.now_or_never(),
            Some(FramePresentationOutcome::Discarded)
        );
    }

    #[test]
    fn superseded_or_rolled_back_observers_do_not_follow_the_next_submission() {
        let owner = PresentationSurfaceOwner::new();
        let mut frame = None;
        let discarded_scene = FramePresentationRequest::observe(&mut frame, owner.surface());
        drop(frame.take()); // Cleared unpublished Frame
        let kept = FramePresentationRequest::observe(&mut frame, owner.surface());
        let retry = FramePresentationRequest::observe(&mut frame, owner.surface());
        FramePresentationRequest::rollback(&mut frame, 1);
        frame
            .unwrap()
            .complete(FramePresentationOutcome::Presented { output: None });
        assert_eq!(
            kept.now_or_never(),
            Some(FramePresentationOutcome::Presented { output: None })
        );
        for receipt in [retry, discarded_scene] {
            assert_eq!(
                receipt.now_or_never(),
                Some(FramePresentationOutcome::Cancelled)
            );
        }
    }

    #[test]
    fn destroyed_surface_cancels_inflight_and_unconsumed_positive_feedback() {
        let owner = PresentationSurfaceOwner::new();
        let replacement = PresentationSurfaceOwner::new();
        let mut inflight = None;
        let mut completed = None;
        let pending = FramePresentationRequest::observe(&mut inflight, owner.surface());
        let old = FramePresentationRequest::observe(&mut completed, owner.surface());
        assert_ne!(old.surface(), &replacement.surface());
        completed
            .unwrap()
            .complete(FramePresentationOutcome::Presented { output: None });
        drop(owner);
        for receipt in [pending, old] {
            assert_eq!(
                receipt.now_or_never(),
                Some(FramePresentationOutcome::Cancelled)
            );
        }
        // Late protocol delivery has no effect on another incarnation.
        inflight
            .unwrap()
            .complete(FramePresentationOutcome::Presented { output: None });
    }
}
