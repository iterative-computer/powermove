//! The vendored naga leaves out what a pipeline's constants switch off
//! (`third_party/naga/POWERMOVE.md`). Each case runs twice: with its switches
//! as constants, and read from memory, where nothing can be left out. The
//! answers must be the same.
use pm_gpu::Gpu;

/// Functions the cases call: switches asked as the tracer asks them.
const CALLED: &str = "
fn on(bit: u32) -> bool { return (switches() & bit) != 0u; }
fn off(bit: u32) -> bool { return !on(bit); }
fn either(a: u32, b: u32) -> bool { if (on(a)) { return true; } return on(b); }
fn kind() -> u32 { var k = 0u; if (on(1u)) { k = 1u; } if (on(2u)) { k = k | 2u; } return k; }
fn bump(at: ptr<function, u32>) -> bool { *at += 1u; return true; }
fn many(x: u32) -> u32 { var s = x; for (var i = 0u; i < 9u; i++) { s = s * 31u + i; } return s; }
";

const CASES: &[(&str, &str)] = &[
    ("a branch", "if (on(1u)) { r = many(x); } else { r = x + 1u; }"),
    ("negated", "if (off(1u)) { r = many(x); }"),
    ("either", "if (either(1u, 4u)) { r = many(x); } else { r = 3u; }"),
    ("with what isn't known", "if (on(1u) && x > 3u) { r = 1u; } else if (on(2u) || x > 5u) { r = 2u; }"),
    ("a kind", "switch kind() { case 0u: { r = 5u; } case 1u: { r = many(x); } case 2u: { r = 7u; } default: { r = 8u; } }"),
    ("kept in a let", "let held = on(2u); if (held) { r = x; } if (!held) { r += 9u; }"),
    ("a select", "r = select(x, 7u, select(on(1u), on(2u), on(4u)));"),
    ("an early end", "if (on(1u)) { answers[id.x] = 77u; return; } r = x * 3u;"),
    ("a variable set in one branch", "var v = 1u; if (x > 3u) { v = 2u; } if (v == 1u) { r = 4u; } else { r = 5u; }"),
    ("a variable set where it ends", "var v = 1u; if (x > 3u) { v = 2u; if (x > 5u) { answers[id.x] = 6u; return; } } if (v == 2u) { r = 4u; }"),
    ("a variable set in a loop", "var v = 0u; for (var i = 0u; i < x; i++) { if (v == 0u) { r += 1u; } if (i == 2u) { v = 1u; } }"),
    ("a loop that is left", "loop { if (on(1u)) { break; } r += 2u; if (r > x) { break; } }"),
    ("a loop that goes on", "for (var i = 0u; i < 5u; i++) { if (on(2u)) { continue; } r += i; }"),
    ("a variable set by a call", "var v = 0u; let _b = bump(&v); if (v == 1u) { r = 4u; }"),
    ("a call that does more", "var v = x; if (bump(&v) && on(1u)) { r = v; } else { r = v + 100u; }"),
    ("a variable set in a switch", "var v = 0u; switch x { case 2u: { v = 1u; } default: {} } if (v == 0u) { r = 4u; }"),
    ("a part of a vector", "var v = vec2u(0u, 0u); v.x = switches(); if (v.x == 0u) { r = 4u; } else { r = v.x; }"),
    ("numbers", "if ((kind() & 1u) == 1u && kind() > 1u) { r = 3u; } else if (kind() <= 1u) { r = 4u ^ kind(); }"),
];

#[test]
fn what_is_left_answers_as_the_whole() {
    let gpu = Gpu::new("switched off").unwrap();
    for (name, body) in CASES {
        for switches in 0..8 {
            assert_eq!(run(&gpu, body, switches, true), run(&gpu, body, switches, false), "{name}, switches {switches}");
        }
    }
}

fn run(gpu: &Gpu, body: &str, switches: u32, constant: bool) -> Vec<u32> {
    use wgpu::util::DeviceExt;
    const INPUTS: u32 = 8;
    let given = if constant { "mask" } else { "mask * 0u + given[0]" };
    let module = gpu.device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: None,
        source: wgpu::ShaderSource::Wgsl(
            format!(
                "override mask: u32 = 0u;
@group(0) @binding(0) var<storage, read> given: array<u32>;
@group(0) @binding(1) var<storage, read_write> answers: array<u32>;
fn switches() -> u32 {{ return {given}; }}
{CALLED}
@compute @workgroup_size(1) fn main(@builtin(global_invocation_id) id: vec3u) {{
  let x = id.x + given[1];
  var r = 0u;
  {body}
  answers[id.x] = r;
}}"
            )
            .into(),
        ),
    });
    let pipeline = gpu.device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: None,
        layout: None,
        module: &module,
        entry_point: Some("main"),
        compilation_options: wgpu::PipelineCompilationOptions {
            constants: &[("mask", f64::from(switches))],
            ..Default::default()
        },
        cache: None,
    });
    let given = gpu.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: None,
        contents: &[switches, 0].map(u32::to_le_bytes).concat(),
        usage: wgpu::BufferUsages::STORAGE,
    });
    let size = u64::from(INPUTS) * 4;
    let buffer = |usage| {
        gpu.device.create_buffer(&wgpu::BufferDescriptor { label: None, size, usage, mapped_at_creation: false })
    };
    let answers = buffer(wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC);
    let read = buffer(wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST);
    let group = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout: &pipeline.get_bind_group_layout(0),
        entries: &[
            wgpu::BindGroupEntry { binding: 0, resource: given.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 1, resource: answers.as_entire_binding() },
        ],
    });
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    {
        let mut pass = encoder.begin_compute_pass(&Default::default());
        pass.set_pipeline(&pipeline);
        pass.set_bind_group(0, &group, &[]);
        pass.dispatch_workgroups(INPUTS, 1, 1);
    }
    encoder.copy_buffer_to_buffer(&answers, 0, &read, 0, size);
    gpu.queue.submit([encoder.finish()]);
    read.slice(..).map_async(wgpu::MapMode::Read, |r| r.unwrap());
    gpu.device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    let bytes = read.slice(..).get_mapped_range().unwrap();
    bytes.chunks_exact(4).map(|b| u32::from_le_bytes(b.try_into().unwrap())).collect()
}
