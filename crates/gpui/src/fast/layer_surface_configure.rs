//! Read-only observations of accepted Wayland layer-shell configure events.

use crate::{Pixels, Size, Window};
use std::{fmt, sync::Arc};

/// Identity of one native layer surface. Retaining it never keeps a window alive.
#[derive(Clone)]
pub struct LayerSurfaceIdentity(Arc<()>);

impl PartialEq for LayerSurfaceIdentity {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for LayerSurfaceIdentity {}

impl fmt::Debug for LayerSurfaceIdentity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("LayerSurfaceIdentity(..)")
    }
}

/// A genuine accepted configure for one native layer surface, not a frame receipt.
#[derive(Clone, Debug, PartialEq)]
pub struct LayerSurfaceConfigure {
    /// Exact surface incarnation.
    pub surface: LayerSurfaceIdentity,
    /// Local revision, distinct for each accepted configure. Not a wire serial.
    pub revision: u64,
    /// Logical size suggested by the compositor. A zero axis means unspecified.
    pub suggested_size: Size<u32>,
    /// Logical drawable size applied when this configure was acknowledged.
    pub logical_size: Size<Pixels>,
}

/// Native layer-shell configure state of the queried window.
#[derive(Clone, Debug, PartialEq)]
pub enum LayerSurfaceConfigureStatus {
    /// The window is not a supported native layer surface.
    Unsupported,
    /// There is no current accepted configure for the surface.
    Pending {
        /// Exact surface incarnation.
        surface: LayerSurfaceIdentity,
    },
    /// Actual configure accepted for the current native surface.
    Configured(LayerSurfaceConfigure),
    /// The native surface is closing or otherwise retired.
    Retired,
}

/// Platform-owned state for exactly one native layer surface.
#[doc(hidden)]
pub struct LayerSurfaceConfigureOwner {
    surface: LayerSurfaceIdentity,
    revision: u64,
    current: Option<LayerSurfaceConfigure>,
    retired: bool,
}

impl LayerSurfaceConfigureOwner {
    /// Starts one native surface incarnation before the first configure arrives.
    pub fn new() -> Self {
        Self {
            surface: LayerSurfaceIdentity(Arc::new(())),
            revision: 0,
            current: None,
            retired: false,
        }
    }

    /// Invalidates the previous observation before a new event or size request.
    pub fn begin(&mut self) -> Option<u64> {
        self.current = None;
        if !self.retired
            && let Some(revision) = self.revision.checked_add(1)
        {
            self.revision = revision;
            Some(revision)
        } else {
            self.retire();
            None
        }
    }

    /// Publishes only if the event survived callbacks without being superseded.
    pub fn accept(&mut self, revision: u64, suggested_size: Size<u32>, logical_size: Size<Pixels>) {
        if !self.retired && self.revision == revision && revision != 0 && self.current.is_none() {
            self.current = Some(LayerSurfaceConfigure {
                surface: self.surface.clone(),
                revision,
                suggested_size,
                logical_size,
            });
        }
    }

    /// Immediately invalidates every outstanding observation.
    pub fn retire(&mut self) {
        self.retired = true;
        self.current = None;
    }

    /// The current state; reading it never requests a frame.
    pub fn status(&self) -> LayerSurfaceConfigureStatus {
        if self.retired {
            LayerSurfaceConfigureStatus::Retired
        } else if let Some(configure) = &self.current {
            LayerSurfaceConfigureStatus::Configured(configure.clone())
        } else {
            LayerSurfaceConfigureStatus::Pending {
                surface: self.surface.clone(),
            }
        }
    }
}

impl Default for LayerSurfaceConfigureOwner {
    fn default() -> Self {
        Self::new()
    }
}

impl Window {
    /// Reads native layer-shell configure evidence from this exact window.
    ///
    /// Query again before using a stored observation: a newer configure, changed
    /// size request or retired surface makes it stale. A configure is an event
    /// from the server, not confirmation of any particular client size request.
    /// This is not presentation,
    /// role authorization, input readiness or evidence of a particular output.
    pub fn layer_surface_configure(&self) -> LayerSurfaceConfigureStatus {
        self.platform_window.layer_surface_configure()
    }
}

#[cfg(test)]
mod tests {
    use super::{LayerSurfaceConfigureOwner, LayerSurfaceConfigureStatus};
    use crate::{px, size};

    #[test]
    fn equal_sizes_are_distinct_and_zero_is_not_a_dimension() {
        let mut owner = LayerSurfaceConfigureOwner::new();
        let LayerSurfaceConfigureStatus::Pending { surface } = owner.status() else {
            panic!("initially pending");
        };
        let first = owner.begin().unwrap();
        owner.accept(first, size(0, 20), size(px(640.), px(20.)));
        let LayerSurfaceConfigureStatus::Configured(a) = owner.status() else {
            panic!("accepted configure");
        };
        assert_eq!(a.surface, surface);
        assert_eq!(a.suggested_size, size(0, 20));
        assert_eq!(a.logical_size, size(px(640.), px(20.)));
        let second = owner.begin().unwrap();
        assert!(matches!(
            owner.status(),
            LayerSurfaceConfigureStatus::Pending { .. }
        ));
        owner.accept(second, a.suggested_size, a.logical_size);
        let LayerSurfaceConfigureStatus::Configured(b) = owner.status() else {
            panic!("accepted repeated configure");
        };
        assert_eq!(a.surface, b.surface);
        assert_ne!(a.revision, b.revision);
    }

    #[test]
    fn invalidation_and_retirement_reject_stale_events() {
        let mut owner = LayerSurfaceConfigureOwner::new();
        let old = owner.begin().unwrap();
        let new = owner.begin().unwrap();
        owner.accept(old, size(10, 20), size(px(10.), px(20.)));
        assert!(matches!(
            owner.status(),
            LayerSurfaceConfigureStatus::Pending { .. }
        ));
        owner.accept(new, size(10, 20), size(px(10.), px(20.)));
        let LayerSurfaceConfigureStatus::Configured(previous) = owner.status() else {
            panic!("accepted current configure");
        };
        // Sending another size request removes the accepted observation; no
        // new configure is manufactured until another native event arrives.
        let _ = owner.begin();
        assert!(matches!(
            owner.status(),
            LayerSurfaceConfigureStatus::Pending { .. }
        ));
        owner.accept(new, size(10, 20), size(px(10.), px(20.)));
        assert!(matches!(
            owner.status(),
            LayerSurfaceConfigureStatus::Pending { .. }
        ));
        owner.retire();
        owner.accept(new, size(10, 20), size(px(10.), px(20.)));
        assert_eq!(owner.status(), LayerSurfaceConfigureStatus::Retired);
        assert!(owner.begin().is_none());
        let LayerSurfaceConfigureStatus::Pending { surface } =
            LayerSurfaceConfigureOwner::new().status()
        else {
            panic!("replacement pending");
        };
        assert_ne!(previous.surface, surface);
    }
}
