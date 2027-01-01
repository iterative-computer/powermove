//! Pictures shared between two devices, let go in every order. Made to run
//! under a memory checker too: nothing here leaves a device behind.
#![cfg(target_os = "linux")]

use pm_gpu::{
    Gpu,
    share::{OpenedPicture, SharedPicture},
};
use pm_protocol::common::Size;

const FORMATS: [wgpu::TextureFormat; 2] =
    [wgpu::TextureFormat::Rgba8Unorm, wgpu::TextureFormat::Rgba16Float];

fn wait(gpu: &Gpu) {
    gpu.device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
}
/// A picture all of `red`, drawn.
fn drawn(gpu: &Gpu, size: Size, format: wgpu::TextureFormat, red: f64) -> SharedPicture {
    let picture = SharedPicture::create(&gpu.device, size, format).unwrap();
    draw(gpu, &picture, red);
    picture
}
fn draw(gpu: &Gpu, picture: &SharedPicture, red: f64) {
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: &picture.view,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Clear(wgpu::Color { r: red, g: 0., b: 1., a: 1. }),
                store: wgpu::StoreOp::Store,
            },
        })],
        ..Default::default()
    });
    picture.ready(&mut encoder);
    gpu.queue.submit([encoder.finish()]);
    wait(gpu);
}
/// The last pixel of `texture`, read on `gpu`.
fn corner(gpu: &Gpu, texture: &wgpu::Texture) -> Vec<u8> {
    let bytes = texture.format().block_copy_size(None).unwrap();
    let buffer = gpu.device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: 256,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            origin: wgpu::Origin3d { x: texture.width() - 1, y: texture.height() - 1, z: 0 },
            ..texture.as_image_copy()
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(256),
                rows_per_image: None,
            },
        },
        wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
    );
    gpu.queue.submit([encoder.finish()]);
    buffer.slice(..).map_async(wgpu::MapMode::Read, |mapped| mapped.unwrap());
    wait(gpu);
    buffer.slice(..u64::from(bytes)).get_mapped_range().unwrap().to_vec()
}
fn red(format: wgpu::TextureFormat, pixel: &[u8]) -> f64 {
    match format {
        wgpu::TextureFormat::Rgba8Unorm => f64::from(pixel[0]) / 255.,
        // One, a half and nothing are all a half float holds here.
        _ => match u16::from_le_bytes([pixel[0], pixel[1]]) {
            0x3c00 => 1.,
            0x3800 => 0.5,
            0 => 0.,
            other => panic!("{other:#x}"),
        },
    }
}

#[test]
fn the_other_device_sees_each_picture_whole_and_drawn_again() {
    let (from, to) = (Gpu::new("from").unwrap(), Gpu::new("to").unwrap());
    for format in FORMATS {
        for (width, height) in [(1, 1), (3, 7), (641, 359), (1920, 1080)] {
            let picture = drawn(&from, Size::new(width, height), format, 1.);
            let opened = picture.open(&to.device).unwrap();
            for shade in [1., 0., 1.] {
                draw(&from, &picture, shade);
                let lent = opened.lend(());
                assert_eq!(red(format, &corner(&to, &lent)), shade, "{format:?} {width}x{height}");
            }
        }
    }
}

/// The picture, its opening, a loan of it and both devices, each let go
/// before and after every other, with the loan just used.
#[test]
fn they_are_let_go_in_any_order() {
    enum Held {
        Picture(#[allow(dead_code)] SharedPicture),
        Opened(#[allow(dead_code)] OpenedPicture),
        Lent(#[allow(dead_code)] wgpu::Texture),
        Device(#[allow(dead_code)] Gpu),
    }
    for turn in 0..5 {
        for backwards in [false, true] {
            let (from, to) = (Gpu::new("from").unwrap(), Gpu::new("to").unwrap());
            let picture = drawn(&from, Size::new(640, 360), FORMATS[turn % 2], 1.);
            let opened = picture.open(&to.device).unwrap();
            let gone = std::sync::Arc::new(());
            let lent = opened.lend(gone.clone());
            corner(&to, &lent);
            let mut held = vec![
                Held::Picture(picture),
                Held::Opened(opened),
                Held::Lent(lent),
                Held::Device(from),
                Held::Device(to),
            ];
            held.rotate_left(turn);
            if backwards {
                held.reverse();
            }
            held.into_iter().for_each(drop);
            assert_eq!(std::sync::Arc::strong_count(&gone), 1, "the loan came back");
        }
    }
}

/// As the viewer does it: one thread draws and hands over, the other samples
/// and lets go, and a picture is drawn again once its loan is back.
#[test]
fn loans_come_back_while_the_other_thread_draws() {
    let (from, to) = (Gpu::new("from").unwrap(), Gpu::new("to").unwrap());
    let (give, take) = std::sync::mpsc::sync_channel::<(wgpu::Texture, f64)>(2);
    let format = wgpu::TextureFormat::Rgba8Unorm;
    std::thread::scope(|threads| {
        let to = &to;
        threads.spawn(move || {
            for (lent, shade) in take {
                assert_eq!(red(format, &corner(to, &lent)), shade);
            }
        });
        let mut pool = Vec::new();
        for frame in 0..60 {
            let size = Size::new(320 + frame / 20 * 64, 180);
            let free = pool.iter().position(|(picture, _, loan): &(SharedPicture, _, _)| {
                picture.size == size && std::sync::Arc::strong_count(loan) == 1
            });
            let at = free.unwrap_or_else(|| {
                let picture = drawn(&from, size, format, 0.);
                let opened = picture.open(&to.device).unwrap();
                pool.push((picture, opened, std::sync::Arc::new(())));
                pool.len() - 1
            });
            let (picture, opened, loan) = &pool[at];
            let shade = f64::from(frame % 2);
            draw(&from, picture, shade);
            give.send((opened.lend(loan.clone()), shade)).unwrap();
        }
        drop(give);
    });
}
