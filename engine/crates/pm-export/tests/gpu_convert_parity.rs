//! Exhaustive CPU-vs-GPU encoder-input parity harness (Wave 1a compact readback
//! & Wave 1b zero-copy IOSurface `CVPixelBuffer` output).

#![cfg(any(target_os = "macos", target_os = "linux"))]

use std::sync::atomic::Ordering;

use pm_export::convert::{Chroma, PlaneData};
#[cfg(target_os = "macos")]
use pm_export::convert::{ConvertParams, WorkingFrame, convert_tagged};
use pm_export::gpu_convert::{GpuConvertJob, GpuConverter};
#[cfg(target_os = "macos")]
use pm_export::mac::pixbuf::PoolHandle;
use pm_export::{AlphaOutput, ColorTags, InputFormat, WorkingEncoding};

fn upload_rgba32f(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    w: u32,
    h: u32,
    rgba: &[f32],
) -> (wgpu::Texture, wgpu::TextureView) {
    let tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("parity src"),
        size: wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba32Float,
        usage: wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_DST
            | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let bytes: Vec<u8> = rgba.iter().flat_map(|v| v.to_ne_bytes()).collect();
    queue.write_texture(
        tex.as_image_copy(),
        &bytes,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(w * 16),
            rows_per_image: Some(h),
        },
        wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
    );
    let view = tex.create_view(&wgpu::TextureViewDescriptor::default());
    (tex, view)
}

fn max_diff(a: &pm_export::EncoderInput, b: &pm_export::EncoderInput) -> (u32, usize, usize) {
    assert_eq!(a.format, b.format);
    assert_eq!(a.width, b.width);
    assert_eq!(a.height, b.height);
    assert_eq!(a.planes.len(), b.planes.len());
    let shift = if a.format == InputFormat::X420 { 6 } else { 0 };
    let mut worst = 0u32;
    let mut diffs = 0usize;
    let mut total = 0usize;
    for (pa, pb) in a.planes.iter().zip(&b.planes) {
        match (&pa.data, &pb.data) {
            (PlaneData::U8(va), PlaneData::U8(vb)) => {
                assert_eq!(va.len(), vb.len());
                for (&x, &y) in va.iter().zip(vb) {
                    let d = u32::from(x.abs_diff(y));
                    worst = worst.max(d);
                    if d > 0 {
                        diffs += 1;
                    }
                    total += 1;
                }
            }
            (PlaneData::U16(va), PlaneData::U16(vb)) => {
                assert_eq!(va.len(), vb.len());
                for (&x, &y) in va.iter().zip(vb) {
                    let d = u32::from(x >> shift).abs_diff(u32::from(y >> shift));
                    worst = worst.max(d);
                    if d > 0 {
                        diffs += 1;
                    }
                    total += 1;
                }
            }
            _ => panic!("mismatched plane data variants"),
        }
    }
    (worst, diffs, total)
}

fn wait_done(device: &wgpu::Device, done: &std::sync::atomic::AtomicBool) {
    while !done.load(Ordering::Acquire) {
        let _ = device.poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: Some(std::time::Duration::from_millis(1)),
        });
    }
}

/// Each channel's frame-wide mean absolute difference (normalized samples),
/// and the worst mean absolute alpha difference over 16 × 16 tiles: a
/// frame-wide mean hides alpha lost over a small part of the picture.
#[cfg(target_os = "macos")]
fn decoded_difference(a: &pm_export::EncoderInput, b: &pm_export::EncoderInput) -> (f64, f64) {
    const TILE: usize = 16;
    let (w, h) = (a.width as usize, a.height as usize);
    let mut sum = 0.0f64;
    let mut worst_tile = 0.0f64;
    for ty in (0..h).step_by(TILE) {
        for tx in (0..w).step_by(TILE) {
            let (mut alpha, mut count) = (0.0f64, 0usize);
            for y in ty..(ty + TILE).min(h) {
                for x in tx..(tx + TILE).min(w) {
                    let p = pm_export::convert::sample_ycbcra(a, x, y);
                    let q = pm_export::convert::sample_ycbcra(b, x, y);
                    for k in 0..4 {
                        sum += (p[k] - q[k]).abs();
                    }
                    alpha += (p[3] - q[3]).abs();
                    count += 1;
                }
            }
            worst_tile = worst_tile.max(alpha / count as f64);
        }
    }
    (sum / (w * h * 4) as f64, worst_tile)
}

/// Decoded GPU and CPU frames may differ by codec noise, never by a tile
/// whose alpha moved this much on average.
#[cfg(target_os = "macos")]
const MAX_TILE_ALPHA_DIFF: f64 = 0.02;

#[cfg(target_os = "macos")]
#[test]
fn tile_alpha_check_catches_alpha_erased_over_two_percent_of_the_picture() {
    let (w, h) = (320u32, 180u32);
    let rgba: Vec<f32> = (0..w * h)
        .flat_map(|_| [0.4f32 * 0.65, 0.2 * 0.65, 0.3 * 0.65, 0.65])
        .collect();
    let convert = |rgba: &[f32]| {
        convert_tagged(
            &WorkingFrame {
                width: w,
                height: h,
                rgba,
            },
            InputFormat::Y416,
            &ConvertParams {
                working: WorkingEncoding::Standard,
                alpha: AlphaOutput::Straight,
                tags: ColorTags::Rec709QuickTime,
                dither: false,
                frame: 0,
            },
            ColorTags::Rec709QuickTime,
            Chroma::Filtered,
        )
        .unwrap()
    };
    let whole = convert(&rgba);
    // Alpha erased over a 32 × 36 block: 2% of the picture (`y416` holds
    // A, Y′, Cb, Cr per pixel).
    let mut erased = whole.clone();
    let PlaneData::U16(samples) = &mut erased.planes[0].data else {
        panic!("y416 is 16-bit")
    };
    for y in 0..36usize {
        for x in 0..32usize {
            samples[(y * w as usize + x) * 4] = 0;
        }
    }
    let (mean, worst_tile) = decoded_difference(&erased, &whole);
    // The frame-wide mean alone (the HEVC alpha cases' bound) accepts it ...
    assert!(mean <= 0.006, "mean {mean}");
    // ... the tile check does not.
    assert!(worst_tile > MAX_TILE_ALPHA_DIFF, "worst tile {worst_tile}");
}

#[cfg(target_os = "macos")]
#[test]
fn sdr_codable_cutoff_is_decided_by_the_cpu() {
    let gpu = pm_gpu::Gpu::new("codable cutoff").unwrap();
    let mut converter = GpuConverter::new(&gpu.device, &gpu.queue);
    let (width, height) = (32, 32);
    // Every 4:2:0 block is sited on a grey exactly at the 8-bit luma cutoff
    // (`convert.rs` `codable`: (1 - 16) / 219 - 2 / 219); the block's other
    // pixels are out of gamut, so the fit decision moves them by 15 codes.
    let edge = (-17.0_f64 / 219.0) as f32;
    let rgba = (0..height)
        .flat_map(|y| {
            (0..width).flat_map(move |x| {
                if x % 2 == 0 && y % 2 == 0 {
                    [edge, edge, edge, 1.0]
                } else {
                    [1.4, 0.15, -0.25, 1.0]
                }
            })
        })
        .collect::<Vec<_>>();
    let (texture, view) = upload_rgba32f(&gpu.device, &gpu.queue, width, height, &rgba);
    let job = GpuConvertJob {
        format: InputFormat::V420,
        width,
        height,
        working: WorkingEncoding::Standard,
        alpha: AlphaOutput::None,
        tags: ColorTags::Rec709QuickTime,
        chroma: Chroma::Filtered,
        dither: false,
        frame: 0,
    };
    let cpu = convert_tagged(
        &WorkingFrame {
            width,
            height,
            rgba: &rgba,
        },
        job.format,
        &ConvertParams {
            working: job.working,
            alpha: job.alpha,
            tags: job.tags,
            dither: job.dither,
            frame: job.frame,
        },
        job.tags,
        job.chroma,
    )
    .unwrap();
    let pool = PoolHandle::new(job.format, width, height).unwrap();
    assert!(converter.probe_iosurface(&gpu.device, &gpu.queue, &pool, job.format, width, height));
    let buffer = pool.buffer().unwrap();
    let submitted = converter
        .submit_iosurface(&gpu.device, &gpu.queue, 0, &view, &job, &buffer, None)
        .unwrap();
    wait_done(&gpu.device, &submitted.done);
    let written = buffer.read(job.format).unwrap();
    let PlaneData::U8(cpu_y) = &cpu.planes[0].data else {
        panic!("expected CPU luma")
    };
    let PlaneData::U8(gpu_y) = &written.planes[0].data else {
        panic!("expected GPU luma")
    };
    let center = (17 * width + 17) as usize;
    assert_eq!(cpu_y[center], 86);
    // The pass knows it could not decide like the CPU ...
    assert!(!converter.decided_exactly(&gpu.device, &submitted).unwrap());
    // ... so the export converts the frame on the CPU, from the same pixels.
    let redone =
        pm_export::gpu_convert::convert_on_cpu(&gpu.device, &gpu.queue, &texture, &job).unwrap();
    assert_eq!(redone, cpu);
    // Had the GPU's guess been encoded, the canary fails it (it no longer
    // excuses differences at the codable bounds).
    if gpu_y[center] != cpu_y[center] {
        let canary = pm_export::gpu_convert::verify_iosurface_canary(
            &gpu.device,
            &gpu.queue,
            &texture,
            &buffer,
            &job,
        );
        assert!(
            matches!(canary, Err(pm_export::Error::GpuCanary(_))),
            "the canary accepted luma {} for {}: {canary:?}",
            gpu_y[center],
            cpu_y[center]
        );
    }
    // A picture away from the bounds decides exactly.
    let plain = make_test_picture(width, height, false, false);
    let (_, plain_view) = upload_rgba32f(&gpu.device, &gpu.queue, width, height, &plain);
    let buffer = pool.buffer().unwrap();
    let submitted = converter
        .submit_iosurface(&gpu.device, &gpu.queue, 1, &plain_view, &job, &buffer, None)
        .unwrap();
    wait_done(&gpu.device, &submitted.done);
    assert!(converter.decided_exactly(&gpu.device, &submitted).unwrap());
}

