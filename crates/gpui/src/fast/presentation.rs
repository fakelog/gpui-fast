//! One-shot feedback for content sent to a window's own native surface.

use futures::{FutureExt as _, channel::oneshot, future::Shared};
use std::{
    fmt,
    future::Future,
    pin::Pin,
    sync::Arc,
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
    rollback_key: Option<Arc<()>>,
}

impl FramePresentationRequest {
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
}

#[derive(Default)]
pub(crate) struct FrameFeedback(Option<FramePresentationRequest>);

impl FrameFeedback {
    fn observe(&mut self, surface: PresentationSurface) -> FramePresentation {
        if self
            .0
            .as_ref()
            .is_some_and(|request| request.surface != surface)
        {
            self.clear();
        }
        let (send, feedback) = oneshot::channel();
        self.0
            .get_or_insert_with(|| FramePresentationRequest {
                surface: surface.clone(),
                observers: Vec::new(),
                rollback_key: None,
            })
            .observers
            .push(send);
        FramePresentation {
            ended: surface.0.clone(),
            surface,
            feedback,
        }
    }

    pub(crate) fn take(&mut self) -> Option<FramePresentationRequest> {
        self.0.take()
    }

    pub(crate) fn clear(&mut self) {
        self.0 = None;
    }

    fn checkpoint(&mut self) -> Checkpoint {
        Checkpoint(self.0.as_mut().map(|request| {
            // Allocate only when retryable prepaint has existing observers.
            let key = request.rollback_key.get_or_insert_with(|| Arc::new(()));
            (Arc::clone(key), request.observers.len())
        }))
    }

    fn rollback(&mut self, checkpoint: Checkpoint) {
        if let (Some(request), Some((key, count))) = (&mut self.0, checkpoint.0)
            && request
                .rollback_key
                .as_ref()
                .is_some_and(|current| Arc::ptr_eq(&key, current))
        {
            request.observers.truncate(count);
        } else {
            // Never apply another submission's observer count to this slot.
            self.clear();
        }
    }
}

pub(crate) struct Checkpoint(Option<(Arc<()>, usize)>);

pub(crate) fn checkpoint(window: &mut crate::Window) -> Checkpoint {
    window.next_frame.fast_feedback.checkpoint()
}

pub(crate) fn rollback(window: &mut crate::Window, checkpoint: Checkpoint) {
    window.next_frame.fast_feedback.rollback(checkpoint);
}

impl crate::Window {
    /// The window's current native surface incarnation, if feedback is supported.
    pub fn presentation_surface(&self) -> Option<PresentationSurface> {
        self.platform_window.presentation_surface()
    }

    /// While authoring a frame, observe its submission to this window's own
    /// surface. Call from the root view's render or from prepaint/paint.
    /// This assumes GPUI owns commits to this surface. Do not independently
    /// attach or commit buffers using its raw window handle. The receipt
    /// does not establish visibility of an individual widget or child popup.
    pub fn frame_presentation(&mut self) -> Result<FramePresentation, FramePresentationError> {
        if !matches!(
            self.invalidator.inner.borrow().draw_phase,
            crate::window::DrawPhase::Prepaint | crate::window::DrawPhase::Paint
        ) {
            return Err(FramePresentationError::NotDrawing);
        }
        let surface = self
            .presentation_surface()
            .ok_or(FramePresentationError::Unsupported)?;
        Ok(self.next_frame.fast_feedback.observe(surface))
    }
}

pub(crate) fn draw_untracked<W: crate::PlatformWindow + ?Sized>(
    window: &W,
    scene: &crate::Scene,
    request: FramePresentationRequest,
) {
    request.complete(FramePresentationOutcome::Unavailable);
    window.draw(scene);
}

pub(crate) fn draw_composed_untracked<W: crate::PlatformWindow + ?Sized>(
    window: &W,
    scene: crate::ComposedScene<'_>,
    request: FramePresentationRequest,
) {
    request.complete(FramePresentationOutcome::Unavailable);
    window.draw_composed(scene);
}

#[cfg(test)]
mod tests {
    use super::{FrameFeedback, FramePresentationOutcome, PresentationSurfaceOwner};
    use crate::{AppContext as _, Empty, FramePresentationError, TestAppContext};
    use futures::FutureExt as _;

