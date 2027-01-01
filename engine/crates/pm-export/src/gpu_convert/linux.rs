//! FFmpeg takes the same two planes in host memory. Each frame in flight
//! has its own render targets and a single, row-aligned staging buffer.

use super::*;
use crate::convert::Plane;
use pm_gpu::target::Target;

pub(super) struct Compact {
    planes: Vec<Target>,
    staging: wgpu::Buffer,
    stride: u32,
}

impl Compact {
    fn new(device: &wgpu::Device, job: &GpuConvertJob) -> Self {
        let planes = gpu_planes(job.format, job.width, job.height)
            .expect("checked 4:2:0 format")
            .into_iter()
            .map(|p| {
                Target::new(
                    device,
                    "export plane",
                    p.width,
                    p.height,
                    p.format,
                    wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::RENDER_ATTACHMENT,
                )
            })
            .collect();
        // Both planes take the same number of bytes per row.
        let stride = align_copy_bpr(
            job.width
                * if job.format == InputFormat::X420 {
                    2
                } else {
                    1
                },
        );
        let staging = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("export 4:2:0 readback"),
            size: u64::from(stride) * u64::from(job.height) * 3 / 2,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        Self {
            planes,
            staging,
            stride,
        }
    }

    fn copy(&self, encoder: &mut wgpu::CommandEncoder) {
        let mut offset = 0;
        for plane in &self.planes {
            encoder.copy_texture_to_buffer(
                plane.texture.as_image_copy(),
                wgpu::TexelCopyBufferInfo {
                    buffer: &self.staging,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset,
                        bytes_per_row: Some(self.stride),
                        rows_per_image: None,
                    },
                },
                plane.texture.size(),
            );
            offset += u64::from(self.stride) * u64::from(plane.height());
        }
    }
}

impl GpuConverter {
    pub fn submit_compact(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        slot: usize,
        src: &wgpu::TextureView,
        job: &GpuConvertJob,
        preview_edge: Option<u32>,
    ) -> Result<SubmittedGpuConvert, Error> {
        if !matches!(job.format, InputFormat::V420 | InputFormat::X420)
            || job.width == 0
            || job.height == 0
            || job.width % 2 != 0
            || job.height % 2 != 0
        {
            return Err(Error::InvalidFrame(
                "GPU 4:2:0 needs an even picture size".into(),
            ));
        }
        let old = &mut self.compact[slot];
        if old.as_ref().is_none_or(|c| {
            let y = &c.planes[0].texture;
            y.width() != job.width
                || y.height() != job.height
                || (y.format() == wgpu::TextureFormat::R16Uint) != (job.format == InputFormat::X420)
        }) {
            *old = Some(Compact::new(device, job));
        }
        let compact = self.compact[slot].as_ref().unwrap();
        let views = [&compact.planes[0].view, &compact.planes[1].view];
        let mut encoder = device.create_command_encoder(&Default::default());
        self.record_convert_passes(device, queue, &mut encoder, slot, src, job, &views)?;
        compact.copy(&mut encoder);
        self.submit_conversion(device, queue, encoder, slot, src, job, preview_edge, || {})
    }

    pub fn finish_compact(
        &self,
        device: &wgpu::Device,
        sub: &SubmittedGpuConvert,
        light: Option<FrameLight>,
    ) -> Result<EncoderInput, Error> {
        let c = self.compact[sub.slot]
            .as_ref()
            .expect("submitted compact frame");
        let (w, h, stride) = (sub.width as usize, sub.height as usize, c.stride as usize);
        Self::mapped(device, &c.staging, c.staging.size(), |bytes| {
            let plane = |bytes: &[u8]| {
                let rows = bytes.len() / stride;
                let data = if sub.format == InputFormat::X420 {
                    let mut samples = Vec::with_capacity(rows * w);
                    for row in bytes.chunks_exact(stride) {
                        samples.extend(
                            row[..2 * w]
                                .chunks_exact(2)
                                .map(|s| u16::from_le_bytes([s[0], s[1]])),
                        );
                    }
                    PlaneData::U16(samples)
                } else if w == stride {
                    PlaneData::U8(bytes.to_vec())
                } else {
                    let mut samples = Vec::with_capacity(rows * w);
                    for row in bytes.chunks_exact(stride) {
                        samples.extend_from_slice(&row[..w]);
                    }
                    PlaneData::U8(samples)
                };
                Plane {
                    data,
                    row_samples: w,
                    rows,
                }
            };
            let (y, uv) = bytes.split_at(stride * h);
            EncoderInput {
                width: sub.width,
                height: sub.height,
                format: sub.format,
                planes: vec![plane(y), plane(uv)],
                light,
            }
        })
    }
}