#[cfg(target_os = "macos")]
#[test]
fn export_reuse_redraws_a_follower_when_its_guide_moves() {
    use pm_export::render::{MediaPaths, Unrestricted, render_frame_reusing};
    use pm_protocol::color::Precision;
    use pm_protocol::common::{Size, TICKS_PER_SECOND, Ticks};
    use serde_json::json;

    let still = |v: f64| json!({ "v": v, "kf": [] });
    let source = json!({
        "id": "follow-path", "compId": "follow-path",
        "w": 96, "h": 64, "fps": 24, "dur": 4, "colorDepth": 16,
        "layers": [
            {
                "id": "follower", "type": "solid", "on": true, "from": 0, "dur": 4,
                "followPath": { "layerId": "guide", "pathId": "path", "progress": 50 },
                "d": { "w": 12, "h": 12, "color": "#FFFFFF" },
                "p": { "scale.x": still(100.0), "scale.y": still(100.0), "opacity": still(100.0) }
            },
            {
                "id": "guide", "type": "shape", "on": false, "from": 0, "dur": 4,
                "p": {
                    "position.x": { "v": 10, "kf": [{ "t": 0, "v": 10 }, { "t": 3, "v": 82 }] },
                    "scale.x": still(100.0), "scale.y": still(100.0),
                    "position.y": still(0.0), "rotation": still(0.0),
                    "anchor.x": still(0.0), "anchor.y": still(0.0)
                },
                "d": { "paths": [{ "id": "path", "p": {
                    "x": still(0.0), "y": still(12.0),
                    "path": { "v": { "contours": [{ "closed": false, "points": [{ "x": 0, "y": 0 }, { "x": 0, "y": 24 }] }] }, "kf": [] }
                }}] }
            }
        ]
    });
    let document = pm_model::Document::new(
        Some(pm_model::canonical::canonical_project(
            pm_model::json::parse(&source.to_string()).unwrap(),
        )),
        1,
    );
    let mut request = pm_render::RenderRequest::sized(Size::new(96, 64), Precision::Float16);
    request.export = true;
    request.sampling = pm_render::sampling::Sampling::Final;
    request.output_kind = pm_render::OutputKind::Final;
    let render = |renderer: &mut pm_render::Renderer, second| {
        let frame = render_frame_reusing(
            renderer,
            &document,
            "follow-path",
            Ticks::new(second * TICKS_PER_SECOND).unwrap(),
            &request,
            &MediaPaths::default(),
            &Unrestricted,
            0,
            &Default::default(),
        )
        .unwrap();
        assert!(frame.failures.is_empty(), "{:?}", frame.failures);
        frame.rgba
    };
    let mut cached = pm_render::Renderer::headless().unwrap();
    cached.begin_export_reuse();
    let mut cold = pm_render::Renderer::headless().unwrap();
    let mut previous = None;
    for second in 0..3 {
        let got = render(&mut cached, second);
        assert!(
            got == render(&mut cold, second),
            "frame at {second} s differs from a cold render"
        );
        assert!(
            previous.as_ref() != Some(&got),
            "the follower moves with its guide"
        );
        previous = Some(got);
    }
}

fn make_test_picture(w: u32, h: u32, include_nan: bool, hdr_range: bool) -> Vec<f32> {
    let mut state = 0x2545_f491_4f6c_dd1du64;
    let mut next = || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state >> 40) as f32 / (1u64 << 24) as f32
    };
    let mut out = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for x in 0..w {
            if include_nan && x == 2 && y == 2 {
                out.extend([f32::NAN, 0.5, 0.25, 1.0]);
                continue;
            }
            let u = x as f32 / (w - 1) as f32;
            let v = y as f32 / (h - 1) as f32;
            let a = if y >= h * 3 / 4 {
                (u * 1.1 - 0.05).clamp(0.0, 1.0)
            } else {
                1.0
            };
            let scale = if hdr_range { 4.0 } else { 1.0 };
            let r = scale * (0.1 + 0.8 * u + 0.1 * next()) * a;
            let g = scale * (0.1 + 0.7 * v + 0.1 * next()) * a;
            let b = scale * (0.05 + 0.85 * (1.0 - u) + 0.1 * next()) * a;
            out.extend([r, g, b, a]);
        }
    }
    out
}

#[cfg(target_os = "macos")]
#[test]
fn gpu_convert_matches_cpu_across_formats_and_modes() {
    let gpu = pm_gpu::Gpu::new("gpu convert parity").unwrap();
    let mut conv = GpuConverter::new(&gpu.device, &gpu.queue);
    let (w, h) = (64u32, 48u32);
    let sdr_rgba = make_test_picture(w, h, true, false);
    let hdr_rgba = make_test_picture(w, h, false, true);
    let (_sdr_tex, sdr_view) = upload_rgba32f(&gpu.device, &gpu.queue, w, h, &sdr_rgba);
    let (_hdr_tex, hdr_view) = upload_rgba32f(&gpu.device, &gpu.queue, w, h, &hdr_rgba);

    let sdr = ColorTags::Rec709QuickTime;
    let pq = ColorTags::Rec2100Pq {
        white_nits: 203,
        metadata: None,
    };
    let hlg = ColorTags::Rec2100Hlg {
        white_nits: 203,
        peak_nits: 1000,
        metadata: None,
        dolby_vision: true,
    };

    let configs: Vec<(InputFormat, ColorTags, AlphaOutput)> = vec![
        (InputFormat::V420, sdr, AlphaOutput::None),
        (InputFormat::X420, sdr, AlphaOutput::None),
        (InputFormat::X420, pq, AlphaOutput::None),
        (InputFormat::X420, hlg, AlphaOutput::None),
        (InputFormat::V0a8, sdr, AlphaOutput::Straight),
        (InputFormat::V0a8, sdr, AlphaOutput::Premultiplied),
        (InputFormat::V216, sdr, AlphaOutput::None),
        (InputFormat::V216, pq, AlphaOutput::None),
        (InputFormat::V216, hlg, AlphaOutput::None),
        (InputFormat::Y416, sdr, AlphaOutput::None),
        (InputFormat::Y416, sdr, AlphaOutput::Straight),
        (InputFormat::Y416, sdr, AlphaOutput::Premultiplied),
        (InputFormat::Y416, pq, AlphaOutput::None),
        (InputFormat::Y416, hlg, AlphaOutput::Straight),
    ];

    for (format, tags, alpha) in configs {
        let pool = PoolHandle::new(format, w, h).unwrap();
        if !conv.probe_iosurface(&gpu.device, &gpu.queue, &pool, format, w, h) {
            continue;
        }
        let (rgba, view) = if tags.is_hdr() {
            (&hdr_rgba, &hdr_view)
        } else {
            (&sdr_rgba, &sdr_view)
        };
        for working in [WorkingEncoding::Standard, WorkingEncoding::Linear] {
            for chroma in [Chroma::Filtered, Chroma::Footage] {
                for dither in [false, true] {
                    let job = GpuConvertJob {
                        format,
                        width: w,
                        height: h,
                        working,
                        alpha,
                        tags,
                        chroma,
                        dither,
                        frame: 7,
                    };
                    let pb = pool.buffer().unwrap();
                    let sub = conv
                        .submit_iosurface(&gpu.device, &gpu.queue, 0, view, &job, &pb, None)
                        .unwrap();
                    wait_done(&gpu.device, &sub.done);
                    let mut got = pb.read(format).unwrap();
                    let (light, _) = conv.finish_iosurface_aux(&gpu.device, &sub).unwrap();
                    got.light = light;
                    let expected = convert_tagged(
                        &WorkingFrame {
                            width: w,
                            height: h,
                            rgba,
                        },
                        format,
                        &ConvertParams {
                            working,
                            alpha,
                            tags,
                            dither,
                            frame: 7,
                        },
                        tags,
                        chroma,
                    )
                    .unwrap();
                    let (worst, diffs, total) = max_diff(&got, &expected);
                    assert!(
                        worst <= 1,
                        "{format:?} {tags:?} {alpha:?} {working:?} {chroma:?} dither={dither}: max delta={worst} ({diffs}/{total})"
                    );
                    if let (Some(gl), Some(el)) = (got.light, expected.light) {
                        assert!(
                            gl.peak.abs_diff(el.peak) <= 1 && gl.average.abs_diff(el.average) <= 1,
                            "{format:?} {tags:?} HDR light mismatch: gpu={gl:?} cpu={el:?}"
                        );
                    }
                }
            }
        }
    }
}

