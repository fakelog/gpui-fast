use std::collections::HashMap;

// The wire object has destructor events, not a destructor request. Cancelled
// entries retain a small tombstone until the compositor terminates the object.
const MAX_FEEDBACK: usize = 64;

pub(crate) struct Pending<R, Id> {
    next: u64,
    entries: HashMap<u64, Entry<R, Id>>,
    ambiguous: Option<(u64, Option<Id>)>,
}

struct Entry<R, Id> {
    request: Option<R>,
    output: Output<Id>,
}

enum Output<Id> {
    Unknown,
    Known(Id),
    Conflicting,
}

impl<R, Id> Default for Pending<R, Id> {
    fn default() -> Self {
        Self {
            next: 0,
            entries: HashMap::default(),
            ambiguous: None,
        }
    }
}

impl<R, Id: Eq> Pending<R, Id> {
    pub(crate) fn arm(&mut self, request: R, fresh_callback: Option<Id>) -> Result<u64, R> {
        debug_assert!(
            self.ambiguous.is_none(),
            "previous commit must be disambiguated first"
        );
        let Some(next) = self.next.checked_add(1) else {
            return Err(request);
        };
        if self.entries.len() >= MAX_FEEDBACK {
            return Err(request);
        }
        self.next = next;
        self.entries.insert(
            next,
            Entry {
                request: Some(request),
                output: Output::Unknown,
            },
        );
        self.ambiguous = Some((next, fresh_callback));
        Ok(next)
    }

    /// Call before *every* other commit to this root surface (including
    /// unobserved GPU frames). The previous native present may have failed
    /// silently and left its feedback in double-buffered Wayland state.
    pub(crate) fn before_commit(&mut self) -> Option<R> {
        let (id, _) = self.ambiguous.take()?;
        self.entries.get_mut(&id)?.request.take()
    }

    pub(crate) fn callback_done(&mut self, id: &Id) {
        if matches!(&self.ambiguous, Some((_, Some(expected))) if expected == id) {
            // No other commit intervened, so this fresh callback was latched.
            // It is NOT presentation evidence: still wait for the wire result.
            self.ambiguous = None;
        }
    }

    pub(crate) fn sync_output(&mut self, submission: u64, known_id: Option<Id>) {
        if let Some(entry) = self.entries.get_mut(&submission) {
            match (&entry.output, known_id) {
                // v1 sends one sync_output per binding of the single physical
                // output. A binding private to WSI adds no GPUI display ID and
                // must not erase another binding that GPUI actually recognized.
                (_, None) => {}
                (Output::Unknown, Some(id)) => entry.output = Output::Known(id),
                (Output::Known(old), Some(id)) if *old != id => entry.output = Output::Conflicting,
                _ => {}
            }
        }
    }

    pub(crate) fn finish(&mut self, submission: u64) -> Option<(R, Option<Id>)> {
        if matches!(self.ambiguous, Some((current, _)) if current == submission) {
            self.ambiguous = None;
        }
        let Entry { request, output } = self.entries.remove(&submission)?;
        Some((
            request?,
            match output {
                Output::Known(id) => Some(id),
                Output::Unknown | Output::Conflicting => None,
            },
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::{MAX_FEEDBACK, Pending};

    #[test]
    fn out_of_order_terminal_events_take_only_their_own_submission() {
        let mut p = Pending::default();
        let old = p.arm("old", Some(45)).unwrap();
        p.callback_done(&45);
        assert!(p.before_commit().is_none());
        let new = p.arm("new", Some(46)).unwrap();
        p.sync_output(new, Some(9));
        p.sync_output(new, Some(9));
        assert_eq!(p.finish(new), Some(("new", Some(9))));
        assert_eq!(p.finish(old), Some(("old", None)));
        assert!(p.finish(old).is_none());
    }

    #[test]
    fn reused_callback_cannot_save_a_silent_failed_present() {
        let mut p = Pending::default();
        let stale = p.arm("failed buffer", Some(6)).unwrap();
        p.callback_done(&5);
        assert_eq!(p.before_commit(), Some("failed buffer"));
        // The unrelated state-only commit now carries the orphan wire object.
        p.callback_done(&6);
        assert!(p.finish(stale).is_none());
        let next = p.arm("new buffer", None).unwrap();
        p.sync_output(next, Some(7));
        p.sync_output(next, Some(8));
        assert_eq!(p.finish(next), Some(("new buffer", None)));
    }

    #[test]
    fn foreign_output_bindings_do_not_mask_a_canonical_sync_output() {
        for (bindings, expected) in [
            ([None, Some(1)], Some(1)),
            ([Some(1), None], Some(1)),
            ([None, None], None),
            ([Some(1), Some(2)], None),
        ] {
            let mut p = Pending::default();
            let id = p.arm(10, None).unwrap();
            for output in bindings {
                p.sync_output(id, output);
            }
            assert_eq!(p.finish(id), Some((10, expected)));
        }
    }

    #[test]
    fn missing_terminal_events_bound_wire_objects_even_after_local_cancellation() {
        let mut p = Pending::<_, u64>::default();
        for i in 1..=MAX_FEEDBACK {
            assert!(p.arm(i, None).is_ok());
            assert_eq!(p.before_commit(), Some(i));
        }
        assert!(p.arm(MAX_FEEDBACK + 1, None).is_err());
        assert!(p.finish(1).is_none());
        assert!(p.arm(MAX_FEEDBACK + 1, None).is_ok());
    }
}
