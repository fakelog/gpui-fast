//! Optional, public correlation labels, observed on GPUI's rendering connection.

use super::wayland_lifecycle::Lifetime;
use crate::{App, WaylandConnectionObservation, WaylandLifetimeOwner};
use futures::future::select;
use std::{future::Future, sync::Arc};

/// One observation on the live Wayland renderer. Absence of labels is observable too.
/// Matching a bus service's tuple does not prove identity, permissions or UI readiness.
#[derive(Clone)]
pub struct LawnDisplayInstanceObservation {
    revision: Lifetime,
    connection: WaylandConnectionObservation,
    labels: Option<(Arc<str>, Arc<str>)>,
}

impl LawnDisplayInstanceObservation {
    /// The renderer connection on which these globals were observed.
    pub fn connection(&self) -> &WaylandConnectionObservation {
        &self.connection
    }

    /// The literal (instance_id, seat_id) pair, only while this observation is current.
    pub fn labels(&self) -> Option<(&str, &str)> {
        if !self.is_current() {
            return None;
        }
        self.labels.as_ref().map(|(i, s)| (&**i, &**s))
    }

    /// False after a relevant registry/identity change or renderer disconnect.
    pub fn is_current(&self) -> bool {
        self.revision.is_current() && self.connection.is_current()
    }

    /// Completes even if the labels changed before the caller started waiting.
    /// Re-read from the current app after invalidation; do not reuse these labels.
    pub fn invalidated(&self) -> impl Future<Output = ()> + use<> {
        let revision = self.revision.invalidated();
        let connection = self.connection.retired();
        async move {
            futures::pin_mut!(revision, connection);
            let _ = select(revision, connection).await;
        }
    }
}

impl WaylandLifetimeOwner {
    #[doc(hidden)]
    pub fn lawn_display_instance(
        &self,
        connection: &WaylandConnectionObservation,
        labels: Option<(Arc<str>, Arc<str>)>,
    ) -> LawnDisplayInstanceObservation {
        LawnDisplayInstanceObservation {
            revision: self.lifetime(),
            connection: connection.clone(),
            labels,
        }
    }
}

impl App {
    /// Observes the optional Lawn display-instance protocol without opening a window,
    /// another socket or another event loop. `None` means no supported live renderer;
    /// an observation without labels can be awaited for a later protocol change.
    pub fn lawn_display_instance_observation(&self) -> Option<LawnDisplayInstanceObservation> {
        self.platform.lawn_display_instance_observation()
    }
}

#[cfg(test)]
mod tests {
    use crate::WaylandLifetimeOwner;

    #[test]
    fn a_known_pair_does_not_survive_revision_or_connection_loss() {
        use futures::FutureExt as _;
        let mut host = WaylandLifetimeOwner::default();
        let conn = host.connection(|| true);
        let mut generation = WaylandLifetimeOwner::default();
        let missing = generation.lawn_display_instance(&conn, None);
        assert!(missing.is_current());
        assert_eq!(missing.labels(), None);
        assert!(missing.invalidated().now_or_never().is_none());
        drop(generation.retire());
        assert!(missing.invalidated().now_or_never().is_some());
        assert!(!missing.is_current());

        let fresh_generation = WaylandLifetimeOwner::default();
        let current =
            fresh_generation.lawn_display_instance(&conn, Some(("instance".into(), "seat".into())));
        assert_eq!(current.labels(), Some(("instance", "seat")));
        assert_eq!(current.connection(), &conn);
        drop(host.retire());
        assert_eq!(current.labels(), None);
        assert!(current.invalidated().now_or_never().is_some());
    }
}
