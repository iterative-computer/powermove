//! Shots are made on one thread while another draws, on the same device.
#![cfg(target_os = "macos")]
use std::sync::mpsc;
use std::time::Duration;

fn device() -> Option<(wgpu::Device, wgpu::Queue)> {
    let gpu = pm_gpu::Gpu::new("queue locks").ok()?;
    gpu.device
        .features()
        .contains(wgpu::Features::EXPERIMENTAL_RAY_QUERY)
        .then(|| (gpu.device.clone(), gpu.queue.clone()))
}

/// wgpu-core locks its queue in opposite orders for the two (POWERMOVE.md in
/// third_party/wgpu).
#[test]
fn compacting_beside_submissions_does_not_wait_forever() {
    let Some((device, queue)) = device() else { return };
    let (done, finished) = mpsc::channel();
    let (submit_device, submit_queue, submitted) = (device.clone(), queue.clone(), done.clone());
    std::thread::spawn(move || {
        let buffer = submit_device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: 256,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        for n in 0..4000 {
            submit_queue.write_buffer(&buffer, 0, &[n as u8; 256]);
            let encoder = submit_device.create_command_encoder(&Default::default());
            submit_queue.submit([encoder.finish()]);
            // This submits what is pending, too.
            submit_queue.on_submitted_work_done(|| {});
            if n % 100 == 0 {
                submit_queue.write_buffer(&buffer, 0, &[1; 256]);
                buffer.slice(..).map_async(wgpu::MapMode::Read, |_| {});
                submit_device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
                buffer.unmap();
            }
        }
        submitted.send(()).unwrap();
    });
    std::thread::spawn(move || {
        let corners: Vec<f32> = (0..64 * 9).map(|i| ((i * 7919) % 101) as f32).collect();
        let vertices = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: 4 * corners.len() as u64,
            usage: wgpu::BufferUsages::BLAS_INPUT | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(&vertices, 0, bytemuck::cast_slice(&corners));
        let size = wgpu::BlasTriangleGeometrySizeDescriptor {
            vertex_format: wgpu::VertexFormat::Float32x3,
            vertex_count: corners.len() as u32 / 3,
            index_format: None,
            index_count: None,
            flags: wgpu::AccelerationStructureGeometryFlags::OPAQUE,
        };
        for _ in 0..400 {
            let blas = device.create_blas(
                &wgpu::CreateBlasDescriptor {
                    label: None,
                    flags: wgpu::AccelerationStructureFlags::ALLOW_COMPACTION,
                    update_mode: wgpu::AccelerationStructureUpdateMode::Build,
                },
                wgpu::BlasGeometrySizeDescriptors::Triangles { descriptors: vec![size.clone()] },
            );
            let mut encoder = device.create_command_encoder(&Default::default());
            encoder.build_acceleration_structures(
                [&wgpu::BlasBuildEntry {
                    blas: &blas,
                    geometry: wgpu::BlasGeometries::TriangleGeometries(vec![wgpu::BlasTriangleGeometry {
                        size: &size,
                        vertex_buffer: &vertices,
                        first_vertex: 0,
                        vertex_stride: 12,
                        index_buffer: None,
                        first_index: None,
                        transform_buffer: None,
                        transform_buffer_offset: None,
                    }]),
                }],
                std::iter::empty::<&wgpu::Tlas>(),
            );
            queue.submit([encoder.finish()]);
            blas.prepare_compaction_async(|_| {});
            device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
            assert!(blas.ready_for_compaction());
            queue.compact_blas(&blas);
            queue.submit([]);
        }
        done.send(()).unwrap();
    });
    for _ in 0..2 {
        finished.recv_timeout(Duration::from_secs(20)).expect("the two threads wait for each other");
    }
}
