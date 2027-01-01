//! What a driver takes to make the pass that reads stills and video: seconds
//! on Vulkan, in the middle of the first picture unless a host has it made
//! before (`Renderer::prewarm_source`). Run with `--nocapture` for the times.
use pm_protocol::color::Precision;
use std::time::Instant;
use wgpu::TextureFormat::{Rgba8Unorm, Rgba16Float};

/// A device's pipelines, `kept` from an earlier one where the driver can.
fn device(kept: Option<&[u8]>) -> (pm_gpu::Gpu, Option<wgpu::PipelineCache>) {
    let gpu = pm_gpu::Gpu::new("source pass").unwrap();
    let keeps = gpu.device.features().contains(wgpu::Features::PIPELINE_CACHE);
    let cache = keeps.then(|| {
        // SAFETY: the data is what this driver gave this process.
        unsafe {
            gpu.device
                .create_pipeline_cache(&wgpu::PipelineCacheDescriptor {
                    label: None,
                    data: kept,
                    fallback: true,
                })
        }
    });
    if let Some(cache) = &cache {
        gpu.device.set_pipeline_cache(cache.clone());
    }
    (gpu, cache)
}

#[test]
fn the_source_pass_is_made_once_and_can_be_kept() {
    let make = |what: &str, kept: Option<&[u8]>| {
        let (gpu, cache) = device(kept);
        let renderer = pm_render::Renderer::new(gpu.device.clone(), gpu.queue.clone());
        let before = gpu.device.cached_pipelines();
        for format in [Rgba16Float, Rgba8Unorm] {
            let started = Instant::now();
            renderer.prewarm_source(format).expect("not made yet")();
            eprintln!("{} {what} {format:?}: {:?}", gpu.info.name, started.elapsed());
            assert!(renderer.prewarm_source(format).is_none(), "made once");
        }
        if cache.is_some() {
            assert_eq!(gpu.device.cached_pipelines() - before, 2);
        }
        cache.and_then(|cache| cache.get_data())
    };
    if let Some(kept) = make("anew", None) {
        eprintln!("kept: {} bytes", kept.len());
        make("kept", Some(&kept));
    }
}

/// The plain pass is there long before the whole one, which follows it.
#[test]
fn the_plain_source_pass_comes_first() {
    let (gpu, _) = device(None);
    let mut renderer = pm_render::Renderer::new(gpu.device.clone(), gpu.queue.clone());
    renderer.set_plain_sources(true);
    let before = gpu.device.cached_pipelines();
    let started = Instant::now();
    let times = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = times.clone();
    wgpu::watch_pipelines(move |label, took| {
        if label == "pm-render source" && let Some(took) = took {
            seen.lock().unwrap().push((started.elapsed(), took));
        }
    });
    renderer.prewarm_source(Rgba8Unorm).expect("not made yet")();
    eprintln!("{} (there, took): {:?}", gpu.info.name, times.lock().unwrap());
    if gpu.device.features().contains(wgpu::Features::PIPELINE_CACHE) {
        eprintln!("{} pipelines", gpu.device.cached_pipelines() - before);
    }
}

/// Both at once take as long as the slower one, where the driver lets them.
#[test]
fn two_source_passes_are_made_side_by_side() {
    let (gpu, _) = device(None);
    let renderer = pm_render::Renderer::new(gpu.device.clone(), gpu.queue.clone());
    let started = Instant::now();
    std::thread::scope(|scope| {
        for format in [Rgba16Float, Rgba8Unorm] {
            scope.spawn(renderer.prewarm_source(format).expect("not made yet"));
        }
    });
    eprintln!("{} both at once: {:?}", gpu.info.name, started.elapsed());
}

#[test]
fn only_a_composition_with_stills_or_video_needs_it() {
    let document = |layers: &str| {
        let text = format!(
            r#"{{"id":"P","compId":"C","name":"T","w":320,"h":180,"fps":30,"dur":1,"layers":[{layers}],"comps":{{}},"assets":{{}},"params":{{}}}}"#
        );
        pm_model::Document::new(Some(pm_model::json::parse(&text).unwrap()), 1)
    };
    let formats = |layers: &str| pm_render::Renderer::source_formats(&document(layers), "C");
    assert!(formats(r#"{"id":"a","type":"shape","from":0,"dur":1}"#).is_empty());
    let video = formats(r#"{"id":"a","type":"video","from":0,"dur":1}"#);
    assert_eq!(
        video,
        [pm_gpu::working_format(Precision::Float16), Rgba8Unorm]
    );
}
