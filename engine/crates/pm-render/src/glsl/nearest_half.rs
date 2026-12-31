//! [`super::half_store`] for a program wgpu translates itself (Vulkan): the
//! same rounding, written into the naga module.

use pm_gpu::glsl::naga;

use naga::{
    BinaryOperator as Op, Block, Expression, Function, Handle, Literal, MathFunction, Module,
    ScalarKind, Span, Statement, TypeInner, VectorSize,
};

/// The bits of the smallest normal half, of 65536 (the first value past the
/// largest half) and of infinity, as f32.
const SMALLEST_NORMAL: u32 = 113 << 23;
const PAST_LARGEST: u32 = 143 << 23;
const INFINITY: u32 = 255 << 23;

struct Writer<'a> {
    function: &'a mut Function,
}

impl Writer<'_> {
    fn push(&mut self, e: Expression) -> Handle<Expression> {
        self.function.expressions.append(e, Span::UNDEFINED)
    }

    fn all(&mut self, literal: Literal) -> Handle<Expression> {
        let value = self.push(Expression::Literal(literal));
        self.push(Expression::Splat {
            size: VectorSize::Quad,
            value,
        })
    }

    fn uint(&mut self, v: u32) -> Handle<Expression> {
        self.all(Literal::U32(v))
    }

    fn binary(
        &mut self,
        left: Handle<Expression>,
        op: Op,
        right: Handle<Expression>,
    ) -> Handle<Expression> {
        self.push(Expression::Binary { op, left, right })
    }

    fn select(
        &mut self,
        condition: Handle<Expression>,
        accept: Handle<Expression>,
        reject: Handle<Expression>,
    ) -> Handle<Expression> {
        self.push(Expression::Select {
            condition,
            accept,
            reject,
        })
    }

    fn bits(&mut self, expr: Handle<Expression>, kind: ScalarKind) -> Handle<Expression> {
        self.push(Expression::As {
            expr,
            kind,
            convert: None,
        })
    }

    /// The nearest half of each component of a `vec4<f32>`, ties to even, by
    /// integer arithmetic: a driver may simplify what is written in floats.
    fn nearest_half(&mut self, color: Handle<Expression>) -> Handle<Expression> {
        let bits = self.bits(color, ScalarKind::Uint);
        let sign_mask = self.uint(1 << 31);
        let sign = self.binary(bits, Op::And, sign_mask);
        let rest = self.uint(!(1 << 31));
        let magnitude = self.binary(bits, Op::And, rest);

        // A normal half keeps 10 bits of the 23.
        let shift = self.uint(13);
        let one = self.uint(1);
        let kept = self.binary(magnitude, Op::ShiftRight, shift);
        let odd = self.binary(kept, Op::And, one);
        let below_half = self.uint(0xfff);
        let up = self.binary(below_half, Op::Add, odd);
        let sum = self.binary(magnitude, Op::Add, up);
        let kept_bits = self.uint(!0x1fff);
        let normal = self.binary(sum, Op::And, kept_bits);

        // A smaller one counts steps of 2^-24.
        let float = self.bits(magnitude, ScalarKind::Float);
        let steps = self.all(Literal::F32(16_777_216.0));
        let count = self.binary(float, Op::Multiply, steps);
        let whole = self.push(Expression::Math {
            fun: MathFunction::Round,
            arg: count,
            arg1: None,
            arg2: None,
            arg3: None,
        });
        let step = self.all(Literal::F32(1.0 / 16_777_216.0));
        let small = self.binary(whole, Op::Multiply, step);
        let small = self.bits(small, ScalarKind::Uint);

        let first_normal = self.uint(SMALLEST_NORMAL);
        let is_small = self.binary(magnitude, Op::Less, first_normal);
        let finite = self.select(is_small, small, normal);
        let past = self.uint(PAST_LARGEST);
        let infinity = self.uint(INFINITY);
        let too_large = self.binary(finite, Op::GreaterEqual, past);
        let half = self.select(too_large, infinity, finite);
        // NaN stays what it was.
        let is_nan = self.binary(magnitude, Op::Greater, infinity);
        let half = self.select(is_nan, magnitude, half);
        let signed = self.binary(half, Op::InclusiveOr, sign);
        self.bits(signed, ScalarKind::Float)
    }
}

/// Rounds every `vec4<f32>` color output of `module`'s fragment entry point
/// to the nearest half. False, with the module unchanged, when it has none.
pub(super) fn round_outputs(module: &mut Module) -> bool {
    let color = |ty: Handle<naga::Type>| {
        matches!(
            module.types[ty].inner,
            TypeInner::Vector {
                size: VectorSize::Quad,
                scalar: naga::Scalar::F32,
            }
        )
    };
    let at_location =
        |b: &Option<naga::Binding>| matches!(b, Some(naga::Binding::Location { .. }));
    let Some(entry) = module
        .entry_points
        .iter()
        .position(|e| e.stage == naga::ShaderStage::Fragment)
    else {
        return false;
    };
    let Some(result) = module.entry_points[entry].function.result.as_ref() else {
        return false;
    };
    // The outputs: the result itself, or its members (with whether each is a color).
    let ty = result.ty;
    let members: Option<Vec<bool>> = match &module.types[ty].inner {
        TypeInner::Struct { members, .. } => Some(
            members
                .iter()
                .map(|m| color(m.ty) && at_location(&m.binding))
                .collect(),
        ),
        _ if color(ty) && at_location(&result.binding) => None,
        _ => return false,
    };
    if members.as_ref().is_some_and(|m| !m.contains(&true)) {
        return false;
    }
    let function = &mut module.entry_points[entry].function;
    let mut body = std::mem::take(&mut function.body);
    in_block(function, &mut body, ty, members.as_deref());
    function.body = body;
    true
}