#[cfg(target_os = "macos")]
#[test]
fn gpu_convert_exact_on_grid_values_and_neutral_chroma_with_dither() {
    let gpu = pm_gpu::Gpu::new("gpu convert grid exact").unwrap();
    let mut conv = GpuConverter::new(&gpu.device, &gpu.queue);
    // 220 columns covering every 8-bit video luma code 16..=235, 16 rows.
    let (w, h) = (220u32, 16u32);
    let mut rgba = Vec::with_capacity((w * h * 4) as usize);
    for _y in 0..h {
        for x in 0..w {
            let v = (x as f64 / 219.0) as f32;
            rgba.extend([v, v, v, 1.0]);
        }
    }
    let (_tex, view) = upload_rgba32f(&gpu.device, &gpu.queue, w, h, &rgba);
    for format in [InputFormat::V420, InputFormat::X420] {
        let pool = PoolHandle::new(format, w, h).unwrap();
        let pb = pool.buffer().unwrap();
        let job = GpuConvertJob {
            format,
            width: w,
            height: h,
            working: WorkingEncoding::Standard,
            alpha: AlphaOutput::None,
            tags: ColorTags::Rec709QuickTime,
            chroma: Chroma::Filtered,
            dither: true,
            frame: 13,
        };
        let sub = conv
            .submit_iosurface(&gpu.device, &gpu.queue, 0, &view, &job, &pb, None)
            .unwrap();
        wait_done(&gpu.device, &sub.done);
        let got = pb.read(format).unwrap();
        let expected = convert_tagged(
            &WorkingFrame {
                width: w,
                height: h,
                rgba: &rgba,
            },
            format,
            &ConvertParams {
                working: WorkingEncoding::Standard,
                alpha: AlphaOutput::None,
                tags: ColorTags::Rec709QuickTime,
                dither: true,
                frame: 13,
            },
            ColorTags::Rec709QuickTime,
            Chroma::Filtered,
        )
        .unwrap();
        let (worst, diffs, total) = max_diff(&got, &expected);
        assert_eq!(
            worst, 0,
            "{format:?} grid+neutral with dither must be 0-code exact (got worst={worst}, {diffs}/{total})"
        );
    }
}

#[cfg(target_os = "macos")]
#[test]
fn gpu_iosurface_supported_and_signature_matches_read() {
    let gpu = pm_gpu::Gpu::new("gpu iosurface parity").unwrap();
    let mut conv = GpuConverter::new(&gpu.device, &gpu.queue);
    let (w, h) = (128u32, 64u32);
    let rgba = make_test_picture(w, h, false, false);
    let (_tex, view) = upload_rgba32f(&gpu.device, &gpu.queue, w, h, &rgba);

    for (format, alpha) in [
        (InputFormat::V420, AlphaOutput::None),
        (InputFormat::X420, AlphaOutput::None),
        (InputFormat::V0a8, AlphaOutput::Straight),
        (InputFormat::V216, AlphaOutput::None),
        (InputFormat::Y416, AlphaOutput::Straight),
    ] {
        let pool = PoolHandle::new(format, w, h).unwrap();
        let supported = conv.probe_iosurface(&gpu.device, &gpu.queue, &pool, format, w, h);
        eprintln!("IOSurface zero-copy probe {format:?}: {supported}");
        // 420v, x420, v0a8, and y416 must always work on Apple Silicon Metal.
        if format != InputFormat::V216 {
            assert!(supported, "{format:?} must support zero-copy IOSurface output");
        }
        if !supported {
            continue;
        }
        let job = GpuConvertJob {
            format,
            width: w,
            height: h,
            working: WorkingEncoding::Standard,
            alpha,
            tags: ColorTags::Rec709QuickTime,
            chroma: Chroma::Filtered,
            dither: true,
            frame: 5,
        };
        let pb = pool.buffer().unwrap();
        let sub_i = conv
            .submit_iosurface(&gpu.device, &gpu.queue, 1, &view, &job, &pb, None)
            .unwrap();
        wait_done(&gpu.device, &sub_i.done);
        let iso = pb.read(format).unwrap();
        // Verify PixelBuffer::signature matches frame_signature(iso) (including V0a8!).
        let sig_pb = pb.signature(format).unwrap();
        let sig_ref = pm_export::evidence::frame_signature(&iso);
        assert_eq!(sig_pb, sig_ref, "{format:?} PixelBuffer::signature mismatch");
    }
}

#[cfg(target_os = "macos")]
fn bench_document(w: u32, h: u32, dur: f64, hdr: bool) -> pm_model::Document {
    use serde_json::json;
    let mut layers = Vec::new();
    let colors = ["#E83A5E", "#3FA7D6", "#59CD90", "#F2C14E", "#A26BF2", "#FF7F50"];
    for i in 0..18usize {
        let color = colors[i % colors.len()];
        let lw = (w / 5) as f64 + (i as f64 * 17.0);
        let lh = (h / 5) as f64 + (i as f64 * 11.0);
        let x0 = ((i * 97) % w as usize) as f64;
        let x1 = (((i * 211) + 400) % w as usize) as f64;
        let y0 = ((i * 73) % h as usize) as f64;
        layers.push(json!({
            "id": format!("l{i}"),
            "name": format!("layer {i}"),
            "type": "solid",
            "on": true,
            "from": 0.0,
            "dur": dur,
            "d": { "color": color, "w": lw, "h": lh },
            "p": {
                "position.x": { "v": x0, "kf": [{ "t": 0.0, "v": x0 }, { "t": dur, "v": x1 }] },
                "position.y": { "v": y0, "kf": [] },
                "rotation": { "v": 0.0, "kf": [{ "t": 0.0, "v": 0.0 }, { "t": dur, "v": 120.0 + i as f64 * 15.0 }] },
                "opacity": { "v": 85.0, "kf": [] },
                "scale.x": { "v": 100.0, "kf": [] },
                "scale.y": { "v": 100.0, "kf": [] },
                "anchor.x": { "v": lw / 2.0, "kf": [] },
                "anchor.y": { "v": lh / 2.0, "kf": [] },
            }
        }));
    }
    let mut doc = json!({
        "id": "bench-root",
        "compId": "bench-root",
        "w": w,
        "h": h,
        "dur": dur,
        "fps": 24,
        "fpsRational": [24, 1],
        "bg": { "type": "solid", "color": "#14161C" },
        "layers": layers,
        "assets": {},
        "comps": {},
    });
    if hdr {
        doc["color"] = json!({ "mode": "hdr", "masteringPeak": 1000 });
        doc["colorDepth"] = json!(16);
    } else {
        doc["colorDepth"] = json!(16);
    }
    let val = pm_model::json::parse(&doc.to_string()).unwrap();
    pm_model::Document::new(Some(val), 1)
}

