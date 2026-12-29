//! In a process of its own: the memory a Metal device has given out is counted
//! for all of a process.
#![cfg(all(feature = "oidn", target_os = "macos"))]
use objc2_metal::{MTLCreateSystemDefaultDevice, MTLDevice};
use pm_studio::oidn::{Denoiser, DevicePreference};

/// Open Image Denoise's own Metal filters hold 2 to 7 GB for this.
#[test]
fn a_full_hd_picture_is_denoised_in_a_few_hundred_megabytes() {
    let metal = MTLCreateSystemDefaultDevice().unwrap();
    let mib = || metal.currentAllocatedSize() / (1 << 20);
    let (w, h) = (1920, 1080);
    let mut color: Vec<f32> = (0..w * h * 4).map(|i| (i * 7919 % 1009) as f32 / 1009.).collect();
    let albedo = vec![0.5; w * h * 4];
    let normal: Vec<f32> = [0., 0., 1., 0.].repeat(w * h);
    let denoiser = Denoiser::new_with_device(DevicePreference::Metal).unwrap();
    let before = mib();
    denoiser.run(&mut color, &albedo, &normal, 4, w, h).unwrap();
    let held = mib() - before;
    drop(denoiser);
    // 103 MiB of it are the picture and its guides.
    assert!(held < 360, "{held} MiB");
    assert!(mib() < before + 16, "{} MiB stay", mib() - before);
}
