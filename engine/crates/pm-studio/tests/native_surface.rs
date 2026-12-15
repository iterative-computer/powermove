//! Native viewers reuse a resolved GPU image across compositor layer targets.
use pm_studio::{gpu::{Renderer,PresentTarget},scene::preset};
use std::cell::Cell;
fn target(r:&Renderer,w:u32,h:u32)->wgpu::Texture {
    r.device().create_texture(&wgpu::TextureDescriptor {
        label:Some("native surface regression"),size:wgpu::Extent3d{width:w,height:h,depth_or_array_layers:1},
        mip_level_count:1,sample_count:1,dimension:wgpu::TextureDimension::D2,format:wgpu::TextureFormat::Rgba8Unorm,
        usage:wgpu::TextureUsages::COPY_SRC|wgpu::TextureUsages::COPY_DST|wgpu::TextureUsages::RENDER_ATTACHMENT,view_formats:&[],
    })
}
fn read(r:&Renderer,t:&wgpu::Texture)->Vec<u8>{
    let stride=(t.width()*4).div_ceil(256)*256;
    let buffer=r.device().create_buffer(&wgpu::BufferDescriptor{label:None,size:u64::from(stride)*u64::from(t.height()),usage:wgpu::BufferUsages::COPY_DST|wgpu::BufferUsages::MAP_READ,mapped_at_creation:false});
    let mut encoder=r.device().create_command_encoder(&Default::default());
    encoder.copy_texture_to_buffer(t.as_image_copy(),wgpu::TexelCopyBufferInfo{buffer:&buffer,layout:wgpu::TexelCopyBufferLayout{offset:0,bytes_per_row:Some(stride),rows_per_image:Some(t.height())}},t.size());
    r.queue().submit([encoder.finish()]);
    buffer.slice(..).map_async(wgpu::MapMode::Read,|r|r.unwrap());
    r.device().poll(wgpu::PollType::wait_indefinitely()).unwrap();
    let mapped=buffer.slice(..).get_mapped_range().unwrap();
    mapped.chunks_exact(stride as usize).flat_map(|row|row[..t.width() as usize*4].iter().copied()).collect()
}
#[test]
fn prepared_layers_share_one_filter_and_preserve_their_masks(){
    let mut r=Renderer::new(128,72).unwrap();
    let scene=preset("chrome","blue",0.).unwrap();
    r.set_scene(&scene,&scene.prepare());r.set_void(None);r.trace(8,6,true,64);
    let calls=Cell::new(0);
    r.prepare_frame(0,Some(&|_,_,_,_|{calls.set(calls.get()+1);Ok(())})).unwrap();
    let mut images=vec![];
    for layer in [0,1]{
        let t=target(&r,128,72);let view=t.create_view(&Default::default());
        r.present_frame(PresentTarget{view:&view,format:t.format(),layer:Some(layer),include_void:false,flip_y:false});
        images.push(read(&r,&t));
    }
    assert_eq!(calls.get(),1,"guide/beauty filtering is once per frame");
    assert!(images.iter().all(|im|im.chunks_exact(4).any(|p|p[3]>0)));
    assert!(images[0].chunks_exact(4).zip(images[1].chunks_exact(4)).all(|(a,b)|a[3]==0||b[3]==0));
    assert_eq!(r.samples,8);
    assert_eq!(r.prepare_frame(0,Some(&|_,_,_,_|Err("denoiser failed".into()))).unwrap_err(),"denoiser failed");
}
#[cfg(all(feature="metalfx",target_os="macos"))]
#[test]
fn metalfx_in_process_texture_is_retained_and_flips_without_readback(){
    let mut r=Renderer::new(64,36).unwrap();let scene=preset("hero","blue",0.).unwrap();
    r.set_scene(&scene,&scene.prepare());
    assert!(r.queue_live_trace(3,6).is_err());
    assert_eq!(r.samples,0);
    r.live=true;r.queue_live_trace(3,6).unwrap();
    let (source,_)=r.finish_metalfx_texture(128,72,false,false).unwrap();
    let timings=r.timings;
    assert!(timings.trace_deferred);
    assert!(timings.trace_ms>0. && timings.guides_ms>0. && timings.metalfx_ms>0. && timings.post_ms>0.);
    assert_eq!(timings.denoise_ms,0.,"Live never invokes CPU OIDN");
    assert!(timings.metalfx_deferred);
    assert!(timings.metalfx_gpu_ms.is_finite() && timings.metalfx_gpu_ms>=0.);
    let retained=target(&r,128,72);let mut encoder=r.device().create_command_encoder(&Default::default());
    encoder.copy_texture_to_texture(source.as_image_copy(),retained.as_image_copy(),source.size());r.queue().submit([encoder.finish()]);
    let a=read(&r,&retained);
    let (flipped,_)=r.finish_metalfx_texture(128,72,true,true).unwrap();let b=read(&r,&flipped);
    assert_eq!(r.timings.guides_ms,timings.guides_ms,"layer masking reuses guides");
    assert_eq!(r.timings.metalfx_ms,timings.metalfx_ms,"layer masking reuses MetalFX");
    assert!(r.timings.post_ms>timings.post_ms);
    assert!(a.chunks_exact(4).any(|p|p[0]!=p[1]));
    assert_eq!(a.chunks_exact(128*4).rev().flatten().copied().collect::<Vec<_>>(),b);
    assert_eq!(a,read(&r,&retained),"later layers must not replace the retained image");
    r.trace(1,3,true,6);
    assert_eq!(r.timings.metalfx_ms,0.,"new trace retires previous stage timings");
}


