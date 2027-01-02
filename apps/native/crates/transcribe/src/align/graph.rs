//! The ggml C API shipped with transcribe.cpp 0.6.0. Opaque handles only:
//! the one structure passed by value is ggml_init_params.
use super::{CLASSES, CONV, HEADS, HIDDEN, LAYERS, Tensors, as_read};
use libloading::Library;
use std::{
    ffi::{CStr, c_void},
    path::Path,
    ptr::null_mut,
    sync::atomic::{AtomicBool, Ordering},
};

type Handle = *mut c_void;
type Pair = (Handle, Handle);
type Abort = unsafe extern "C" fn(Handle) -> bool;
type SetAbort = unsafe extern "C" fn(Handle, Option<Abort>, Handle);
unsafe extern "C" fn cancelled(data: Handle) -> bool {
    // SAFETY: compute borrows this flag through synchronous execution and
    // clears the callback before returning.
    crate::lifetime::closing() || unsafe { (&*data.cast::<AtomicBool>()).load(Ordering::Relaxed) }
}

#[repr(C)]
struct Init {
    size: usize,
    buffer: Handle,
    no_alloc: bool,
}
const _: () = assert!(size_of::<Init>() == 24 && std::mem::offset_of!(Init, no_alloc) == 16);

macro_rules! api {
    ($($name:ident ($($arg:ty),*) $(-> $result:ty)?;)+) => {
        struct Api {
            $($name: unsafe extern "C" fn($($arg),*) $(-> $result)?,)+
            init_device: unsafe extern "C" fn(i32,*const libc::c_char)->Handle,
            _registry: Library,
            _base: Library,
        }
        impl Api {
            fn load(dir:&Path)->Result<Self,String> {
                let open=|name:&str| {
                    let file=dir.join(format!("libggml{name}.{}",std::env::consts::DLL_EXTENSION));
                    // SAFETY: the caller has checked this packaged runtime's contract.
                    unsafe {Library::new(file)}.map_err(|e|e.to_string())
                };
                let base=open("-base")?;
                let registry=open("")?;
                // SAFETY: signatures from the pinned ggml and ggml-backend headers.
                // Keep the libraries loaded until all handles and function pointers are gone.
                unsafe {
                    let api=Self{
                        $($name:*base.get(concat!("ggml_",stringify!($name)).as_bytes()).map_err(|e|e.to_string())?,)+
                        init_device:*registry.get(b"ggml_backend_init_by_type").map_err(|e|e.to_string())?,
                        _registry:registry,_base:base,
                    };
                    if (api.tensor_overhead)()!=368 {
                        return Err("Incompatible ggml tensor layout.".into());
                    }
                    Ok(api)
                }
            }
        }
    }
}
api! {
    tensor_overhead()->usize;
    init(Init)->Handle;
    free(Handle);
    backend_free(Handle);
    backend_name(Handle)->*const libc::c_char;
    backend_get_device(Handle)->Handle;
    backend_dev_backend_reg(Handle)->Handle;
    backend_reg_get_proc_address(Handle,*const libc::c_char)->Handle;
    backend_alloc_ctx_tensors(Handle,Handle)->Handle;
    backend_buffer_free(Handle);
    backend_tensor_set(Handle,*const c_void,usize,usize);
    backend_tensor_get(Handle,Handle,usize,usize);
    backend_sched_new(*mut Handle,*mut Handle,i32,usize,bool,bool)->Handle;
    backend_sched_free(Handle);
    backend_sched_reset(Handle);
    backend_sched_alloc_graph(Handle,Handle)->bool;
    backend_sched_graph_compute(Handle,Handle)->i32;
    new_graph_custom(Handle,usize,bool)->Handle;
    build_forward_expand(Handle,Handle);
    new_tensor_3d(Handle,i32,i64,i64,i64)->Handle;
    set_input(Handle);
    set_output(Handle);
    view_2d(Handle,Handle,i64,i64,usize,usize)->Handle;
    view_4d(Handle,Handle,i64,i64,i64,i64,usize,usize,usize,usize)->Handle;
    cont(Handle,Handle)->Handle;
    cont_2d(Handle,Handle,i64,i64)->Handle;
    cont_3d(Handle,Handle,i64,i64,i64)->Handle;
    transpose(Handle,Handle)->Handle;
    permute(Handle,Handle,i32,i32,i32,i32)->Handle;
    scale(Handle,Handle,f32)->Handle;
    reshape_3d(Handle,Handle,i64,i64,i64)->Handle;
    norm(Handle,Handle,f32)->Handle;
    add(Handle,Handle,Handle)->Handle;
    mul(Handle,Handle,Handle)->Handle;
    gelu_erf(Handle,Handle)->Handle;
    soft_max(Handle,Handle)->Handle;
    mul_mat(Handle,Handle,Handle)->Handle;
    prec_set_acc(Handle,i32)->bool;
    pad_ext(Handle,Handle,i32,i32,i32,i32,i32,i32,i32,i32)->Handle;
}

