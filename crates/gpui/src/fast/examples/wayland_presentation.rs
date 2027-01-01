//! Run via `script/test-wayland-presentation` against a real headless compositor.
#[cfg(all(target_os = "linux", feature = "wayland"))]
#[path = "wayland_output_target.rs"]
mod output_target;

#[cfg(all(target_os = "linux", feature = "wayland"))]
mod probe {
    use anyhow::{Context as _, Result, bail, ensure};
    use futures::{StreamExt as _, channel::mpsc};
    use gpui::{
        AsyncApp, Bounds, Context, FramePresentation, FramePresentationOutcome, QuitMode, Window,
        WindowBounds, WindowHandle, WindowKind, WindowOptions, div, layer_shell::*, point,
        prelude::*, px, rgb, size,
    };

    pub(super) struct Tile {
        reports: mpsc::UnboundedSender<(FramePresentation, FramePresentation)>,
        revision: u32,
    }

    impl Render for Tile {
        fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            if !self.reports.is_closed() {
                let first = window
                    .frame_presentation()
                    .expect("wp_presentation required");
                let late = window.frame_presentation().expect("same frame");
                assert_eq!(first.surface(), late.surface());
                let _ = self.reports.unbounded_send((first, late));
            }
            div().size_full().bg(rgb(self.revision))
        }
    }

    pub(super) async fn visible(
        cx: &mut AsyncApp,
        kind: WindowKind,
        revision: u32,
        target: Option<(&gpui::WaylandOutput, &gpui::WaylandOutputRevision)>,
    ) -> Result<(WindowHandle<Tile>, FramePresentation)> {
        let (reports, mut frames) = mpsc::unbounded();
        let options = WindowOptions {
            kind,
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                point(px(0.), px(0.)),
                size(px(96.), px(96.)),
            ))),
            ..Default::default()
        };
        let build =
            move |_: &mut Window, cx: &mut gpui::App| cx.new(|_| Tile { reports, revision });
        let handle = match target {
            Some((output, revision)) => {
                cx.update(|cx| {
                    cx.open_layer_window_on_output(
                        options,
                        output.target.clone(),
                        revision.clone(),
                        build,
                    )
                })
                .await?
            }
            None => cx.open_window(options, build).await?,
        };

        // Configure can supersede an initial frame. Each retry changes the scene
        // and registers its own receipt, never transferring the previous receipt.
        for _ in 0..8 {
            let (first, late) = frames.next().await.context("surface closed during draw")?;
            match first.await {
                FramePresentationOutcome::Presented { output } => {
                    ensure!(
                        handle
                            .update(cx, |_, w, _| w.presentation_surface())?
                            .as_ref()
                            == Some(late.surface()),
                        "feedback from another surface"
                    );
                    if let Some((expected, revision)) = target {
                        ensure!(
                            expected.target.is_live() && revision.is_current(),
                            "output changed before receipt"
                        );
                        ensure!(
                            output == Some(expected.display_id),
                            "frame presented on {output:?}, expected {:?}",
                            expected.display_id
                        );
                    }
                    eprintln!("GPUI-PRESENTED (output={output:?})");
                    return Ok((handle, late));
                }
                FramePresentationOutcome::Cancelled | FramePresentationOutcome::Discarded => {
                    handle.update(cx, |tile, _, cx| {
                        tile.revision ^= 0xffffff;
                        cx.notify();
                    })?;
                }
                other => bail!("presentation unavailable: {other:?}"),
            }
        }
        bail!("no presented frame in eight attempts")
    }

    async fn verify(cx: &mut AsyncApp, kind: WindowKind) -> Result<()> {
        let (old, previously_presented) = visible(cx, kind.clone(), 0x442200, None).await?;
        old.update(cx, |_, window, _| window.remove_window())?;
        let (_, current) = visible(cx, kind, 0x113366, None).await?;
        ensure!(
            previously_presented.surface() != current.surface(),
            "reused surface identity"
        );
        // Though another observer already saw Presented for the old scene, a
        // consumer resuming after replacement must not use that as current evidence.
        ensure!(
            previously_presented.await == FramePresentationOutcome::Cancelled,
            "a retired surface still acknowledged content"
        );
        Ok(())
    }

    pub fn run() {
        let mode = std::env::args().nth(1);
        let kind = match mode.as_deref() {
            Some("xdg" | "output-target") => WindowKind::Normal,
            Some("layer") => WindowKind::LayerShell(LayerShellOptions {
                namespace: "gpui-presentation-probe".into(),
                anchor: Anchor::LEFT | Anchor::TOP,
                ..Default::default()
            }),
            _ => panic!("expected xdg, layer or output-target"),
        };
        let passed = std::rc::Rc::new(std::cell::Cell::new(false));
        let result = passed.clone();
        gpui_platform::application()
            .with_quit_mode(QuitMode::Explicit)
            .run(move |cx| {
                cx.spawn(async move |cx| {
                    let check = if mode.as_deref() == Some("output-target") {
                        super::output_target::verify(cx).await
                    } else {
                        verify(cx, kind).await
                    };
                    match check {
                        Ok(()) => result.set(true),
                        Err(error) => eprintln!("presentation probe: {error:#}"),
                    }
                    cx.update(|cx| cx.quit());
                })
                .detach();
            });
        assert!(passed.get(), "real Wayland presentation probe did not pass");
    }
}

fn main() {
    #[cfg(all(target_os = "linux", feature = "wayland"))]
    probe::run();
    #[cfg(not(all(target_os = "linux", feature = "wayland")))]
    panic!("requires Linux with the wayland feature");
}