#[cfg(all(feature="metalfx",target_os="macos"))]
#[test]
fn queued_metalfx_matches_waited_frames_across_animation_and_resize() {
    fn sequence(wait:bool, synchronous_init:bool)->Vec<Vec<u8>> {
        let mut r=Renderer::new(64,36).unwrap();
        r.synchronous_metalfx_init = synchronous_init;
        let mut retained=vec![];
        let mut scene=preset("hero","blue",0.).unwrap();r.set_scene(&scene,&scene.prepare());
        for frame in 0..24 {
            let (w,h)=if frame/6%2==0 {(64,36)}else{(80,45)};
            r.resize(w,h).unwrap();
            scene.camera.position.x+=(frame as f32*0.17).sin()*0.02;
            r.set_camera(&scene);r.live=true;r.queue_live_trace(3,6).unwrap();
            let (image,_)=if wait {r.finish_metalfx_texture_waited(w*2,h*2,false,false)}else{r.finish_metalfx_texture(w*2,h*2,false,false)}.unwrap();
            let copy=target(&r,w*2,h*2);let mut encoder=r.device().create_command_encoder(&Default::default());
            encoder.copy_texture_to_texture(image.as_image_copy(),copy.as_image_copy(),image.size());r.queue().submit([encoder.finish()]);retained.push(copy);
        }
        retained.iter().map(|t|read(&r,t)).collect()
    }
    // Each resize can start a new interim scaler, even after a warm-up run.
    // Exercise both interactive startup paths. For submission parity, hold
    // scaler initialization fixed while still queueing frames asynchronously.
    let startup = sequence(true, false);
    let startup_queued = sequence(false, false);
    let waited = sequence(true, true);
    let queued = sequence(false, true);
    let control = sequence(true, true);
    for (i,(a,b)) in waited.iter().zip(&queued).enumerate() {
        assert_eq!(a.len(),b.len());
        for (path, cold) in [("waited", &startup[i]), ("queued", &startup_queued[i])] {
            assert_eq!(a.len(), cold.len());
            let cold_rms = (a.iter().zip(cold).map(|(&x, &y)| f32::from(x.abs_diff(y)).powi(2))
                .sum::<f32>() / a.len() as f32).sqrt();
            let cold_max = a.iter().zip(cold).map(|(&x, &y)| x.abs_diff(y)).max().unwrap();
            eprintln!("METALFX_STARTUP frame={i} path={path} max_lsb={cold_max} rms_lsb={cold_rms}");
            assert!(cold_rms < 0.5, "first-use {path} frame {i}: RMS {cold_rms}, max {cold_max}");
        }
        let differences:Vec<_>=a.iter().zip(b).map(|(a,b)|(*a as f32-*b as f32).abs()).collect();
        let max=differences.iter().copied().fold(0.,f32::max);let rms=(differences.iter().map(|d|d*d).sum::<f32>()/differences.len() as f32).sqrt();
        let control_error:Vec<_>=a.iter().zip(&control[i]).map(|(a,b)|(*a as f32-*b as f32).abs()).collect();
        let control_max=control_error.iter().copied().fold(0.,f32::max);
        let control_rms=(control_error.iter().map(|d|d*d).sum::<f32>()/control_error.len() as f32).sqrt();
        eprintln!("METALFX_QUEUE frame={i} max_lsb={max} rms_lsb={rms} waited_control_max={control_max} waited_control_rms={control_rms}");
        // Bound both absolute error and drift relative to a second waited run.
        assert!(rms<0.5 && max<=8. && rms<=0.25f32.max(control_rms*2.) && max<=4f32.max(control_max*2.),"queued frame {i}: RMS {rms}, max {max}");
    }
}

