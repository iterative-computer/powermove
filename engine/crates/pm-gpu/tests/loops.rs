//! Loops Metal's compiler got wrong while it could count their turns
//! (`third_party/naga/POWERMOVE.md`). Each answer is worked out here as well.
use pm_gpu::Gpu;

/// The loop, and what it makes of the switches.
type Case = (&'static str, fn(u32) -> u32);

const CASES: &[Case] = &[
    (
        "for (var i = 0u; i < 5u; i++) { if (on(2u)) { continue; } r += i; }",
        |s| (0..5).filter(|_| s & 2 == 0).sum(),
    ),
    (
        "var i = 4294967295u; while (i + 1u < 7u) { i++; if (on(2u)) { break; } r += i + 1u; }",
        |s| (0..7).take_while(|_| s & 2 == 0).map(|i| i + 1).sum(),
    ),
    (
        "for (var i = 0u; i < 7u; i++) {
  for (var j = 0u; j < 3u; j++) { r = r * 2u + 1u; }
  r = r * 5u + 1u;
  if (on(2u)) { break; }
  r += i + 1u;
}",
        |s| {
            let mut r = 0u32;
            for i in 0..7 {
                for _ in 0..3 {
                    r = r.wrapping_mul(2).wrapping_add(1);
                }
                r = r.wrapping_mul(5).wrapping_add(1);
                if s & 2 != 0 {
                    break;
                }
                r = r.wrapping_add(i + 1);
            }
            r
        },
    ),
    (
        "for (var i = 0u; i < 2u; i++) {
  r += 2u * i + 2u;
  r += given[1];
  for (var j = 0u; j < 3u; j++) { if (j == 3u) { continue; } }
}",
        |_| 2 + 4 + 2 * 9,
    ),
];

#[test]
fn a_loop_takes_every_turn_it_should() {
    let gpu = Gpu::new("loops").unwrap();
    for (body, answer) in CASES {
        for switches in 0..4 {
            assert_eq!(
                run(&gpu, body, switches),
                [answer(switches); 8],
                "switches {switches}: {body}"
            );
        }
    }
}

fn run(gpu: &Gpu, body: &str, switches: u32) -> [u32; 8] {
    use wgpu::util::DeviceExt;
    let source = format!(
        "@group(0) @binding(0) var<storage, read> given: array<u32>;
@group(0) @binding(1) var<storage, read_write> answers: array<u32>;
fn on(bit: u32) -> bool {{ return (given[0] & bit) != 0u; }}
@compute @workgroup_size(1) fn main(@builtin(global_invocation_id) id: vec3u) {{
  var r = 0u;
  {body}
  answers[id.x] = r;
}}"
    );
    let module = gpu
        .device
        .create_shader_module(wgpu::ShaderModuleDescriptor {
            label: None,
            source: wgpu::ShaderSource::Wgsl(source.into()),
        });
    let pipeline = gpu
        .device
        .create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: None,
            layout: None,
            module: &module,
            entry_point: Some("main"),
            compilation_options: Default::default(),
            cache: None,
        });
    let given = gpu
        .device
        .create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: None,
            contents: &[switches, 9].map(u32::to_le_bytes).concat(),
            usage: wgpu::BufferUsages::STORAGE,
        });
    let buffer = |usage| {
        gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: 32,
            usage,
            mapped_at_creation: false,
        })
    };
    let answers = buffer(wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC);
    let read = buffer(wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST);
    let group = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout: &pipeline.get_bind_group_layout(0),
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: given.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: answers.as_entire_binding(),
            },
        ],
    });
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    {
        let mut pass = encoder.begin_compute_pass(&Default::default());
        pass.set_pipeline(&pipeline);
        pass.set_bind_group(0, &group, &[]);
        pass.dispatch_workgroups(8, 1, 1);
    }
    encoder.copy_buffer_to_buffer(&answers, 0, &read, 0, 32);
    gpu.queue.submit([encoder.finish()]);
    read.slice(..)
        .map_async(wgpu::MapMode::Read, |r| r.unwrap());
    gpu.device
        .poll(wgpu::PollType::wait_indefinitely())
        .unwrap();
    let bytes = read.slice(..).get_mapped_range().unwrap();
    std::array::from_fn(|i| u32::from_le_bytes(bytes[i * 4..][..4].try_into().unwrap()))
}
