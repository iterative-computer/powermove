//! A test that is asked again inside a branch where its answer is known, as
//! shaders do after a function is put in its place. NVIDIA's Vulkan compiler
//! (595.112) took `!(a > b)` inside `if (a > b)` for true; the vendored naga
//! writes it otherwise (`third_party/naga/POWERMOVE.md`). Runs on any card, so a
//! new driver or naga shows here.
use pm_gpu::Gpu;

/// The numbers tried, as `y`, and cut to an integer as `i`. Metal's fast math
/// promises nothing for the ones that are not finite.
fn inputs() -> Vec<f32> {
    let mut all = vec![-3.5, -1., -0., 0., 0.25, 0.5, 1., 2., 3.5];
    if !cfg!(target_os = "macos") {
        all.extend([f32::NAN, f32::INFINITY, f32::NEG_INFINITY]);
    }
    all
}

/// What a shader sets `r` to for `y` and `i`, and the same in Rust.
type Case = (&'static str, &'static str, fn(f32, i32) -> u32);

/// Functions the cases call.
const CALLED: &str = "
fn not_more(y: f32) -> u32 { if (!(y > 0.)) { return 1u; } return 2u; }
fn deeper(y: f32) -> u32 { return not_more(y); }
fn no_more(y: f32) -> bool { return !(y > 0.); }
";

/// 0 outside the branch; inside it, 1 if the test failed and 2 if it held.
fn inside(outer: bool, held: bool) -> u32 {
    if !outer { 0 } else if held { 2 } else { 1 }
}

#[rustfmt::skip]
const CASES: &[Case] = &[
    // The same comparison again.
    ("greater", "if (y > 0.) { if (!(y > 0.)) { r = 1u; } else { r = 2u; } }", |y, _| inside(y > 0., y > 0.)),
    ("greater or equal", "if (y >= .5) { if (!(y >= .5)) { r = 1u; } else { r = 2u; } }", |y, _| inside(y >= 0.5, y >= 0.5)),
    ("less", "if (y < 2.) { if (!(y < 2.)) { r = 1u; } else { r = 2u; } }", |y, _| inside(y < 2., y < 2.)),
    ("less or equal", "if (y <= 2.) { if (!(y <= 2.)) { r = 1u; } else { r = 2u; } }", |y, _| inside(y <= 2., y <= 2.)),
    ("equal", "if (y == 1.) { if (!(y == 1.)) { r = 1u; } else { r = 2u; } }", |y, _| inside(y == 1., y == 1.)),
    ("not equal", "if (y != 1.) { if (!(y != 1.)) { r = 1u; } else { r = 2u; } }", |y, _| inside(y != 1., y != 1.)),
    // Another one that follows from it, or doesn't.
    ("greater than more", "if (y > 1.) { if (!(y > 0.)) { r = 1u; } else { r = 2u; } }", |y, _| inside(y > 1., y > 0.)),
    ("greater than less", "if (y > 0.) { if (!(y > 1.)) { r = 1u; } else { r = 2u; } }", |y, _| inside(y > 0., y > 1.)),
    ("equal inside greater", "if (y > 0.) { if (!(y == 1.)) { r = 1u; } else { r = 2u; } }", |y, _| inside(y > 0., y == 1.)),
    ("greater inside equal", "if (y == 1.) { if (!(y > 0.)) { r = 1u; } else { r = 2u; } }", |y, _| inside(y == 1., y > 0.)),
    ("without a not", "if (y > 0.) { if (y <= 0.) { r = 1u; } else { r = 2u; } }", |y, _| inside(y > 0., y > 0.)),
    ("sides swapped", "if (y > 0.) { if (!(0. < y)) { r = 1u; } else { r = 2u; } }", |y, _| inside(y > 0., y > 0.)),
    ("not on both", "if (!(y > 0.)) { r = 3u; } else { if (!(y > 0.)) { r = 1u; } else { r = 2u; } }", |y, _| if y > 0. { 2 } else { 3 }),
    ("inside the not", "if (!(y > 0.)) { if (y > 0.) { r = 1u; } else { r = 2u; } }", |y, _| inside(y.is_nan() || y <= 0., true)),
    ("not inside the not", "if (!(y > 0.)) { if (!(y > 0.)) { r = 1u; } else { r = 2u; } }", |y, _| inside(y.is_nan() || y <= 0., false)),
    // Two comparisons under one not.
    ("and", "if (y > 0.) { if (!(y > 0. && y < 3.)) { r = 1u; } else { r = 2u; } }", |y, _| inside(y > 0., y > 0. && y < 3.)),
    ("or", "if (y > 0.) { if (!(y > 0. || y < -3.)) { r = 1u; } else { r = 2u; } }", |y, _| inside(y > 0., true)),
    ("an or inside an and", "if (y > 0. && y < 3.) { if (!(y > 0.) || !(y < 3.)) { r = 1u; } else { r = 2u; } }", |y, _| inside(y > 0. && y < 3., true)),
    // The answer or its opposite kept in a name.
    ("kept", "let more = y > 0.; if (more) { if (!more) { r = 1u; } else { r = 2u; } }", |y, _| inside(y > 0., true)),
    ("the not kept", "let none = !(y > 0.); if (y > 0.) { if (none) { r = 1u; } else { r = 2u; } }", |y, _| inside(y > 0., true)),
    ("a not of the not", "let none = !(y > 0.); if (!none) { if (none) { r = 1u; } else { r = 2u; } }", |y, _| inside(y > 0., true)),
    ("in a variable", "var none = true; none = !(y > 0.); if (y > 0.) { if (none) { r = 1u; } else { r = 2u; } }", |y, _| inside(y > 0., true)),
    // Without a branch of its own.
    ("select", "if (y > 0.) { r = select(2u, 1u, !(y > 0.)); }", |y, _| inside(y > 0., true)),
    ("select in select", "r = select(0u, select(2u, 1u, !(y > 0.)), y > 0.);", |y, _| inside(y > 0., true)),
    ("a loop's end", "if (y > 0.) { loop { if (!(y > 0.)) { r = 1u; break; } r = 2u; break; } }", |y, _| inside(y > 0., true)),
    ("all of a vector", "if (y > 0.) { if (all(!(vec2f(y, 1.) > vec2f(0.)))) { r = 1u; } else { r = 2u; } }", |y, _| inside(y > 0., true)),
    ("any of a vector", "if (y > 0.) { if (any(!(vec2f(y, 1.) > vec2f(0.)))) { r = 1u; } else { r = 2u; } }", |y, _| inside(y > 0., true)),
    // In a function.
    ("called", "if (y > 0.) { r = not_more(y); }", |y, _| inside(y > 0., true)),
    ("called deeper", "if (y > 0.) { r = deeper(y); }", |y, _| inside(y > 0., true)),
    ("answered by a call", "if (y > 0.) { if (no_more(y)) { r = 1u; } else { r = 2u; } }", |y, _| inside(y > 0., true)),
    ("called outside a branch", "r = not_more(y);", |y, _| if y > 0. { 2 } else { 1 }),
    // How a shader looks for a NaN.
    ("unequal to itself", "r = select(2u, 1u, y != y);", |y, _| if y.is_nan() { 1 } else { 2 }),
    ("not equal to itself", "r = select(2u, 1u, !(y == y));", |y, _| if y.is_nan() { 1 } else { 2 }),
    ("a vector unequal to itself", "let v = vec3f(1., y, 2.); r = select(2u, 1u, any(v != v));", |y, _| if y.is_nan() { 1 } else { 2 }),
    // Integers.
    ("integer greater", "if (i > 0) { if (!(i > 0)) { r = 1u; } else { r = 2u; } }", |_, i| inside(i > 0, true)),
    ("integer equal", "if (i == 1) { if (!(i == 1)) { r = 1u; } else { r = 2u; } }", |_, i| inside(i == 1, true)),
    ("unsigned greater", "let u = u32(abs(i)); if (u > 1u) { if (!(u > 1u)) { r = 1u; } else { r = 2u; } }", |_, i| inside(i.abs() > 1, true)),
];