struct Layer {
    q: Pair,
    k: Pair,
    v: Pair,
    out: Pair,
    norm: Pair,
    up: Pair,
    down: Pair,
    final_norm: Pair,
}
struct Weights {
    conv: Vec<Handle>,
    group_norm: Pair,
    projection_norm: Pair,
    projection: Pair,
    position: Pair,
    encoder_norm: Pair,
    layers: Vec<Layer>,
    head: Pair,
}
struct Upload<'a> {
    api: &'a Api,
    ctx: Handle,
    data: Vec<(Handle, Vec<f32>)>,
}
impl Upload<'_> {
    fn tensor(&mut self, values: Vec<f32>, width: usize, groups: usize) -> Handle {
        let rows = values.len() / (width * groups);
        assert_eq!(values.len(), width * rows * groups);
        // SAFETY: this metadata context remains live until the network drops.
        let t = unsafe {
            (self.api.new_tensor_3d)(self.ctx, 0, width as i64, rows as i64, groups as i64)
        };
        self.data.push((t, values));
        t
    }
    fn linear(&mut self, (w, b): (Vec<f32>, Vec<f32>)) -> Pair {
        let width = w.len() / b.len();
        let outputs = b.len();
        (self.tensor(w, width, 1), self.tensor(b, outputs, 1))
    }
    fn norm(&mut self, (w, b): (Vec<f32>, Vec<f32>)) -> Pair {
        let width = b.len();
        (self.tensor(w, width, 1), self.tensor(b, width, 1))
    }
    fn weights(&mut self, t: &mut Tensors) -> Result<Weights, String> {
        let fe = "wav2vec2.feature_extractor.conv_layers";
        let mut conv = vec![];
        for (i, (k, _)) in CONV.iter().enumerate() {
            let cin = if i == 0 { 1 } else { 512 };
            conv.push(self.tensor(
                as_read(
                    &t.get(&format!("{fe}.{i}.conv.weight"), &[512, cin, *k])?,
                    cin,
                    *k,
                ),
                cin * *k,
                1,
            ));
        }
        let group_norm = self.norm(t.pair(&format!("{fe}.0.layer_norm"), &[512])?);
        let projection_norm = self.norm(t.pair("wav2vec2.feature_projection.layer_norm", &[512])?);
        let projection =
            self.linear(t.pair("wav2vec2.feature_projection.projection", &[HIDDEN, 512])?);
        let g = t.get(
            "wav2vec2.encoder.pos_conv_embed.conv.weight_g",
            &[1, 1, 128],
        )?;
        let mut v = t.get(
            "wav2vec2.encoder.pos_conv_embed.conv.weight_v",
            &[HIDDEN, 48, 128],
        )?;
        // weight_norm over dim 2: each kernel tap scaled by g over its norm.
        for k in 0..128 {
            let norm = (0..HIDDEN * 48)
                .map(|i| v[i * 128 + k].powi(2))
                .sum::<f32>()
                .sqrt();
            for i in 0..HIDDEN * 48 {
                v[i * 128 + k] *= g[k] / norm.max(1e-12);
            }
        }
        // Per group, one matrix of 48 rows, each spanning 128 taps of 48 channels.
        let mut taps = vec![0f32; v.len()];
        for (o, kernel) in v.chunks_exact(48 * 128).enumerate() {
            let (group, out) = (o / 48, o % 48);
            for (i, channel) in kernel.chunks_exact(128).enumerate() {
                for (tap, w) in channel.iter().enumerate() {
                    taps[((group * 48 + out) * 128 + tap) * 48 + i] = *w;
                }
            }
        }
        let position = (
            self.tensor(taps, 48 * 128, 16),
            self.tensor(
                t.get("wav2vec2.encoder.pos_conv_embed.conv.bias", &[HIDDEN])?,
                HIDDEN,
                1,
            ),
        );
        let encoder_norm = self.norm(t.pair("wav2vec2.encoder.layer_norm", &[HIDDEN])?);
        let mut layers = vec![];
        for i in 0..LAYERS {
            let p = format!("wav2vec2.encoder.layers.{i}");
            layers.push(Layer {
                q: self.linear(t.pair(&format!("{p}.attention.q_proj"), &[HIDDEN, HIDDEN])?),
                k: self.linear(t.pair(&format!("{p}.attention.k_proj"), &[HIDDEN, HIDDEN])?),
                v: self.linear(t.pair(&format!("{p}.attention.v_proj"), &[HIDDEN, HIDDEN])?),
                out: self.linear(t.pair(&format!("{p}.attention.out_proj"), &[HIDDEN, HIDDEN])?),
                norm: self.norm(t.pair(&format!("{p}.layer_norm"), &[HIDDEN])?),
                up: self.linear(t.pair(
                    &format!("{p}.feed_forward.intermediate_dense"),
                    &[3072, HIDDEN],
                )?),
                down: self
                    .linear(t.pair(&format!("{p}.feed_forward.output_dense"), &[HIDDEN, 3072])?),
                final_norm: self.norm(t.pair(&format!("{p}.final_layer_norm"), &[HIDDEN])?),
            });
        }
        let head = self.linear(t.pair("lm_head", &[CLASSES, HIDDEN])?);
        Ok(Weights {
            conv,
            group_norm,
            projection_norm,
            projection,
            position,
            encoder_norm,
            layers,
            head,
        })
    }
}
const NODES: usize = 2048;
pub(super) struct Network {
    api: Api,
    cpu: Handle,
    set_abort: Option<SetAbort>,
    gpu: Handle,
    sched: Handle,
    storage: Handle,
    buffer: Handle,
    weights: Option<Weights>,
    graph: Handle,
    ctx: Handle,
    input: Handle,
    output: Handle,
    samples: usize,
    frames: usize,
    _lease: crate::lifetime::Lease<'static>,
}
// SAFETY: the network owns its scheduler, backend instances and every
// tensor. Its owner holds a mutex throughout each use.
unsafe impl Send for Network {}
impl Drop for Network {
    fn drop(&mut self) {
        let a = &self.api;
        // SAFETY: handles are either null or owned, and no computation is in flight.
        unsafe {
            if !self.sched.is_null() {
                (a.backend_sched_free)(self.sched);
            }
            if !self.ctx.is_null() {
                (a.free)(self.ctx);
            }
            if !self.buffer.is_null() {
                (a.backend_buffer_free)(self.buffer);
            }
            if !self.storage.is_null() {
                (a.free)(self.storage);
            }
            if !self.gpu.is_null() {
                (a.backend_free)(self.gpu);
            }
            if !self.cpu.is_null() {
                (a.backend_free)(self.cpu);
            }
        }
    }
}
impl Network {
    pub(super) fn load(dir: &Path, file: &Path, cpu_only: bool) -> Result<Self, String> {
        let lease = crate::lifetime::acquire().ok_or("Speech is shutting down.")?;
        let mut file = Tensors::open(file)?;
        let api = Api::load(dir)?;
        let mut net = Self {
            _lease: lease,
            api,
            cpu: null_mut(),
            set_abort: None,
            gpu: null_mut(),
            sched: null_mut(),
            storage: null_mut(),
            buffer: null_mut(),
            weights: None,
            ctx: null_mut(),
            graph: null_mut(),
            input: null_mut(),
            output: null_mut(),
            samples: 0,
            frames: 0,
        };
        let a = &net.api;
        // SAFETY: transcribe_init_backends has registered the devices of this
        // checked runtime. Device types CPU=0, GPU=1 from ggml-backend.h.
        unsafe {
            net.cpu = (a.init_device)(0, std::ptr::null());
            if net.cpu.is_null() {
                return Err("No ggml CPU backend.".into());
            }
            let reg = (a.backend_dev_backend_reg)((a.backend_get_device)(net.cpu));
            let abort =
                (a.backend_reg_get_proc_address)(reg, c"ggml_backend_set_abort_callback".as_ptr());
            if !abort.is_null() {
                net.set_abort = Some(std::mem::transmute::<Handle, SetAbort>(abort));
            }
            let set = (a.backend_reg_get_proc_address)(reg, c"ggml_backend_set_n_threads".as_ptr());
            if !set.is_null() {
                let set: unsafe extern "C" fn(Handle, i32) = std::mem::transmute(set);
                set(net.cpu, crate::runtime::cpu_threads() as i32);
            }
            if !cpu_only {
                net.gpu = (a.init_device)(1, std::ptr::null());
            }
            let mut backends = [net.gpu, net.cpu];
            let devices = if net.gpu.is_null() {
                &mut backends[1..]
            } else {
                &mut backends[..]
            };
            net.sched = (a.backend_sched_new)(
                devices.as_mut_ptr(),
                null_mut(),
                devices.len() as i32,
                NODES,
                false,
                true,
            );
            if net.sched.is_null() {
                return Err("Could not create ggml scheduler.".into());
            }
            net.storage = (a.init)(Init {
                size: 1024 * 1024,
                buffer: null_mut(),
                no_alloc: true,
            });
            if net.storage.is_null() {
                return Err("Could not allocate ggml weights.".into());
            }
            let mut upload = Upload {
                api: a,
                ctx: net.storage,
                data: Vec::new(),
            };
            net.weights = Some(upload.weights(&mut file)?);
            net.buffer = (a.backend_alloc_ctx_tensors)(net.storage, devices[0]);
            if net.buffer.is_null() {
                return Err("No room for word timing weights.".into());
            }
            for (tensor, values) in upload.data {
                if crate::lifetime::closing() {
                    return Err("Speech is shutting down.".into());
                }
                (a.backend_tensor_set)(tensor, values.as_ptr().cast(), 0, values.len() * 4);
            }
        }
        Ok(net)
    }
    pub(super) fn is_cpu(&self) -> bool {
        self.gpu.is_null()
    }
    pub(super) fn name(&self) -> String {
        let device = if self.gpu.is_null() {
            self.cpu
        } else {
            self.gpu
        };
        // SAFETY: the backend owns this name for its lifetime.
        unsafe { CStr::from_ptr((self.api.backend_name)(device)) }
            .to_string_lossy()
            .into_owned()
    }
    fn plan(&mut self, count: usize) -> Result<(), String> {
        let a = &self.api;
        let w = self.weights.as_ref().unwrap();
        // SAFETY: contexts live through graph execution. Views below use
        // byte strides within contiguous time-major tensors, with the
        // number of frames reduced by each convolution's receptive field.
        unsafe {
            (a.backend_sched_reset)(self.sched);
            self.samples = 0;
            if !self.ctx.is_null() {
                (a.free)(self.ctx);
            }
            self.ctx = (a.init)(Init {
                size: 4 * 1024 * 1024,
                buffer: null_mut(),
                no_alloc: true,
            });
            let c = self.ctx;
            if c.is_null() {
                return Err("Could not allocate a word timing graph.".into());
            }
            let add = |x, b| (a.add)(c, x, b);
            let dot = |weight, x| {
                let y = (a.mul_mat)(c, weight, x);
                // GGML_PREC_F32. The Vulkan backend can otherwise accumulate in
                // half precision even when both inputs are F32.
                assert!((a.prec_set_acc)(y, 10));
                y
            };
            let linear = |x, (weight, bias): Pair| add(dot(weight, x), bias);
            let affine = |x, (weight, bias): Pair| add((a.mul)(c, x, weight), bias);
            let norm = |x, pair| affine((a.norm)(c, x, 1e-5), pair);
            let gelu = |x| (a.gelu_erf)(c, x);
            let cont = |x| (a.cont)(c, x);
            let transpose = |x| cont((a.transpose)(c, x));
            self.input = (a.new_tensor_3d)(c, 0, count as i64, 1, 1);
            (a.set_input)(self.input);
            let mut x = self.input;
            let mut width = 1;
            let mut frames = count;
            for (i, &(k, stride)) in CONV.iter().enumerate() {
                frames = (frames - k) / stride + 1;
                let windows = (a.view_2d)(
                    c,
                    x,
                    (k * width) as i64,
                    frames as i64,
                    stride * width * 4,
                    0,
                );
                x = dot(w.conv[i], cont(windows));
                if i == 0 {
                    let over_time = (a.norm)(c, transpose(x), 1e-5);
                    x = affine(transpose(over_time), w.group_norm);
                }
                x = gelu(x);
                width = 512;
            }
            let t = frames as i64;
            x = linear(norm(x, w.projection_norm), w.projection);
            // 16 channel groups, each with 48 outputs over 128 taps.
            let padded = (a.pad_ext)(c, x, 0, 0, 64, 63, 0, 0, 0, 0);
            let groups = (a.view_4d)(c, padded, 48, 128, t, 16, HIDDEN * 4, HIDDEN * 4, 48 * 4, 0);
            let cols = (a.cont_3d)(c, groups, 48 * 128, t, 16);
            let merge = |x| (a.cont_2d)(c, (a.permute)(c, x, 0, 2, 1, 3), HIDDEN as i64, t);
            let pos = merge(dot(w.position.0, cols));
            x = norm(add(x, gelu(add(pos, w.position.1))), w.encoder_norm);
            let heads = |x| {
                let split = (a.reshape_3d)(c, x, 64, HEADS as i64, t);
                cont((a.permute)(c, split, 0, 2, 1, 3))
            };
            for layer in &w.layers {
                let q = (a.scale)(c, heads(linear(x, layer.q)), 0.125);
                let k = heads(linear(x, layer.k));
                let v = transpose(heads(linear(x, layer.v)));
                let scores = (a.soft_max)(c, dot(k, q));
                x = norm(add(x, linear(merge(dot(v, scores)), layer.out)), layer.norm);
                let h = gelu(linear(x, layer.up));
                x = norm(add(x, linear(h, layer.down)), layer.final_norm);
            }
            self.output = linear(x, w.head);
            (a.set_output)(self.output);
            self.graph = (a.new_graph_custom)(c, NODES, false);
            (a.build_forward_expand)(self.graph, self.output);
            if !(a.backend_sched_alloc_graph)(self.sched, self.graph) {
                return Err("Could not allocate word timing buffers.".into());
            }
            self.frames = frames;
            self.samples = count;
        }
        Ok(())
    }
    pub(super) fn compute(&mut self, x: &[f32], cancel: &AtomicBool) -> Result<Vec<f32>, String> {
        if self.samples != x.len() {
            self.plan(x.len())?;
        }
        let mut logits = vec![0f32; self.frames * CLASSES];
        // SAFETY: both slices have the exact shapes planned above. Synchronous
        // compute completes before reading the output or freeing the graph.
        unsafe {
            (self.api.backend_tensor_set)(self.input, x.as_ptr().cast(), 0, size_of_val(x));
            if let Some(set) = self.set_abort {
                set(
                    self.cpu,
                    Some(cancelled),
                    std::ptr::from_ref(cancel).cast_mut().cast(),
                );
            }
            let status = (self.api.backend_sched_graph_compute)(self.sched, self.graph);
            if let Some(set) = self.set_abort {
                set(self.cpu, None, null_mut());
            }
            if status != 0 || cancel.load(Ordering::Relaxed) {
                return Err("ggml word timing failed.".into());
            }
            (self.api.backend_tensor_get)(
                self.output,
                logits.as_mut_ptr().cast(),
                0,
                logits.len() * 4,
            );
        }
        if !logits.iter().all(|v| v.is_finite()) {
            return Err("Non-finite word timing scores.".into());
        }
        Ok(logits)
    }
}
