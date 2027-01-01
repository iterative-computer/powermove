//! The vendored wgpu's word of a pipeline being made (`third_party/wgpu/POWERMOVE.md`).
use pm_gpu::Gpu;
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[test]
fn a_pipeline_is_told_of_when_it_begins_and_when_it_is_there() {
    let gpu = Gpu::new("pipeline watch").unwrap();
    let told = Arc::new(Mutex::new(Vec::<(String, Option<Duration>)>::new()));
    let to = told.clone();
    wgpu::watch_pipelines(move |label, took| to.lock().unwrap().push((label.into(), took)));
    wgpu::watch_pipelines(|_, _| panic!("the first one stays"));
    let module = gpu.device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: None,
        source: wgpu::ShaderSource::Wgsl("@compute @workgroup_size(1) fn main() {}".into()),
    });
    let _pipeline = gpu.device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: Some("nothing"),
        layout: None,
        module: &module,
        entry_point: Some("main"),
        compilation_options: Default::default(),
        cache: None,
    });
    let told = told.lock().unwrap();
    assert!(matches!(&told[..], [(a, None), (b, Some(_))] if a == "nothing" && b == "nothing"), "{told:?}");
}