#[test]
fn a_test_asked_again_has_the_same_answer() {
    let gpu = Gpu::new("negated comparisons").unwrap();
    let inputs = inputs();
    let mut wrong = vec![];
    for (name, body, answer) in CASES {
        let got = run(&gpu, body, &inputs);
        for (&y, &got) in inputs.iter().zip(&got) {
            let want = answer(y, whole(y));
            if got != want {
                wrong.push(format!("{name}: {y} gives {got}, not {want}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{} on {}:\n{}", wrong.len(), gpu.info.name, wrong.join("\n"));
}

fn whole(y: f32) -> i32 {
    if y.is_finite() { y as i32 } else { 0 }
}

fn run(gpu: &Gpu, body: &str, inputs: &[f32]) -> Vec<u32> {
    use wgpu::util::DeviceExt;
    let source = format!(
        "@group(0) @binding(0) var<storage, read> given: array<vec2u>;
@group(0) @binding(1) var<storage, read_write> answers: array<u32>;
{CALLED}
@compute @workgroup_size(1) fn main(@builtin(global_invocation_id) id: vec3u) {{
  let y = bitcast<f32>(given[id.x].x);
  let i = bitcast<i32>(given[id.x].y);
  var r = 0u;
  {body}
  answers[id.x] = r;
}}"
    );
    let module = gpu.device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: None,
        source: wgpu::ShaderSource::Wgsl(source.into()),
    });
    let pipeline = gpu.device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: None,
        layout: None,
        module: &module,
        entry_point: Some("main"),
        compilation_options: Default::default(),
        cache: None,
    });
    let given: Vec<u8> = inputs
        .iter()
        .flat_map(|y| [y.to_bits(), whole(*y) as u32])
        .flat_map(u32::to_le_bytes)
        .collect();
    let given = gpu.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: None,
        contents: &given,
        usage: wgpu::BufferUsages::STORAGE,
    });
    let size = inputs.len() as u64 * 4;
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
        pass.dispatch_workgroups(inputs.len() as u32, 1, 1);
    }
    encoder.copy_buffer_to_buffer(&answers, 0, &read, 0, size);
    gpu.queue.submit([encoder.finish()]);
    read.slice(..).map_async(wgpu::MapMode::Read, |r| r.unwrap());
    gpu.device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    let bytes = read.slice(..).get_mapped_range().unwrap();
    bytes.chunks_exact(4).map(|b| u32::from_le_bytes(b.try_into().unwrap())).collect()
}
