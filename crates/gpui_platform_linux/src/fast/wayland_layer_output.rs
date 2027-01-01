//! Reject disappearance of a requested LayerShell output at native creation.

use gpui::{DisplayId, WindowKind};

pub(crate) fn validate(
    kind: &WindowKind,
    target: Option<DisplayId>,
    resolved: bool,
) -> anyhow::Result<()> {
    if matches!(kind, WindowKind::LayerShell(_)) {
        anyhow::ensure!(
            target.is_none() || resolved,
            "requested Wayland layer output is no longer available"
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use gpui::{DisplayId, WindowKind};

    use super::validate;

    #[test]
    fn removed_explicit_layer_output_is_an_error_not_null() {
        let layer = WindowKind::LayerShell(Default::default());
        assert!(validate(&layer, Some(DisplayId::new(2)), false).is_err());
        assert!(validate(&layer, Some(DisplayId::new(2)), true).is_ok());
        assert!(validate(&layer, None, false).is_ok());
        assert!(validate(&WindowKind::Normal, Some(DisplayId::new(2)), false).is_ok());
    }
}
