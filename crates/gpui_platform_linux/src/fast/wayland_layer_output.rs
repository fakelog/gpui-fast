//! Reject disappearance of a requested LayerShell output at native creation.

use gpui::{DisplayId, WindowKind, WindowParams};

pub(crate) fn validate(params: &WindowParams, resolved: bool) -> anyhow::Result<()> {
    check(&params.kind, params.display_id, resolved)
}

fn check(kind: &WindowKind, target: Option<DisplayId>, resolved: bool) -> anyhow::Result<()> {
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

    use super::check;

    #[test]
    fn removed_explicit_layer_output_is_an_error_not_null() {
        let layer = WindowKind::LayerShell(Default::default());
        assert!(check(&layer, Some(DisplayId::new(2)), false).is_err());
        assert!(check(&layer, Some(DisplayId::new(2)), true).is_ok());
        assert!(check(&layer, None, false).is_ok());
        assert!(check(&WindowKind::Normal, Some(DisplayId::new(2)), false).is_ok());
    }
}
