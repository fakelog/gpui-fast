#![cfg(any(target_os = "linux", target_os = "freebsd"))]
mod fast;
mod linux;

pub use linux::{current_platform, linux_platform};

#[cfg(feature = "wayland")]
pub use fast::wayland_toplevel_extensions::{attach_wayland_toplevel_extension, note_wayland_toplevel_activation, WaylandToplevelExtension};
