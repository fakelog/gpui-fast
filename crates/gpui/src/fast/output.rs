//! Ordinary window placement: a named LayerShell output is a requirement,
//! while an automatically inferred display is only a preference.

use crate::{App, DisplayId, Window, WindowKind};

pub(crate) fn pin(
    cx: &App,
    kind: &WindowKind,
    display_id: Option<DisplayId>,
    active_window: Option<&Window>,
) -> anyhow::Result<Option<DisplayId>> {
    let target_display_id = display_id.or_else(|| active_window.and_then(Window::display_id));
    resolve(cx, kind, display_id, target_display_id)
}

fn resolve(
    cx: &App,
    kind: &WindowKind,
    requested_display: Option<DisplayId>,
    target_display_id: Option<DisplayId>,
) -> anyhow::Result<Option<DisplayId>> {
    #[cfg(all(any(target_os = "linux", target_os = "freebsd"), feature = "wayland"))]
    if matches!(kind, WindowKind::LayerShell(_)) {
        let live = target_display_id.filter(|id| cx.find_display(*id).is_some());
        anyhow::ensure!(
            requested_display.is_none() || live.is_some(),
            "requested Wayland layer output is no longer available"
        );
        // A removed *inferred* display must not be forwarded as an explicit
        // native target. If no primary display exists, leave the choice unset.
        return Ok(live);
    }
    #[cfg(not(all(any(target_os = "linux", target_os = "freebsd"), feature = "wayland")))]
    let _ = (cx, kind, requested_display);
    Ok(target_display_id)
}

#[cfg(all(
    test,
    any(target_os = "linux", target_os = "freebsd"),
    feature = "wayland"
))]
mod tests {
    use std::{cell::Cell, rc::Rc};

    use super::resolve;
    use crate::{
        AppContext as _, Context, DisplayId, Empty, IntoElement, Render, TestAppContext, Window,
        WindowKind, WindowOptions,
    };

    struct EmptyView;

    impl Render for EmptyView {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            Empty
        }
    }

    #[gpui::test]
    fn removed_inferred_output_is_not_mistaken_for_an_explicit_one(cx: &mut TestAppContext) {
        let first = DisplayId::new(1);
        let removed = DisplayId::new(2);
        let layer = WindowKind::LayerShell(Default::default());
        cx.read(|cx| {
            assert!(cx.find_display(first).is_some());
            assert!(cx.find_display(removed).is_none());
            assert_eq!(resolve(cx, &layer, None, Some(removed)).unwrap(), None);
            assert_eq!(resolve(cx, &layer, None, Some(first)).unwrap(), Some(first));
            assert_eq!(resolve(cx, &layer, None, None).unwrap(), None);
            assert_eq!(
                resolve(cx, &WindowKind::Normal, Some(removed), Some(removed)).unwrap(),
                Some(removed)
            );
        });
    }

    #[gpui::test]
    async fn layer_shell_rejects_removed_explicit_output_without_using_its_sibling(
        cx: &mut TestAppContext,
    ) {
        let first = DisplayId::new(1);
        let second = DisplayId::new(2);
        cx.test_platform().connect_display(second, None);
        assert!(
            cx.read(|cx| cx.find_display(first).is_some() && cx.find_display(second).is_some())
        );
        let built = Rc::new(Cell::new(0));
        let open = |cx: &mut TestAppContext, display_id| {
            let built = built.clone();
            cx.update(|cx| {
                cx.open_window(
                    WindowOptions {
                        display_id,
                        kind: WindowKind::LayerShell(Default::default()),
                        ..Default::default()
                    },
                    move |_, cx| {
                        built.set(built.get() + 1);
                        cx.new(|_| EmptyView)
                    },
                )
            })
        };
        assert!(open(cx, Some(second)).await.is_ok());
        assert_eq!(built.get(), 1);
        cx.simulate_display_removed(second);
        assert!(
            cx.read(|cx| cx.find_display(first).is_some() && cx.find_display(second).is_none())
        );
        let error = open(cx, Some(second))
            .await
            .expect_err("removed explicit output must fail");
        assert!(error.to_string().contains("requested Wayland layer output"));
        assert_eq!(built.get(), 1, "the failed request must not build a window");
        assert!(open(cx, None).await.is_ok());
        assert!(open(cx, Some(first)).await.is_ok());
        assert_eq!(built.get(), 3);
    }
}
