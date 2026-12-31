use crate::wgpu_renderer::{RendererState, WgpuRenderer};
use gpui::Scene;

impl WgpuRenderer {
    pub fn draw(&mut self, scene: &Scene) -> bool {
        self.draw_fast(scene, || {})
    }

    /// On a Wayland surface, Vulkan WSI issues the buffer commit during the
    /// present call. Do not assume that ordering for an unverified backend.
    pub fn supports_wayland_presentation_feedback(&self) -> bool {
        matches!(&self.state, RendererState::Ready { core, .. } if core.adapter_info.backend == wgpu::Backend::Vulkan)
    }

    /// Run `before_present` after a frame is rendered and immediately before the
    /// WSI present call, so callers can queue double-buffered Wayland state.
    /// Neither the hook nor a `true` return confirms compositor presentation.
    pub fn draw_with_before_present(
        &mut self,
        scene: &Scene,
        before_present: impl FnOnce(),
    ) -> bool {
        self.draw_fast(scene, before_present)
    }
}

pub(crate) fn present(
    queue: &wgpu::Queue,
    frame: wgpu::SurfaceTexture,
    before_present: impl FnOnce(),
) {
    before_present();
    queue.present(frame);
}
