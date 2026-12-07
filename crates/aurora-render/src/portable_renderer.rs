//! Browser-only resource owner for the portable post pass.
//!
//! This is not a scene renderer: no scene submission or presentation is
//! exposed until the remaining frame graph has its own validated wiring.

use crate::portable_post::{self, PortablePost, PortablePostTargets};

#[allow(dead_code)] // Kept separate from native startup until the frame graph exists.
pub(crate) struct PortableRenderer<'window> {
    surface: wgpu::Surface<'window>,
    device: wgpu::Device,
    _queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,
    sampler: wgpu::Sampler,
    uniform: wgpu::Buffer,
    post: PortablePost,
    // None after a failed surface reconfiguration: never use mismatched targets.
    targets: Option<PortablePostTargets>,
}

#[allow(dead_code)]
impl<'window> PortableRenderer<'window> {
    /// The caller supplies the device and post inputs belonging to this surface.
    /// This does not bypass the native renderer's device guard.
    pub(crate) async fn new(
        surface: wgpu::Surface<'window>,
        device: wgpu::Device,
        queue: wgpu::Queue,
        config: wgpu::SurfaceConfiguration,
        sampler: wgpu::Sampler,
        uniform: wgpu::Buffer,
    ) -> Result<Self, String> {
        let (post, targets) = portable_post::create_with_targets(
            &device, config.format, config.width, config.height, &sampler, &uniform,
        )
        .await?;
        configure(&surface, &device, &config).await?;
        Ok(Self {
            surface,
            device,
            _queue: queue,
            config,
            sampler,
            uniform,
            post,
            targets: Some(targets),
        })
    }

    /// Allocate first, then configure. Invalid sizes or allocation failures
    /// retain the old resources; a failed configuration disables all targets.
    pub(crate) async fn resize(&mut self, width: u32, height: u32) -> Result<(), String> {
        let targets = self.post.targets(&self.device, width, height, &self.sampler, &self.uniform).await?;
        let mut config = self.config.clone();
        config.width = width;
        config.height = height;
        install_after_configure(&mut self.targets, targets, configure(&self.surface, &self.device, &config).await)?;
        self.config = config;
        Ok(())
    }
}

fn install_after_configure<T>(current: &mut Option<T>, replacement: T, configured: Result<(), String>) -> Result<(), String> {
    match configured {
        Ok(()) => {
            *current = Some(replacement);
            Ok(())
        }
        Err(error) => {
            *current = None;
            Err(error)
        }
    }
}

async fn configure(
    surface: &wgpu::Surface<'_>,
    device: &wgpu::Device,
    config: &wgpu::SurfaceConfiguration,
) -> Result<(), String> {
    let oom = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
    let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
    surface.configure(device, config);
    let invalid = validation.pop().await;
    let out_of_memory = oom.pop().await;
    if let Some(error) = invalid.or(out_of_memory) {
        return Err(error.to_string());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::install_after_configure;

    #[test]
    fn configuration_failure_discards_both_old_and_new_targets() {
        let mut current = Some(1);
        assert!(install_after_configure(&mut current, 2, Err("invalid surface".into())).is_err());
        assert_eq!(current, None);
        assert!(install_after_configure(&mut current, 3, Ok(())).is_ok());
        assert_eq!(current, Some(3));
    }
}