    #[test]
    fn exact_scene_outcomes_can_arrive_in_reverse_order() {
        let owner = PresentationSurfaceOwner::new();
        let mut older = FrameFeedback::default();
        let mut newer = FrameFeedback::default();
        let old = older.observe(owner.surface());
        let new = newer.observe(owner.surface());

        let presented = FramePresentationOutcome::Presented {
            output: Some(crate::DisplayId::new(14)),
        };
        newer.take().unwrap().complete(presented);
        assert_eq!(new.now_or_never(), Some(presented));
        older
            .take()
            .unwrap()
            .complete(FramePresentationOutcome::Discarded);
        assert_eq!(
            old.now_or_never(),
            Some(FramePresentationOutcome::Discarded)
        );
    }

    #[test]
    fn superseded_or_rolled_back_observers_do_not_follow_the_next_submission() {
        let owner = PresentationSurfaceOwner::new();
        let mut frame = FrameFeedback::default();
        let discarded_scene = frame.observe(owner.surface());
        drop(frame.take()); // Cleared unpublished Frame
        let kept = frame.observe(owner.surface());
        let checkpoint = frame.checkpoint();
        let retry = frame.observe(owner.surface());
        frame.rollback(checkpoint);
        frame
            .take()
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
        let mut inflight = FrameFeedback::default();
        let mut completed = FrameFeedback::default();
        let pending = inflight.observe(owner.surface());
        let old = completed.observe(owner.surface());
        assert_ne!(old.surface(), &replacement.surface());
        completed
            .take()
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
            .take()
            .unwrap()
            .complete(FramePresentationOutcome::Presented { output: None });
    }

    #[gpui::test]
    fn rollback_never_keeps_a_speculative_observer_for_a_replacement_surface(
        cx: &mut TestAppContext,
    ) {
        let handle = cx.add_window(|_, _| Empty);
        cx.update_window(handle.into(), |_, window, _cx| {
            let old = PresentationSurfaceOwner::new();
            let replacement = PresentationSurfaceOwner::new();
            window
                .invalidator
                .set_phase(crate::window::DrawPhase::Prepaint);
            // The original surface can even be offered again by a backend:
            // the second slot still isn't the submission we checkpointed.
            for return_to_old in [false, true] {
                let committed = window.next_frame.fast_feedback.observe(old.surface());
                let receipts = window
                    .transact::<(), _>(|window| {
                        let mut receipts = vec![
                            window
                                .next_frame
                                .fast_feedback
                                .observe(replacement.surface()),
                        ];
                        if return_to_old {
                            receipts.push(window.next_frame.fast_feedback.observe(old.surface()));
                        }
                        Err(receipts)
                    })
                    .unwrap_err();
                for receipt in std::iter::once(committed).chain(receipts) {
                    assert_eq!(
                        receipt.now_or_never(),
                        Some(FramePresentationOutcome::Cancelled)
                    );
                }
            }
            window.invalidator.set_phase(crate::window::DrawPhase::None);
        })
        .unwrap();
    }

    #[gpui::test]
    fn a_superseded_scene_and_an_untracked_draw_never_confirm_presentation(
        cx: &mut TestAppContext,
    ) {
        let handle = cx.add_window(|_, _| Empty);
        cx.update_window(handle.into(), |_, window, cx| {
            assert!(matches!(
                window.frame_presentation(),
                Err(FramePresentationError::NotDrawing)
            ));
            let owner = PresentationSurfaceOwner::new();
            let stale = window.rendered_frame.fast_feedback.observe(owner.surface());
            window.draw(cx).clear(cx);
            assert_eq!(
                stale.now_or_never(),
                Some(FramePresentationOutcome::Cancelled)
            );
            let current = window.rendered_frame.fast_feedback.observe(owner.surface());
            // The mock platform has no presentation protocol. A successful draw
            // through the default hook is explicitly not positive evidence.
            crate::fast::composition::present(window);
            assert_eq!(
                current.now_or_never(),
                Some(FramePresentationOutcome::Unavailable)
            );
        })
        .unwrap();
    }
}