#[cfg(target_os = "macos")]
#[test]
fn end_to_end_videotoolbox_exports_use_zero_copy_gpu_input() {
    use pm_export::render::{ExportJob, MediaPaths, Unrestricted, run_export};
    use pm_protocol::color::{OutputColor, Precision, QuickTimeTag};
    use pm_protocol::common::{FrameRate, Size, TICKS_PER_SECOND, TickRange, Ticks};
    use pm_protocol::priority::{
        AlphaOutput as WireAlpha, Container as WireContainer, ExportFormat, ExportSettings,
        ProResProfile as WireProRes, QualityTier,
    };
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;

    let dir = std::env::temp_dir().join(format!("pm-export-gpu-e2e-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let doc = Arc::new(bench_document(320, 180, 1.0, false));
    let mut renderer = pm_render::Renderer::headless().unwrap();

    for (name, format, ext) in [
        ("h264", ExportFormat::H264, "mp4"),
        (
            "hevc10",
            ExportFormat::Hevc {
                ten_bit: true,
                container: WireContainer::Mp4,
            },
            "mp4",
        ),
        (
            "prores_hq",
            ExportFormat::ProRes {
                profile: WireProRes::Hq,
            },
            "mov",
        ),
        (
            "prores_4444",
            ExportFormat::ProRes {
                profile: WireProRes::P4444,
            },
            "mov",
        ),
    ] {
        let job = ExportJob {
            document: doc.clone(),
            composition: "bench-root".into(),
            settings: ExportSettings {
                format,
                alpha: WireAlpha::None,
                quality: QualityTier::High,
                size: Size::new(320, 180),
                frame_rate: FrameRate::new(24, 1),
                range: TickRange {
                    start: Ticks::ZERO,
                    end: Ticks::new(TICKS_PER_SECOND / 2).unwrap(),
                },
                audio: false,
                audio_index_playhead: None,
                motion_blur: false,
                color: OutputColor::Rec709QuickTime {
                    candidate: QuickTimeTag::Cicp1_13_1,
                },
                precision: Precision::Float16,
                dither: true,
                draft_from_proxies: false,
                delivery: Default::default(),
            },
            media: Arc::new(MediaPaths::default()),
            destination: dir.join(format!("{name}.{ext}")),
            overwrite: pm_export::Overwrite::Replace,
            mode: Some(0o600),
            seed: 1,
        };
        let delivered = run_export(
            &mut renderer,
            &job,
            &Unrestricted,
            &AtomicBool::new(false),
            &mut |_| {},
        )
        .unwrap();
        assert!(
            delivered.report.gpu_encoder_input,
            "{name} should have used zero-copy GPU IOSurface input"
        );
        assert_eq!(delivered.report.frames, 12);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(target_os = "macos")]
#[test]
fn exports_without_a_videotoolbox_pool_convert_on_the_cpu() {
    use pm_export::pipeline::test_sinks::MemorySink;
    use pm_export::render::{
        ExportJob, MediaPaths, Unrestricted, plan_export, render_frame, run_export_into,
    };
    use pm_protocol::color::{OutputColor, Precision, QuickTimeTag};
    use pm_protocol::common::{FrameRate, Size, TICKS_PER_SECOND, TickRange, Ticks};
    use pm_protocol::priority::{
        AlphaOutput as WireAlpha, ExportFormat, ExportSettings, QualityTier,
    };
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;

    let job = ExportJob {
        document: Arc::new(bench_document(320, 180, 1.0, false)),
        composition: "bench-root".into(),
        settings: ExportSettings {
            format: ExportFormat::H264,
            alpha: WireAlpha::None,
            quality: QualityTier::High,
            size: Size::new(320, 180),
            frame_rate: FrameRate::new(24, 1),
            range: TickRange {
                start: Ticks::ZERO,
                end: Ticks::new(TICKS_PER_SECOND / 4).unwrap(),
            },
            audio: false,
            audio_index_playhead: None,
            motion_blur: false,
            color: OutputColor::Rec709QuickTime {
                candidate: QuickTimeTag::Cicp1_13_1,
            },
            precision: Precision::Float16,
            dither: true,
            draft_from_proxies: false,
            delivery: Default::default(),
        },
        media: Arc::new(MediaPaths::default()),
        destination: std::path::PathBuf::from("/unused.mp4"),
        overwrite: pm_export::Overwrite::Fail,
        mode: None,
        seed: 1,
    };
    let plan = plan_export(&job).unwrap();
    let spec = plan.spec.clone();
    let (request, timeline, document) = (
        plan.request.clone(),
        plan.timeline.clone(),
        plan.document.clone(),
    );
    let mut renderer = pm_render::Renderer::headless().unwrap();
    // A sink without a VideoToolbox pool (memory here; the software H.264
    // encoder alike) gets the CPU's encoder input, sample for sample.
    let out = run_export_into(
        &mut renderer,
        &job,
        plan,
        MemorySink::default(),
        &Unrestricted,
        &AtomicBool::new(false),
        &mut |_| {},
    )
    .unwrap();
    assert_eq!(out.frames.len() as u64, spec.frames);
    for (n, got) in out.frames.iter().enumerate() {
        let rf = render_frame(
            &mut renderer,
            &document,
            &job.composition,
            timeline.tick(n as u64),
            &request,
            &job.media,
            &Unrestricted,
            0,
            &AtomicBool::new(false),
        )
        .unwrap();
        let expected = convert_tagged(
            &WorkingFrame {
                width: rf.width,
                height: rf.height,
                rgba: &rf.rgba,
            },
            spec.input_format(),
            &ConvertParams {
                working: spec.working,
                alpha: spec.alpha,
                tags: spec.tags,
                dither: spec.dither_enabled(),
                frame: n as u32,
            },
            spec.tags,
            Chroma::Filtered,
        )
        .unwrap();
        let (worst, differing, _) = max_diff(got, &expected);
        assert_eq!((worst, differing), (0, 0), "frame {n}");
    }
}

#[cfg(target_os = "macos")]
#[test]
fn end_to_end_decoded_pixels_match_cpu_across_codecs_hdr_and_alpha() {
    use pm_export::mac::reader::decode_frames;
    use pm_export::render::{ExportJob, MediaPaths, Unrestricted, plan_export, render_frame, run_export};
    use pm_protocol::color::{OutputColor, Precision, QuickTimeTag};
    use pm_protocol::common::{FrameRate, Size, TICKS_PER_SECOND, TickRange, Ticks};
    use pm_protocol::priority::{
        AlphaOutput as WireAlpha, Container as WireContainer, ExportFormat, ExportSettings,
        ProResProfile as WireProRes, QualityTier,
    };
    use std::sync::{Arc, Mutex};
    use std::sync::atomic::{AtomicBool, AtomicU64};

    let dir = std::env::temp_dir().join(format!("pm-export-gpu-acc-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut renderer = pm_render::Renderer::headless().unwrap();

    let sdr_doc = Arc::new(bench_document(320, 180, 1.0, false));
    let hdr_doc = Arc::new(bench_document(320, 180, 1.0, true));
    // Transparent-background doc for alpha accuracy tests (V0a8 and ProRes 4444).
    let alpha_doc = {
        use serde_json::json;
        let doc = json!({
            "id": "alpha-root",
            "compId": "alpha-root",
            "w": 320,
            "h": 180,
            "dur": 1.0,
            "fps": 24,
            "fpsRational": [24, 1],
            "bg": { "type": "transparent" },
            "colorDepth": 16,
            "layers": [
                {
                    "id": "a0",
                    "name": "box",
                    "type": "solid",
                    "on": true,
                    "from": 0.0,
                    "dur": 1.0,
                    "d": { "color": "#E83A5E", "w": 180.0, "h": 100.0 },
                    "p": {
                        "position.x": { "v": 100.0, "kf": [{ "t": 0.0, "v": 100.0 }, { "t": 1.0, "v": 220.0 }] },
                        "position.y": { "v": 90.0, "kf": [] },
                        "opacity": { "v": 65.0, "kf": [] },
                        "scale.x": { "v": 100.0, "kf": [] },
                        "scale.y": { "v": 100.0, "kf": [] },
                        "anchor.x": { "v": 90.0, "kf": [] },
                        "anchor.y": { "v": 50.0, "kf": [] }
                    }
                }
            ],
            "assets": {},
            "comps": {}
        });
        Arc::new(pm_model::Document::new(
            Some(pm_model::json::parse(&doc.to_string()).unwrap()),
            1,
        ))
    };
    let qt = OutputColor::Rec709QuickTime {
        candidate: QuickTimeTag::Cicp1_13_1,
    };

    struct Case {
        name: &'static str,
        doc: Arc<pm_model::Document>,
        comp: &'static str,
        size: Size,
        format: ExportFormat,
        ext: &'static str,
        alpha: WireAlpha,
        color: OutputColor,
        dither: bool,
        max_mean_diff: f64,
    }

    let cases = vec![
        Case {
            name: "h264_sdr",
            doc: sdr_doc.clone(),
            comp: "bench-root",
            size: Size::new(320, 180),
            format: ExportFormat::H264,
            ext: "mp4",
            alpha: WireAlpha::None,
            color: qt,
            dither: true,
            max_mean_diff: 0.004,
        },
        Case {
            name: "hevc10_sdr",
            doc: sdr_doc.clone(),
            comp: "bench-root",
            size: Size::new(320, 180),
            format: ExportFormat::Hevc {
                ten_bit: true,
                container: WireContainer::Mp4,
            },
            ext: "mp4",
            alpha: WireAlpha::None,
            color: qt,
            dither: true,
            max_mean_diff: 0.004,
        },
        Case {
            name: "hevc10_hdr_pq",
            doc: hdr_doc.clone(),
            comp: "bench-root",
            size: Size::new(320, 180),
            format: ExportFormat::Hevc {
                ten_bit: true,
                container: WireContainer::Mp4,
            },
            ext: "mp4",
            alpha: WireAlpha::None,
            color: OutputColor::Rec2100Pq,
            dither: true,
            max_mean_diff: 0.004,
        },
        Case {
            name: "hevc10_hdr_hlg",
            doc: hdr_doc.clone(),
            comp: "bench-root",
            size: Size::new(320, 180),
            format: ExportFormat::Hevc {
                ten_bit: true,
                container: WireContainer::Mp4,
            },
            ext: "mp4",
            alpha: WireAlpha::None,
            color: OutputColor::Rec2100Hlg,
            dither: true,
            max_mean_diff: 0.004,
        },
        Case {
            name: "hevc_alpha_straight",
            doc: alpha_doc.clone(),
            comp: "alpha-root",
            size: Size::new(320, 180),
            format: ExportFormat::Hevc {
                ten_bit: false,
                container: WireContainer::Mov,
            },
            ext: "mov",
            alpha: WireAlpha::Straight,
            color: qt,
            dither: true,
            max_mean_diff: 0.006,
        },
        Case {
            name: "prores_hq_sdr",
            doc: sdr_doc.clone(),
            comp: "bench-root",
            size: Size::new(320, 180),
            format: ExportFormat::ProRes {
                profile: WireProRes::Hq,
            },
            ext: "mov",
            alpha: WireAlpha::None,
            color: qt,
            dither: true,
            max_mean_diff: 0.002,
        },
        Case {
            name: "prores_4444_alpha_straight",
            doc: alpha_doc.clone(),
            comp: "alpha-root",
            size: Size::new(320, 180),
            format: ExportFormat::ProRes {
                profile: WireProRes::P4444,
            },
            ext: "mov",
            alpha: WireAlpha::Straight,
            color: qt,
            dither: true,
            max_mean_diff: 0.002,
        },
        Case {
            name: "prores_4444_alpha_premul",
            doc: alpha_doc.clone(),
            comp: "alpha-root",
            size: Size::new(320, 180),
            format: ExportFormat::ProRes {
                profile: WireProRes::P4444,
            },
            ext: "mov",
            alpha: WireAlpha::Premultiplied,
            color: qt,
            dither: true,
            max_mean_diff: 0.002,
        },
        Case {
            name: "prores_4444_hdr_pq",
            doc: hdr_doc.clone(),
            comp: "bench-root",
            size: Size::new(320, 180),
            format: ExportFormat::ProRes {
                profile: WireProRes::P4444,
            },
            ext: "mov",
            alpha: WireAlpha::None,
            color: OutputColor::Rec2100Pq,
            dither: false,
            max_mean_diff: 0.001,
        },
        Case {
            name: "hevc_alpha_premul",
            doc: alpha_doc.clone(),
            comp: "alpha-root",
            size: Size::new(320, 180),
            format: ExportFormat::Hevc {
                ten_bit: false,
                container: WireContainer::Mov,
            },
            ext: "mov",
            alpha: WireAlpha::Premultiplied,
            color: qt,
            dither: true,
            max_mean_diff: 0.006,
        },
    ];

    for c in cases {
        let make_job = |suffix: &str| ExportJob {
            document: c.doc.clone(),
            composition: c.comp.into(),
            settings: ExportSettings {
                format: c.format,
                alpha: c.alpha,
                quality: QualityTier::High,
                size: c.size,
                frame_rate: FrameRate::new(24, 1),
                range: TickRange {
                    start: Ticks::ZERO,
                    end: Ticks::new(TICKS_PER_SECOND / 4).unwrap(), // 6 frames
                },
                audio: false,
                audio_index_playhead: None,
                motion_blur: false,
                color: c.color,
                precision: Precision::Float16,
                dither: c.dither,
                draft_from_proxies: false,
                delivery: Default::default(),
            },
            media: Arc::new(MediaPaths::default()),
            destination: dir.join(format!("{}_{suffix}.{}", c.name, c.ext)),
            overwrite: pm_export::Overwrite::Replace,
            mode: Some(0o600),
            seed: 1,
        };

        // 1. Export via production GPU zero-copy path.
        let gpu_job = make_job("gpu");
        let gpu_delivered = run_export(
            &mut renderer,
            &gpu_job,
            &Unrestricted,
            &AtomicBool::new(false),
            &mut |_| {},
        )
        .unwrap_or_else(|e| panic!("{} GPU export failed: {e}", c.name));
        assert!(
            gpu_delivered.report.gpu_encoder_input,
            "{} must use zero-copy GPU encoder input",
            c.name
        );

        // 2. Export via CPU reference (`render_frame` + `convert_tagged` -> `VideoToolboxSink`).
        let cpu_job = make_job("cpu");
        let plan = plan_export(&cpu_job).unwrap();
        let format = plan.spec.input_format();
        let timing = plan.spec.timing().unwrap();
        let mut cpu_pipe = pm_export::Pipeline::new(
            plan.spec.clone(),
            pm_export::mac::VideoToolboxSink::new(&plan.spec).unwrap(),
        )
        .unwrap();
        for n in 0..plan.spec.frames {
            let rf = render_frame(
                &mut renderer,
                &plan.document,
                &cpu_job.composition,
                plan.timeline.tick(n),
                &plan.request,
                &cpu_job.media,
                &Unrestricted,
                0,
                &AtomicBool::new(false),
            )
            .unwrap();
            let wf = WorkingFrame {
                width: rf.width,
                height: rf.height,
                rgba: &rf.rgba,
            };
            cpu_pipe.push_frame_with(&wf, Chroma::Filtered).unwrap();
        }
        let cpu_delivered = cpu_pipe.finish().unwrap();
        assert!(!cpu_delivered.report.gpu_encoder_input);

        // 3. Compare container reports & HDR content light levels.
        assert_eq!(gpu_delivered.report.frames, cpu_delivered.report.frames);
        if let (Some(gl), Some(cl)) = (
            gpu_delivered.report.content_light,
            cpu_delivered.report.content_light,
        ) {
            assert!(
                gl.peak.abs_diff(cl.peak) <= 1 && gl.average.abs_diff(cl.average) <= 1,
                "{} HDR content_light mismatch: gpu={gl:?} cpu={cl:?}",
                c.name
            );
        }

        // 4. Decode BOTH files frame-by-frame and compare actual decoded pixels!
        let decode_all = |path: &std::path::Path| {
            let frames = Mutex::new(Vec::new());
            decode_frames(
                path,
                timing,
                format,
                plan.spec.frames,
                &|idx, pb| {
                    let frame = pb.read(format)?;
                    frames.lock().unwrap().push((idx, frame));
                    Ok(())
                },
                &AtomicU64::new(0),
            )
            .unwrap();
            let mut v = frames.into_inner().unwrap();
            v.sort_by_key(|(idx, _)| *idx);
            v
        };
        let gpu_frames = decode_all(&gpu_delivered.path);
        let cpu_frames = decode_all(&cpu_delivered.path);
        assert_eq!(gpu_frames.len(), cpu_frames.len());
        let mut worst_mean = 0.0f64;
        let mut worst_tile = 0.0f64;
        for ((gi, gf), (ci, cf)) in gpu_frames.iter().zip(&cpu_frames) {
            assert_eq!(gi, ci);
            let (mean, tile) = decoded_difference(gf, cf);
            worst_mean = worst_mean.max(mean);
            worst_tile = worst_tile.max(tile);
        }
        eprintln!(
            "MEASURE {}: mean {worst_mean:.6}, worst tile alpha {worst_tile:.6}",
            c.name
        );
        assert!(
            worst_mean <= c.max_mean_diff,
            "{}: decoded GPU vs CPU mean abs diff {worst_mean:.6} > {}",
            c.name,
            c.max_mean_diff
        );
        assert!(
            worst_tile <= MAX_TILE_ALPHA_DIFF,
            "{}: decoded GPU vs CPU alpha differs by {worst_tile:.6} on average over a 16 × 16 tile",
            c.name
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(target_os = "macos")]
#[test]
fn end_to_end_banded_export_converts_on_the_cpu_and_equals_the_cpu_reference() {
    use pm_export::convert::WorkingFrame;
    use pm_export::mac::reader::decode_frames;
    use pm_export::render::{
        ExportJob, GpuGate, MediaPaths, Unrestricted, plan_export,
        render_frame, run_export,
    };
    use pm_protocol::color::{OutputColor, Precision, QuickTimeTag};
    use pm_protocol::common::{FrameRate, Size, TICKS_PER_SECOND, TickRange, Ticks};
    use pm_protocol::priority::{
        AlphaOutput as WireAlpha, ExportFormat, ExportSettings, ProResProfile as WireProRes,
        QualityTier,
    };
    use std::sync::{Arc, Mutex};
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering as AtomOrd};

    struct BandedGate;
    impl GpuGate for BandedGate {
        fn admit(&self, _: u64, units: u32, cancel: &AtomicBool) -> Option<u32> {
            (!cancel.load(AtomOrd::Relaxed)).then_some(units.min(2))
        }
        fn finished(&self, _: u64, _: u32, _: f64) {}
        fn abandoned(&self, _: u64) {}
        fn measures(&self) -> bool {
            false
        }
        fn overlaps(&self) -> bool {
            true
        }
    }

    let dir = std::env::temp_dir().join(format!("pm-export-gpu-banded-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let doc = Arc::new(bench_document(240, 144, 1.0, false));
    let mut renderer = pm_render::Renderer::headless().unwrap();

    let make_job = |name: &str| ExportJob {
        document: doc.clone(),
        composition: "bench-root".into(),
        settings: ExportSettings {
            format: ExportFormat::ProRes {
                profile: WireProRes::P4444,
            },
            alpha: WireAlpha::None,
            quality: QualityTier::High,
            size: Size::new(240, 144),
            frame_rate: FrameRate::new(24, 1),
            range: TickRange {
                start: Ticks::ZERO,
                end: Ticks::new(TICKS_PER_SECOND / 4).unwrap(),
            },
            audio: false,
            audio_index_playhead: None,
            motion_blur: false,
            color: OutputColor::Rec709QuickTime {
                candidate: QuickTimeTag::Cicp1_13_1,
            },
            precision: Precision::Float16,
            dither: true,
            draft_from_proxies: false,
            delivery: Default::default(),
        },
        media: Arc::new(MediaPaths::default()),
        destination: dir.join(format!("{name}.mov")),
        overwrite: pm_export::Overwrite::Replace,
        mode: Some(0o600),
        seed: 1,
    };

    let banded_job = make_job("banded");
    let plan = plan_export(&banded_job).unwrap();
    let timing = plan.spec.timing().unwrap();
    let format = plan.spec.input_format();

    // The CPU reference: whole frames, converted on the CPU.
    let mut cpu_pipe = pm_export::Pipeline::new(
        plan.spec.clone(),
        pm_export::mac::VideoToolboxSink::new(&{
            let mut spec = plan.spec.clone();
            spec.destination = dir.join("whole_cpu.mov");
            spec
        })
        .unwrap(),
    )
    .unwrap();
    for n in 0..plan.spec.frames {
        let rf = render_frame(
            &mut renderer,
            &plan.document,
            &banded_job.composition,
            plan.timeline.tick(n),
            &plan.request,
            &banded_job.media,
            &Unrestricted,
            0,
            &AtomicBool::new(false),
        )
        .unwrap();
        cpu_pipe
            .push_frame_with(
                &WorkingFrame {
                    width: rf.width,
                    height: rf.height,
                    rgba: &rf.rgba,
                },
                Chroma::Filtered,
            )
            .unwrap();
    }
    let whole = cpu_pipe.finish().unwrap();

    // Every frame admitted in bands: no whole-frame conversion pass after the
    // last grant, and no whole-frame working target.
    let banded = run_export(
        &mut renderer,
        &banded_job,
        &BandedGate,
        &AtomicBool::new(false),
        &mut |_| {},
    )
    .unwrap();
    assert!(
        !banded.report.gpu_encoder_input,
        "banded frames convert on the CPU"
    );

    let decode_all = |path: &std::path::Path| {
        let frames = Mutex::new(Vec::new());
        decode_frames(
            path,
            timing,
            format,
            plan.spec.frames,
            &|idx, pb| {
                frames.lock().unwrap().push((idx, pb.read(format)?));
                Ok(())
            },
            &AtomicU64::new(0),
        )
        .unwrap();
        let mut v = frames.into_inner().unwrap();
        v.sort_by_key(|(idx, _)| *idx);
        v
    };
    let wf = decode_all(&whole.path);
    let bf = decode_all(&banded.path);
    assert_eq!(
        wf, bf,
        "the banded export must be bit-for-bit identical to the CPU reference"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(target_os = "macos")]
#[test]
fn end_to_end_gpu_cancellation_and_codable_boundary_canary() {
    use pm_export::render::{ExportJob, JobError, MediaPaths, Unrestricted, run_export};
    use pm_protocol::color::{OutputColor, Precision, QuickTimeTag};
    use pm_protocol::common::{FrameRate, Size, TICKS_PER_SECOND, TickRange, Ticks};
    use pm_protocol::priority::{
        AlphaOutput as WireAlpha, ExportFormat, ExportSettings, QualityTier,
    };
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering as AtomOrd};

    let dir = std::env::temp_dir().join(format!("pm-export-gpu-rel-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut renderer = pm_render::Renderer::headless().unwrap();

    // 1. Mid-export cancellation on GPU zero-copy path must clean up cleanly
    //    and leave the renderer ready for subsequent exports.
    let doc = Arc::new(bench_document(320, 180, 2.0, false));
    let cancel = Arc::new(AtomicBool::new(false));
    let cancel_in_cb = cancel.clone();
    let cancel_path = dir.join("cancelled.mp4");
    let job = ExportJob {
        document: doc.clone(),
        composition: "bench-root".into(),
        settings: ExportSettings {
            format: ExportFormat::H264,
            alpha: WireAlpha::None,
            quality: QualityTier::High,
            size: Size::new(320, 180),
            frame_rate: FrameRate::new(24, 1),
            range: TickRange {
                start: Ticks::ZERO,
                end: Ticks::new(TICKS_PER_SECOND * 2).unwrap(),
            },
            audio: false,
            audio_index_playhead: None,
            motion_blur: false,
            color: OutputColor::Rec709QuickTime {
                candidate: QuickTimeTag::Cicp1_13_1,
            },
            precision: Precision::Float16,
            dither: true,
            draft_from_proxies: false,
            delivery: Default::default(),
        },
        media: Arc::new(MediaPaths::default()),
        destination: cancel_path.clone(),
        overwrite: pm_export::Overwrite::Replace,
        mode: Some(0o600),
        seed: 1,
    };
    let res = run_export(&mut renderer, &job, &Unrestricted, &cancel, &mut |p| {
        if p.frames_done >= 3 {
            cancel_in_cb.store(true, AtomOrd::Relaxed);
        }
    });
    assert!(matches!(res, Err(JobError::Cancelled)), "expected Cancelled, got {res:?}");
    assert!(!cancel_path.exists(), "cancelled export must not leave output file");

    // 2. Subsequent export on the same renderer succeeds cleanly.
    let mut ok_job = job;
    ok_job.settings.range.end = Ticks::new(TICKS_PER_SECOND / 4).unwrap();
    ok_job.destination = dir.join("after_cancel.mp4");
    let delivered = run_export(
        &mut renderer,
        &ok_job,
        &Unrestricted,
        &AtomicBool::new(false),
        &mut |_| {},
    )
    .unwrap();
    assert!(delivered.report.gpu_encoder_input);
    assert!(delivered.path.is_file());

    // 3. A solid SDR texture with Y′ right at luma_hi: the pass reports it
    //    could not decide like the CPU, and the CPU's conversion is used.
    let gpu = pm_gpu::Gpu::new("canary edge").unwrap();
    let mut conv = GpuConverter::new(&gpu.device, &gpu.queue);
    let (w, h) = (32u32, 32u32);
    // Exact codable edge for 420v: luma_hi = (254 - 16)/219 + 2/219 = 240/219.
    let edge = (240.0f64 / 219.0f64) as f32;
    let rgba = [edge, edge, edge, 1.0f32].repeat((w * h) as usize);
    let (tex, view) = upload_rgba32f(&gpu.device, &gpu.queue, w, h, &rgba);
    let pool = PoolHandle::new(InputFormat::V420, w, h).unwrap();
    let pb = pool.buffer().unwrap();
    let cjob = GpuConvertJob {
        format: InputFormat::V420,
        width: w,
        height: h,
        working: WorkingEncoding::Standard,
        alpha: AlphaOutput::None,
        tags: ColorTags::Rec709QuickTime,
        chroma: Chroma::Filtered,
        dither: true,
        frame: 0,
    };
    let sub = conv
        .submit_iosurface(&gpu.device, &gpu.queue, 0, &view, &cjob, &pb, None)
        .unwrap();
    wait_done(&gpu.device, &sub.done);
    assert!(!conv.decided_exactly(&gpu.device, &sub).unwrap());
    let redone =
        pm_export::gpu_convert::convert_on_cpu(&gpu.device, &gpu.queue, &tex, &cjob).unwrap();
    let expected = convert_tagged(
        &WorkingFrame {
            width: w,
            height: h,
            rgba: &rgba,
        },
        cjob.format,
        &ConvertParams {
            working: cjob.working,
            alpha: cjob.alpha,
            tags: cjob.tags,
            dither: cjob.dither,
            frame: cjob.frame,
        },
        cjob.tags,
        cjob.chroma,
    )
    .unwrap();
    assert_eq!(redone, expected);

    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "A/B benchmark: run in release with --ignored --nocapture"]
fn bench_gpu_vs_cpu_export() {
    use pm_export::render::{ExportJob, MediaPaths, Unrestricted, run_export};
    use pm_protocol::color::{OutputColor, Precision, QuickTimeTag};
    use pm_protocol::common::{FrameRate, Size, TICKS_PER_SECOND, TickRange, Ticks};
    use pm_protocol::priority::{
        AlphaOutput as WireAlpha, Container as WireContainer, ExportFormat, ExportSettings,
        ProResProfile as WireProRes, QualityTier,
    };
    use std::sync::{Arc, Mutex};
    use std::sync::atomic::AtomicBool;
    use std::time::Instant;

    let dir = std::env::temp_dir().join(format!("pm-export-gpu-bench-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut renderer = pm_render::Renderer::headless().unwrap();

    let cases = [
        (
            "1080p H.264 16M SDR",
            1920u32,
            1080u32,
            60u64,
            ExportFormat::H264,
            "mp4",
            OutputColor::Rec709QuickTime {
                candidate: QuickTimeTag::Cicp1_13_1,
            },
            false,
        ),
        (
            "4K H.264 40M SDR",
            3840,
            2160,
            48,
            ExportFormat::H264,
            "mp4",
            OutputColor::Rec709QuickTime {
                candidate: QuickTimeTag::Cicp1_13_1,
            },
            false,
        ),
        (
            "4K HEVC Main10 SDR",
            3840,
            2160,
            48,
            ExportFormat::Hevc {
                ten_bit: true,
                container: WireContainer::Mp4,
            },
            "mp4",
            OutputColor::Rec709QuickTime {
                candidate: QuickTimeTag::Cicp1_13_1,
            },
            false,
        ),
        (
            "4K HEVC Main10 HDR PQ",
            3840,
            2160,
            48,
            ExportFormat::Hevc {
                ten_bit: true,
                container: WireContainer::Mp4,
            },
            "mp4",
            OutputColor::Rec2100Pq,
            true,
        ),
        (
            "4K ProRes 422 HQ SDR",
            3840,
            2160,
            48,
            ExportFormat::ProRes {
                profile: WireProRes::Hq,
            },
            "mov",
            OutputColor::Rec709QuickTime {
                candidate: QuickTimeTag::Cicp1_13_1,
            },
            false,
        ),
        (
            "4K ProRes 4444 SDR",
            3840,
            2160,
            48,
            ExportFormat::ProRes {
                profile: WireProRes::P4444,
            },
            "mov",
            OutputColor::Rec709QuickTime {
                candidate: QuickTimeTag::Cicp1_13_1,
            },
            false,
        ),
    ];

    let mode = if std::env::var_os("PM_EXPORT_CPU_CONVERT").as_deref() == Some(std::ffi::OsStr::new("1")) {
        "CPU"
    } else {
        "GPU"
    };

    for (label, w, h, frames, format, ext, color, hdr) in cases {
        let dur = (frames as f64 + 2.0) / 24.0;
        let doc = Arc::new(bench_document(w, h, dur, hdr));
        let make_job = |n: u64, name: &str| ExportJob {
            document: doc.clone(),
            composition: "bench-root".into(),
            settings: ExportSettings {
                format,
                alpha: WireAlpha::None,
                quality: QualityTier::Max,
                size: Size::new(w, h),
                frame_rate: FrameRate::new(24, 1),
                range: TickRange {
                    start: Ticks::ZERO,
                    end: Ticks::new((n as i64) * TICKS_PER_SECOND / 24).unwrap(),
                },
                audio: false,
                audio_index_playhead: None,
                motion_blur: false,
                color,
                precision: Precision::Float16,
                dither: true,
                draft_from_proxies: false,
                delivery: Default::default(),
            },
            media: Arc::new(MediaPaths::default()),
            destination: dir.join(format!("{name}.{ext}")),
            overwrite: pm_export::Overwrite::Replace,
            mode: Some(0o600),
            seed: 1,
        };
        // Warm GPU pipelines & VideoToolbox encoder on 2 frames first.
        let warm = make_job(2, "warm");
        let _ = run_export(
            &mut renderer,
            &warm,
            &Unrestricted,
            &AtomicBool::new(false),
            &mut |_| {},
        )
        .unwrap();
        let _ = std::fs::remove_file(&warm.destination);

        let job = make_job(frames, "bench");
        let t0 = Instant::now();
        let enc_s = Mutex::new(0.0f64);
        let delivered = run_export(
            &mut renderer,
            &job,
            &Unrestricted,
            &AtomicBool::new(false),
            &mut |p| {
                if p.frames_done == p.frames && p.checked.is_none() {
                    *enc_s.lock().unwrap() = t0.elapsed().as_secs_f64();
                }
            },
        )
        .unwrap();
        let total_s = t0.elapsed().as_secs_f64();
        let encode_s = *enc_s.lock().unwrap();
        let verify_s = (total_s - encode_s).max(0.0);
        eprintln!(
            "BENCH [{mode}] {label:22} ({frames}f): end-to-end {:6.1} fps ({total_s:.2}s) | render+enc {:6.1} fps ({encode_s:.2}s) | verify {verify_s:.2}s | gpu_input={} | {:.1} MB",
            frames as f64 / total_s,
            frames as f64 / encode_s,
            delivered.report.gpu_encoder_input,
            delivered.report.bytes as f64 / 1e6,
        );
        let _ = std::fs::remove_file(&delivered.path);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(target_os = "macos")]
fn reuse_test_document(w: u32, h: u32, dur: f64, static_bg: usize, animated_fg: usize, include_parent_expr: bool) -> pm_model::Document {
    use serde_json::json;
    let mut layers = Vec::new();
    let colors = ["#E83A5E", "#3FA7D6", "#59CD90", "#F2C14E", "#A26BF2", "#FF7F50"];
    // Powermove's `layers` array is in visual top-to-bottom stack order (drawn
    // bottom-to-top), so animated foreground / parent+expr layers sit on top
    // and static background layers sit at the bottom of the stack.
    if include_parent_expr {
        // Animated parent carrying a static child + expression-driven layer:
        // neither must ever serve stale cached draws!
        layers.push(json!({
            "id": "anim_parent",
            "name": "anim parent",
            "type": "null",
            "on": true,
            "from": 0.0,
            "dur": dur,
            "p": {
                "position.x": { "v": 20.0, "kf": [{ "t": 0.0, "v": 20.0 }, { "t": dur, "v": 200.0 }] },
                "position.y": { "v": 60.0, "kf": [] },
                "rotation": { "v": 0.0, "kf": [] },
                "scale.x": { "v": 100.0, "kf": [] },
                "scale.y": { "v": 100.0, "kf": [] },
            }
        }));
        layers.push(json!({
            "id": "static_child",
            "name": "static child",
            "type": "solid",
            "parent": "anim_parent",
            "on": true,
            "from": 0.0,
            "dur": dur,
            "d": { "color": "#FFFFFF", "w": 40.0, "h": 40.0 },
            "p": {
                "position.x": { "v": 10.0, "kf": [] },
                "position.y": { "v": 10.0, "kf": [] },
                "opacity": { "v": 100.0, "kf": [] },
                "scale.x": { "v": 100.0, "kf": [] },
                "scale.y": { "v": 100.0, "kf": [] },
                "anchor.x": { "v": 20.0, "kf": [] },
                "anchor.y": { "v": 20.0, "kf": [] },
            }
        }));
        layers.push(json!({
            "id": "expr_layer",
            "name": "expr layer",
            "type": "solid",
            "on": true,
            "from": 0.0,
            "dur": dur,
            "d": { "color": "#00FFCC", "w": 36.0, "h": 36.0 },
            "p": {
                "position.x": { "v": 50.0, "kf": [], "expr": "50 + time * 180" },
                "position.y": { "v": 120.0, "kf": [] },
                "opacity": { "v": 100.0, "kf": [] },
                "scale.x": { "v": 100.0, "kf": [] },
                "scale.y": { "v": 100.0, "kf": [] },
                "anchor.x": { "v": 18.0, "kf": [] },
                "anchor.y": { "v": 18.0, "kf": [] },
            }
        }));
    }
    // Animated foreground layers on top.
    for i in 0..animated_fg {
        let color = colors[(i + 2) % colors.len()];
        let lw = (w / 5) as f64;
        let lh = (h / 5) as f64;
        layers.push(json!({
            "id": format!("fg{i}"),
            "name": format!("anim fg {i}"),
            "type": "solid",
            "on": true,
            "from": 0.0,
            "dur": dur,
            "d": { "color": color, "w": lw, "h": lh },
            "p": {
                "position.x": { "v": 40.0, "kf": [{ "t": 0.0, "v": 40.0 + i as f64 * 25.0 }, { "t": dur, "v": (w as f64) - 40.0 }] },
                "position.y": { "v": (h as f64) * 0.5, "kf": [] },
                "rotation": { "v": 0.0, "kf": [{ "t": 0.0, "v": 0.0 }, { "t": dur, "v": 180.0 }] },
                "opacity": { "v": 90.0, "kf": [] },
                "scale.x": { "v": 100.0, "kf": [] },
                "scale.y": { "v": 100.0, "kf": [] },
                "anchor.x": { "v": lw / 2.0, "kf": [] },
                "anchor.y": { "v": lh / 2.0, "kf": [] },
            }
        }));
    }
    // Static background layers at the bottom of the stack (some entering/leaving
    // mid-comp to verify span boundaries).
    for i in 0..static_bg {
        let color = colors[i % colors.len()];
        let lw = (w / 4) as f64 + (i as f64 * 13.0);
        let lh = (h / 4) as f64 + (i as f64 * 9.0);
        let x0 = ((i * 89 + 40) % w as usize) as f64;
        let y0 = ((i * 61 + 30) % h as usize) as f64;
        let from = if i == 0 && static_bg > 4 {
            dur * 0.4
        } else {
            0.0
        };
        let ldur = if i == 1 && static_bg > 4 {
            dur * 0.6
        } else {
            dur
        };
        layers.push(json!({
            "id": format!("bg{i}"),
            "name": format!("static bg {i}"),
            "type": "solid",
            "on": true,
            "from": from,
            "dur": ldur,
            "d": { "color": color, "w": lw, "h": lh },
            "p": {
                "position.x": { "v": x0, "kf": [] },
                "position.y": { "v": y0, "kf": [] },
                "rotation": { "v": (i as f64) * 7.0, "kf": [] },
                "opacity": { "v": 75.0, "kf": [] },
                "scale.x": { "v": 100.0, "kf": [] },
                "scale.y": { "v": 100.0, "kf": [] },
                "anchor.x": { "v": lw / 2.0, "kf": [] },
                "anchor.y": { "v": lh / 2.0, "kf": [] },
            }
        }));
    }
    let doc = json!({
        "id": "reuse-root",
        "compId": "reuse-root",
        "w": w,
        "h": h,
        "dur": dur,
        "fps": 24,
        "fpsRational": [24, 1],
        "bg": { "type": "solid", "color": "#14161C" },
        "colorDepth": 16,
        "layers": layers,
        "assets": {},
        "comps": {},
    });
    pm_model::Document::new(Some(pm_model::json::parse(&doc.to_string()).unwrap()), 1)
}

#[cfg(target_os = "macos")]
#[test]
fn export_reuse_equals_cold_export_bit_for_bit() {
    use pm_export::pipeline::test_sinks::MemorySink;
    use pm_export::render::{ExportJob, MediaPaths, Unrestricted, plan_export, render_frame, run_export_into};
    use pm_protocol::color::{OutputColor, Precision, QuickTimeTag};
    use pm_protocol::common::{FrameRate, Size, TICKS_PER_SECOND, TickRange, Ticks};
    use pm_protocol::priority::{
        AlphaOutput as WireAlpha, ExportFormat, ExportSettings, ProResProfile as WireProRes,
        QualityTier,
    };
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;

    let cases = [
        (
            "static_bg_plus_anim_parent_expr",
            12usize,
            3usize,
            true,
            ExportFormat::ProRes {
                profile: WireProRes::Hq,
            },
        ),
        (
            "static_hold_3_layers_dithered",
            3usize,
            0usize,
            false,
            ExportFormat::H264,
        ),
    ];

    for (name, bg, fg, parent_expr, format) in cases {
        let doc = Arc::new(reuse_test_document(240, 144, 1.0, bg, fg, parent_expr));
        let job = ExportJob {
            document: doc.clone(),
            composition: "reuse-root".into(),
            settings: ExportSettings {
                format,
                alpha: WireAlpha::None,
                quality: QualityTier::High,
                size: Size::new(240, 144),
                frame_rate: FrameRate::new(24, 1),
                range: TickRange {
                    start: Ticks::ZERO,
                    end: Ticks::new(TICKS_PER_SECOND / 2).unwrap(), // 12 frames
                },
                audio: false,
                audio_index_playhead: None,
                motion_blur: false,
                color: OutputColor::Rec709QuickTime {
                    candidate: QuickTimeTag::Cicp1_13_1,
                },
                precision: Precision::Float16,
                dither: true,
                draft_from_proxies: false,
                delivery: Default::default(),
            },
            media: Arc::new(MediaPaths::default()),
            destination: std::env::temp_dir().join(format!("reuse-{name}.mov")),
            overwrite: pm_export::Overwrite::Replace,
            mode: Some(0o600),
            seed: 1,
        };

        // 1. Run with Wave 2a export reuse active (production `run_export_into`).
        let mut r_reuse = pm_render::Renderer::headless().unwrap();
        let reuse_out = run_export_into(
            &mut r_reuse,
            &job,
            plan_export(&job).unwrap(),
            MemorySink::default(),
            &Unrestricted,
            &AtomicBool::new(false),
            &mut |_| {},
        )
        .unwrap();
        let stats = r_reuse.draw_reuse_stats();
        assert!(
            stats.prefix_frames >= 8,
            "{name}: expected export GPU FramePrefix hits, got {stats:?}"
        );
        assert!(
            stats.reused > 0,
            "{name}: expected export DrawReuse hits, got {stats:?}"
        );

        // 2. Run cold (no export reuse: render each frame one-off with fresh
        //    renderer + GPU compact convert would match; easiest way without
        //    mutating process env is calling `render_frame` per frame into GPU
        //    convert or comparing each frame's `render_frame` RGBA bit-for-bit!).
        let plan = plan_export(&job).unwrap();
        let mut r_cold = pm_render::Renderer::headless().unwrap();
        let mut r_reuse_raw = pm_render::Renderer::headless().unwrap();
        r_reuse_raw.begin_export_reuse();
        for n in 0..plan.spec.frames {
            let t = plan.timeline.tick(n);
            let cold = render_frame(
                &mut r_cold,
                &plan.document,
                &job.composition,
                t,
                &plan.request,
                &job.media,
                &Unrestricted,
                0,
                &AtomicBool::new(false),
            )
            .unwrap();
            // Render with reuse active via `render_frame_reusing` (does not clear export_reuse).
            let reused = pm_export::render::render_frame_reusing(
                &mut r_reuse_raw,
                &plan.document,
                &job.composition,
                t,
                &plan.request,
                &job.media,
                &Unrestricted,
                0,
                &AtomicBool::new(false),
            )
            .unwrap();
            assert_eq!(
                reused.rgba, cold.rgba,
                "{name} frame {n}: export reuse RGBA must be 100% bit-for-bit identical to cold render"
            );
        }
        r_reuse_raw.end_export_reuse();

        // Confirm dither still varies across consecutive frames of a static hold!
        if fg == 0 {
            assert_ne!(
                reuse_out.frames[0].planes, reuse_out.frames[1].planes,
                "{name}: dithered static hold must still advance dither seed per frame"
            );
        }
    }
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "Wave 2 reuse & VT pool A/B benchmark: run in release with --ignored --nocapture"]
fn bench_wave2_reuse_export() {
    use pm_export::render::{ExportJob, MediaPaths, Unrestricted, run_export};
    use pm_protocol::color::{OutputColor, Precision, QuickTimeTag};
    use pm_protocol::common::{FrameRate, Size, TICKS_PER_SECOND, TickRange, Ticks};
    use pm_protocol::priority::{
        AlphaOutput as WireAlpha, Container as WireContainer, ExportFormat, ExportSettings,
        ProResProfile as WireProRes, QualityTier,
    };
    use std::sync::{Arc, Mutex};
    use std::sync::atomic::AtomicBool;
    use std::time::Instant;

    let dir = std::env::temp_dir().join(format!("pm-export-w2-bench-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut renderer = pm_render::Renderer::headless().unwrap();
    let qt = OutputColor::Rec709QuickTime {
        candidate: QuickTimeTag::Cicp1_13_1,
    };

    let mode = if std::env::var_os("PM_EXPORT_NO_REUSE").as_deref() == Some(std::ffi::OsStr::new("1")) {
        "reuse=OFF"
    } else {
        "reuse=ON"
    };

    let cases: Vec<(&str, pm_model::Document, ExportFormat, &str)> = vec![
        (
            "4K 24bg+4fg ProRes HQ",
            reuse_test_document(3840, 2160, 2.5, 24, 4, false),
            ExportFormat::ProRes {
                profile: WireProRes::Hq,
            },
            "mov",
        ),
        (
            "4K 24bg+4fg H.264 40M",
            reuse_test_document(3840, 2160, 2.5, 24, 4, false),
            ExportFormat::H264,
            "mp4",
        ),
        (
            "4K 12-layer Hold H.264",
            reuse_test_document(3840, 2160, 2.5, 12, 0, false),
            ExportFormat::H264,
            "mp4",
        ),
        (
            "4K 12-layer Hold HEVC10",
            reuse_test_document(3840, 2160, 2.5, 12, 0, false),
            ExportFormat::Hevc {
                ten_bit: true,
                container: WireContainer::Mp4,
            },
            "mp4",
        ),
        (
            "4K 18-anim ProRes 4444",
            bench_document(3840, 2160, 2.5, false),
            ExportFormat::ProRes {
                profile: WireProRes::P4444,
            },
            "mov",
        ),
    ];

    for (label, doc, format, ext) in cases {
        let comp = if label.contains("18-anim") {
            "bench-root"
        } else {
            "reuse-root"
        };
        let doc = Arc::new(doc);
        let frames = 48u64;
        let make_job = |n: u64, name: &str| ExportJob {
            document: doc.clone(),
            composition: comp.into(),
            settings: ExportSettings {
                format,
                alpha: WireAlpha::None,
                quality: QualityTier::Max,
                size: Size::new(3840, 2160),
                frame_rate: FrameRate::new(24, 1),
                range: TickRange {
                    start: Ticks::ZERO,
                    end: Ticks::new((n as i64) * TICKS_PER_SECOND / 24).unwrap(),
                },
                audio: false,
                audio_index_playhead: None,
                motion_blur: false,
                color: qt,
                precision: Precision::Float16,
                dither: true,
                draft_from_proxies: false,
                delivery: Default::default(),
            },
            media: Arc::new(MediaPaths::default()),
            destination: dir.join(format!("{name}.{ext}")),
            overwrite: pm_export::Overwrite::Replace,
            mode: Some(0o600),
            seed: 1,
        };
        let warm = make_job(2, "warm");
        let _ = run_export(
            &mut renderer,
            &warm,
            &Unrestricted,
            &AtomicBool::new(false),
            &mut |_| {},
        )
        .unwrap();
        let _ = std::fs::remove_file(&warm.destination);

        let job = make_job(frames, "bench");
        let t0 = Instant::now();
        let enc_s = Mutex::new(0.0f64);
        let delivered = run_export(
            &mut renderer,
            &job,
            &Unrestricted,
            &AtomicBool::new(false),
            &mut |p| {
                if p.frames_done == p.frames && p.checked.is_none() {
                    *enc_s.lock().unwrap() = t0.elapsed().as_secs_f64();
                }
            },
        )
        .unwrap();
        let total_s = t0.elapsed().as_secs_f64();
        let encode_s = *enc_s.lock().unwrap();
        let verify_s = (total_s - encode_s).max(0.0);
        eprintln!(
            "W2 [{mode}] {label:24} ({frames}f): e2e {:6.1} fps ({total_s:.2}s) | render+enc {:6.1} fps ({encode_s:.2}s) | verify {verify_s:.2}s | gpu={}",
            frames as f64 / total_s,
            frames as f64 / encode_s,
            delivered.report.gpu_encoder_input,
        );
        let _ = std::fs::remove_file(&delivered.path);
    }
    let _ = std::fs::remove_dir_all(&dir);
}
#[cfg(target_os = "linux")]
#[test]
fn compact_420_matches_cpu_with_padding_and_both_chroma_filters() {
    let gpu = pm_gpu::Gpu::new("compact conversion").unwrap();
    eprintln!("adapter {}", gpu.info.name);
    let mut conv = GpuConverter::new(&gpu.device, &gpu.queue);
    let (width, height) = (958, 538);
    let pq = ColorTags::Rec2100Pq {
        white_nits: 203,
        metadata: None,
    };
    let hlg = ColorTags::Rec2100Hlg {
        white_nits: 203,
        peak_nits: 1000,
        metadata: None,
        dolby_vision: false,
    };
    let mut passed = true;
    for (format, tags) in [
        (InputFormat::V420, ColorTags::Rec709QuickTime),
        (InputFormat::X420, ColorTags::Rec709Broadcast),
        (InputFormat::X420, hlg),
        (InputFormat::X420, pq),
    ] {
        let rgba = make_test_picture(width, height, false, tags.is_hdr());
        let (texture, view) = upload_rgba32f(&gpu.device, &gpu.queue, width, height, &rgba);
        for (slot, chroma) in [Chroma::Filtered, Chroma::Footage].into_iter().enumerate() {
            let job = GpuConvertJob {
                format,
                width,
                height,
                tags,
                chroma,
                dither: true,
                frame: 319,
                working: if tags.is_hdr() {
                    WorkingEncoding::Linear
                } else {
                    WorkingEncoding::Standard
                },
                alpha: AlphaOutput::None,
            };
            for (w, h) in [(width - 1, height), (width, height - 1)] {
                let odd = GpuConvertJob {
                    width: w,
                    height: h,
                    ..job
                };
                assert!(
                    conv.submit_compact(&gpu.device, &gpu.queue, slot, &view, &odd, None)
                        .is_err()
                );
            }
            let sub = conv
                .submit_compact(&gpu.device, &gpu.queue, slot, &view, &job, Some(96))
                .unwrap();
            wait_done(&gpu.device, &sub.done);
            let (light, preview) = conv.finish_iosurface_aux(&gpu.device, &sub).unwrap();
            assert_eq!(light.is_some(), tags.is_hdr());
            assert!(preview.is_some());
            let got = conv.finish_compact(&gpu.device, &sub, light).unwrap();
            got.validate().unwrap();
            let reference =
                pm_export::gpu_convert::convert_on_cpu(&gpu.device, &gpu.queue, &texture, &job)
                    .unwrap();
            let (max, count, total) = max_diff(&got, &reference);
            eprintln!("{format:?} {tags:?} {chroma:?}: {count}/{total} differ, worst {max}");
            passed &= max <= 1 && count * 10000 < total;
        }
    }
    assert!(passed);
}
