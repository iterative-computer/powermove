//! Decoded planes copied into textures, where the graphics card does not
//! share the decoder's memory.

use super::{Result, texture_format};
use pm_media::frame::DecodedFrame;

pub(super) struct Planes {
    queue: wgpu::Queue,
}

impl Planes {
    pub(super) fn new(_: &wgpu::Device, queue: &wgpu::Queue) -> Result<Planes> {
        Ok(Planes { queue: queue.clone() })
    }

    pub(super) fn flush(&self) {}

    /// One texture per plane; never the decoder's own memory.
    pub(super) fn import(
        &self,
        device: &wgpu::Device,
        frame: &DecodedFrame,
    ) -> Result<(Vec<wgpu::Texture>, bool)> {
        let textures = frame.with_planes(|planes| {
            planes
                .iter()
                .map(|plane| {
                    let size = wgpu::Extent3d {
                        width: plane.desc.width as u32,
                        height: plane.desc.height as u32,
                        depth_or_array_layers: 1,
                    };
                    let texture = device.create_texture(&wgpu::TextureDescriptor {
                        label: Some("decoded plane"),
                        size,
                        mip_level_count: 1,
                        sample_count: 1,
                        dimension: wgpu::TextureDimension::D2,
                        format: texture_format(plane.desc.format),
                        usage: wgpu::TextureUsages::TEXTURE_BINDING
                            | wgpu::TextureUsages::COPY_DST,
                        view_formats: &[],
                    });
                    let row = plane.desc.width * plane.desc.format.bytes();
                    let len = plane.stride * (plane.desc.height - 1) + row;
                    // SAFETY: the plane holds `height` rows, `stride` apart.
                    let bytes = unsafe { std::slice::from_raw_parts(plane.ptr, len) };
                    self.queue.write_texture(
                        texture.as_image_copy(),
                        bytes,
                        wgpu::TexelCopyBufferLayout {
                            offset: 0,
                            bytes_per_row: Some(plane.stride as u32),
                            rows_per_image: None,
                        },
                        size,
                    );
                    texture
                })
                .collect()
        })?;
        Ok((textures, false))
    }
}
