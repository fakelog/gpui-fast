//! Probe for a private Sway instance; never reconfigure a user's session.
use std::{path::Path, process::Command};

use anyhow::{Context as _, Result, ensure};
use gpui::{
    AsyncApp, EmptyView, WaylandOutput, WaylandOutputRevision, WaylandOutputSnapshot, WindowKind,
    WindowOptions, layer_shell::*,
};

fn layer(label: &str) -> WindowKind {
    WindowKind::LayerShell(LayerShellOptions {
        namespace: format!("gpui-output-{label}"),
        anchor: Anchor::LEFT | Anchor::TOP,
        ..Default::default()
    })
}

fn lookup<'a>(snapshot: &'a WaylandOutputSnapshot, name: &str) -> Result<&'a WaylandOutput> {
    let mut matches = snapshot.outputs.iter().filter(|o| o.name == name);
    let output = matches.next().context("missing named output")?;
    ensure!(matches.next().is_none(), "ambiguous output {name}");
    Ok(output)
}

// Synchronous deliberately: the GPUI event loop must NOT process the hotplug
// until the caller requests the barrier. Executed only against the test socket.
fn fixture(step: &str, first: &str, second: Option<&str>) -> Result<String> {
    let script =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../script/tests/headless_output_fixture.py");
    let run = Command::new(script)
        .args([step, first])
        .args(second)
        .output()?;
    ensure!(
        run.status.success(),
        "fixture: {step}: {}",
        String::from_utf8_lossy(&run.stderr)
    );
    Ok(String::from_utf8(run.stdout)?.trim().to_owned())
}

async fn rejected(
    cx: &mut AsyncApp,
    label: &str,
    output: &WaylandOutput,
    revision: &WaylandOutputRevision,
) -> Result<()> {
    eprintln!("GPUI-OUTPUT reject-begin {label}");
    let opened = cx
        .update(|cx| {
            cx.open_layer_window_on_output(
                WindowOptions {
                    kind: layer(label),
                    ..Default::default()
                },
                output.target.clone(),
                revision.clone(),
                |_, _| -> gpui::Entity<EmptyView> {
                    panic!("stale target reached the view builder")
                },
            )
        })
        .await;
    ensure!(opened.is_err(), "retired target accepted");
    eprintln!("GPUI-OUTPUT reject-end {label}");
    Ok(())
}

async fn show(
    cx: &mut AsyncApp,
    label: &str,
    output: &WaylandOutput,
    revision: &WaylandOutputRevision,
) -> Result<()> {
    eprintln!(
        "GPUI-OUTPUT target {label} {} {}",
        output.name,
        u64::from(output.display_id)
    );
    let (window, _) =
        super::probe::visible(cx, layer(label), 0x113366, Some((output, revision))).await?;
    window.update(cx, |_, w, _| w.remove_window())?;
    Ok(())
}

pub(super) async fn verify(cx: &mut AsyncApp) -> Result<()> {
    let first = cx.update(|cx| cx.wayland_output_barrier()).await?;
    ensure!(
        first.outputs.len() == 1,
        "fixture did not start with one output"
    );
    let a = &first.outputs[0];

    eprintln!("GPUI-OUTPUT late-begin");
    let second_name = fixture("add", &a.name, None)?;
    let pair = cx.update(|cx| cx.wayland_output_barrier()).await?;
    eprintln!("GPUI-OUTPUT late-end");
    ensure!(pair.outputs.len() == 2, "new output missing after barrier");
    let first_again = lookup(&pair, &a.name)?;
    let b = lookup(&pair, &second_name)?;
    ensure!(a.target == first_again.target && a.target != b.target);
    // The original output is still live, but its old snapshot must not create a role.
    ensure!(!first.revision.is_current() && a.target.is_live());
    rejected(cx, "old-revision", a, &first.revision).await?;
    show(cx, "first", first_again, &pair.revision).await?;
    show(cx, "second", b, &pair.revision).await?;

    fixture("remove", &a.name, Some(&second_name))?;
    let removed = cx.update(|cx| cx.wayland_output_barrier()).await?;
    ensure!(removed.outputs.len() == 1 && lookup(&removed, &a.name)?.target == a.target);
    ensure!(!b.target.is_live());
    rejected(cx, "removed", b, &removed.revision).await?;

    fixture("restore", &a.name, Some(&second_name))?;
    let restored = cx.update(|cx| cx.wayland_output_barrier()).await?;
    let replacement = lookup(&restored, &second_name)?;
    ensure!(restored.outputs.len() == 2 && b.target != replacement.target);
    // Pass the NEW revision, not the old one: it must be the old output
    // incarnation itself that is rejected, even if its name is back.
    rejected(cx, "reused", b, &restored.revision).await?;
    show(cx, "replacement", replacement, &restored.revision).await?;

    for kind in [layer("auto"), WindowKind::Normal] {
        let (window, _) = super::probe::visible(cx, kind, 0x442200, None).await?;
        window.update(cx, |_, w, _| w.remove_window())?;
    }
    eprintln!("GPUI-OUTPUT finished");
    Ok(())
}