#[cfg(all(feature = "metalfx", target_os = "macos"))]
#[test]
fn metalfx_partial_coverage_respects_transparency_and_replaced_backdrops() {
    use pm_studio::{
        math::{Vec3, v3},
        mesh,
        scene::{Camera, Material, Object},
    };

    let mut r = Renderer::new(320, 180).unwrap();
    let mut scene = preset("hero", "blue", 0.).unwrap();
    scene.meters_per_unit = 0.1;
    scene.camera = Camera::lens(v3(0., 0., 5.), Vec3::ZERO, 35., 2.);
    scene.camera.focus = Some(v3(0., 0., 4.));
    scene.shadow_catcher = false;
    scene.backdrop = Vec3::splat(0.96);
    scene.environment = (Vec3::ZERO, Vec3::ZERO);
    scene.lights.clear();
    scene.objects = vec![Object {
        mesh: mesh::sphere(Vec3::ZERO, 0.7, 24, 48),
        material: 0,
    }];
    scene.materials = vec![Material {
        specular: 0.,
        ..Material::dielectric(Vec3::ZERO, 0.7)
    }];
    r.set_scene(&scene, &scene.prepare());
    // No illumination, emission or specular response. The defocused edge
    // must have fractional coverage while remaining black over transparency.
    r.set_void(None);
    let (clear, _) = r.render_instant_metalfx(640, 360, 2, 2, 1, true).unwrap();
    let partial = clear.chunks_exact(4).filter(|p| (1..255).contains(&p[3])).count();
    assert!(partial > 1000);
    assert!(clear.chunks_exact(4).all(|p| p[..3].iter().all(|&c| c <= 2)));

    // Recompose the same traced samples. Reusing an opaque resolve after
    // another change would bake its color into the transparent edge.
    r.instant_neural = true;
    r.set_void(Some([0.1, 0.4, 0.8]));
    let (blue, _) = r.finish_metalfx(640, 360, true, None).unwrap();
    assert!(blue[..4].iter().zip([26, 102, 204, 255]).all(|(a, b)| a.abs_diff(b) <= 2));
    r.set_void(None);
    let (texture, _) = r.finish_metalfx_texture_waited(640, 360, true, false).unwrap();
    let again = read(&r, &texture);
    assert!(again.chunks_exact(4).all(|p| p[..3].iter().all(|&c| c <= 2)));
    assert!(again.iter().skip(3).step_by(4).zip(clear.iter().skip(3).step_by(4))
        .all(|(a, b)| a.abs_diff(*b) <= 1));
}

#[cfg(all(feature = "metalfx", target_os = "macos"))]
#[test]
fn upscaled_transparent_silhouettes_belong_to_exactly_one_layer() {
    use pm_studio::{
        math::{Vec3, v3},
        mesh,
        scene::{Camera, Material, Object},
    };
    let mut r = Renderer::new(256, 144).unwrap();
    let mut scene = preset("hero", "blue", 0.).unwrap();
    scene.shadow_catcher = false;
    scene.environment = (Vec3::ZERO, Vec3::ZERO);
    scene.lights.clear();
    scene.meters_per_unit = 0.1;
    scene.camera = Camera::lens(v3(0., 0., 5.), Vec3::ZERO, 35., 2.);
    scene.objects.clear();
    scene.materials.clear();
    for (x, emission) in [(-0.81, v3(0.75, 0., 0.)), (0.81, v3(0., 0., 0.75))] {
        scene.objects.push(Object {
            mesh: mesh::sphere(v3(x, 0., 0.), 0.68, 24, 48),
            material: scene.materials.len(),
        });
        scene.materials.push(Material {
            emission,
            specular: 0.,
            ..Material::dielectric(Vec3::ZERO, 0.65)
        });
    }
    r.set_scene(&scene, &scene.prepare());
    r.instant_neural = true;
    // Uneven scaling can put an almost fully covered output pixel over
    // an empty nearest tap. Large defocus also produces isolated hits.
    for (w, h, z) in [(449, 253, 0.), (512, 288, 4.)] {
        scene.camera.focus = Some(v3(0., 0., z));
        r.set_camera(&scene);
        r.set_void(None);
        r.set_output_mask(None, true);
        let (whole, _) = r.render_instant_metalfx(w, h, 2, 2, 1, true).unwrap();
        r.set_output_all_objects(false);
        let combined = r.finish_metalfx(w, h, true, None).unwrap().0;
        r.set_output_mask(Some(0), false);
        let left = r.finish_metalfx(w, h, true, None).unwrap().0;
        r.set_output_mask(Some(1), false);
        let right = r.finish_metalfx(w, h, true, None).unwrap().0;
        assert!(left.chunks_exact(4).any(|p| p[0] > 128));
        assert!(right.chunks_exact(4).any(|p| p[2] > 128));
        for (i, pixel) in whole.chunks_exact(4).enumerate() {
            let a = &left[4 * i..4 * i + 4];
            let b = &right[4 * i..4 * i + 4];
            assert!(a[3] == 0 || b[3] == 0, "duplicate owner at {i}");
            assert_eq!(if a[3] > 0 { a } else { b }, pixel, "lost coverage at {i}");
            assert_eq!(&combined[4 * i..4 * i + 4], pixel, "combined mask at {i}");
        }
    }
}