fn in_block(
    function: &mut Function,
    block: &mut Block,
    ty: Handle<naga::Type>,
    members: Option<&[bool]>,
) {
    let mut at = 0;
    while at < block.len() {
        match &mut block[at] {
            Statement::Block(b) => in_block(function, b, ty, members),
            Statement::If { accept, reject, .. } => {
                in_block(function, accept, ty, members);
                in_block(function, reject, ty, members);
            }
            Statement::Switch { cases, .. } => {
                for case in cases {
                    in_block(function, &mut case.body, ty, members);
                }
            }
            Statement::Loop {
                body, continuing, ..
            } => {
                in_block(function, body, ty, members);
                in_block(function, continuing, ty, members);
            }
            Statement::Return { value: Some(value) } => {
                let from = function.expressions.len();
                let mut writer = Writer { function };
                *value = match members {
                    None => writer.nearest_half(*value),
                    Some(members) => {
                        let components = members
                            .iter()
                            .enumerate()
                            .map(|(index, &is_color)| {
                                let output = writer.push(Expression::AccessIndex {
                                    base: *value,
                                    index: index as u32,
                                });
                                if is_color {
                                    writer.nearest_half(output)
                                } else {
                                    output
                                }
                            })
                            .collect();
                        writer.push(Expression::Compose { ty, components })
                    }
                };
                // Literals need no emitting; every range between them does.
                let mut emits = Block::new();
                let mut start = None;
                for (handle, e) in function.expressions.iter().skip(from) {
                    if matches!(e, Expression::Literal(_)) {
                        if let Some((first, last)) = start.take() {
                            emits.push(
                                Statement::Emit(naga::Range::new_from_bounds(first, last)),
                                Span::UNDEFINED,
                            );
                        }
                    } else {
                        start = Some((start.map_or(handle, |(first, _)| first), handle));
                    }
                }
                if let Some((first, last)) = start {
                    emits.push(
                        Statement::Emit(naga::Range::new_from_bounds(first, last)),
                        Span::UNDEFINED,
                    );
                }
                let added = emits.len();
                block.splice(at..at, emits);
                at += added;
            }
            _ => {}
        }
        at += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The rounded output, computed on the GPU, against the CPU's halves.
    #[test]
    fn outputs_are_the_nearest_halves() {
        let values: Vec<f32> = [
            0.0, 0.1, 0.3, 0.6, 1.001_464_8, 1.000_488_3, 6.1e-5, 6.0e-5, 1e-5, 3e-8, 2.9e-8,
            1e-9, 65_504.0, 65_519.0, 65_520.0, 1e30, 0.499_999_97, 2.000_976_6,
        ]
        .iter()
        .flat_map(|v| [*v, -*v])
        .collect();
        let list: Vec<String> = values.iter().map(|v| format!("{v:?}")).collect();
        let source = format!(
            "struct Out {{ @location(0) a: vec4<f32>, @location(1) n: u32 }}
             @group(0) @binding(0) var<uniform> scale: vec4<f32>;
             @vertex fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {{
                 return vec4<f32>(f32(i & 1u) * 4.0 - 1.0, f32(i >> 1u) * 4.0 - 1.0, 0.0, 1.0);
             }}
             @fragment fn fs(@builtin(position) p: vec4<f32>) -> Out {{
                 var v = array<f32, {n}>({list});
                 return Out(vec4<f32>(v[u32(p.x)]) * scale, 7u);
             }}",
            n = values.len(),
            list = list.join(", "),
        );
        let mut module = naga::front::wgsl::parse_str(&source).unwrap();
        assert!(round_outputs(&mut module));
        naga::valid::Validator::new(Default::default(), Default::default())
            .validate(&module)
            .unwrap();
        let gpu = pm_gpu::Gpu::without_msl("nearest half").unwrap();
        // Stored as f32, so the target rounds nothing itself.
        let got = draw(&gpu, module, values.len() as u32);
        for (value, got) in values.iter().zip(got) {
            use pm_gpu::readback::{f32_to_half, half_to_f32};
            assert_eq!(got, half_to_f32(f32_to_half(*value)), "{value}");
        }
    }

    fn draw(gpu: &pm_gpu::Gpu, module: Module, width: u32) -> Vec<f32> {
        use wgpu::util::DeviceExt;
        let device = &gpu.device;
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: None,
            source: wgpu::ShaderSource::Naga(std::borrow::Cow::Owned(module)),
        });
        let target = |format| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: None,
                size: wgpu::Extent3d {
                    width,
                    height: 1,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            })
        };
        let formats = [
            wgpu::TextureFormat::Rgba32Float,
            wgpu::TextureFormat::R32Uint,
        ];
        let targets = formats.map(target);
        let views = targets.each_ref().map(|t| t.create_view(&Default::default()));
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: None,
            layout: None,
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &formats.map(|f| Some(f.into())),
            }),
            multiview_mask: None,
            cache: None,
        });
        let scale = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: None,
            contents: &[1f32; 4].map(f32::to_ne_bytes).concat(),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: scale.as_entire_binding(),
            }],
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        {
            let attachments = views.each_ref().map(|view| {
                Some(wgpu::RenderPassColorAttachment {
                    view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: Default::default(),
                })
            });
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                color_attachments: &attachments,
                ..Default::default()
            });
            pass.set_pipeline(&pipeline);
            pass.set_bind_group(0, &bind, &[]);
            pass.draw(0..3, 0..1);
        }
        gpu.queue.submit([encoder.finish()]);
        pm_gpu::readback::read_f32(device, &gpu.queue, &targets[0])
            .unwrap()
            .chunks_exact(4)
            .map(|p| p[0])
            .collect()
    }
}