#[cfg(all(feature = "metalfx", target_os = "macos"))]
#[test]
fn transparent_edge_tracks_camera_motion_at_single_and_split_exposures() {
    use pm_studio::{math::{Vec3, v3}, mesh::Mesh, scene::{Camera, Material, Object}};

    // Integrate alpha across each scanline. The area to the left of a
    // straight edge gives its exact position, including subpixel coverage.
    let (w, h) = (96, 54);
    let mut r = Renderer::new(w, h).unwrap();
    let mut scene = preset("hero", "blue", 0.).unwrap();
    scene.shadow_catcher = false;
    scene.camera = Camera::lens(v3(0., 0., 5.), Vec3::ZERO, 50., 0.);
    scene.lights.clear();
    scene.environment = (Vec3::ZERO, Vec3::ZERO);
    scene.materials = vec![Material::dielectric(Vec3::ZERO, 0.7)];
    let slope = 0.7;
    scene.objects = vec![Object {
        material: 0,
        mesh: Mesh {
            positions: vec![
                v3(-10., -10., 0.), v3(10. * slope, -10., 0.),
                v3(-10. * slope, 10., 0.), v3(-10., 10., 0.),
            ],
            normals: vec![v3(0., 0., 1.); 4],
            uvs: vec![[0., 0.]; 4],
            indices: vec![[0, 1, 2], [0, 2, 3]],
            ..Default::default()
        },
    }];
    r.set_scene(&scene, &scene.prepare());
    let scale = 10. * (scene.camera.fov.to_radians() * 0.5).tan() / h as f32;
    for spp in [2, 6] {
        let mut previous = vec![0.; (2 * h) as usize];
        let mut squared = 0.;
        let mut count = 0;
        for frame in 0..16 {
            let offset = (frame as f32 - 8.) * 0.23;
            scene.camera.position.x = -offset * scale;
            scene.camera.target.x = scene.camera.position.x;
            r.set_camera(&scene);
            r.set_void(None);
            let (data, _) = r.render_instant_metalfx(w * 2, h * 2, spp, 2, 1, frame == 0).unwrap();
            for (y, row) in data.chunks_exact(8 * w as usize).enumerate() {
                let position = row.chunks_exact(4).map(|p| f32::from(p[3])).sum::<f32>() / 255.;
                let expected = w as f32 + 2. * offset + (y as f32 + 0.5 - h as f32) * slope;
                let error = position - expected;
                if frame > 0 {
                    squared += (error - previous[y]).powi(2);
                    count += 1;
                }
                previous[y] = error;
            }
            if frame == 0 {
                // Public render helpers have restored the original mode by now.
                // Reusing their masks must still honor the entire exposure.
                r.set_output_all_objects(false);
                let masked = r.finish_metalfx(w * 2, h * 2, true, None).unwrap().0;
                assert!(masked.iter().skip(3).step_by(4).eq(data.iter().skip(3).step_by(4)));
                r.set_output_mask(None, true);
            }
        }
        let rms = (squared / count as f32).sqrt();
        eprintln!("Transparent edge frame-change RMS {rms} px at {spp} spp");
        assert!(rms < 0.65, "transparent edge shimmer {rms} px at {spp} spp");
    }
}
