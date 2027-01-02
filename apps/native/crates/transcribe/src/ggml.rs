//! The ggml C API shipped with transcribe.cpp 0.6.0, and one network on it:
//! its weights, its graph and the devices it runs on. Opaque handles only:
//! the one structure passed by value is ggml_init_params.
use libloading::Library;
use std::{
    ffi::{CStr, c_void},
    path::Path,
    ptr::null_mut,
};

pub(crate) type Handle = *mut c_void;
type Abort = unsafe extern "C" fn(Handle) -> bool;
type SetAbort = unsafe extern "C" fn(Handle, Option<Abort>, Handle);
/// Asked between two steps on the processor: whether to stop.
type Stop<'a> = &'a mut dyn FnMut() -> bool;
unsafe extern "C" fn stopped(data: Handle) -> bool {
    // SAFETY: compute borrows this closure through synchronous execution and
    // clears the callback before returning. Only one thread asks.
    crate::lifetime::closing() || unsafe { (*data.cast::<Stop<'_>>())() }
}

/// ggml_type.
pub(crate) const F32: i32 = 0;
#[cfg(not(target_os = "macos"))]
pub(crate) const F16: i32 = 1;
#[cfg(not(target_os = "macos"))]
pub(crate) const I32: i32 = 26;
/// GGML_PREC_F32. The Vulkan backend can otherwise accumulate in half
/// precision even when both inputs are F32.
pub(crate) const EXACT: i32 = 10;

#[repr(C)]
pub(crate) struct Init {
    size: usize,
    buffer: Handle,
    no_alloc: bool,
}
const _: () = assert!(size_of::<Init>() == 24 && std::mem::offset_of!(Init, no_alloc) == 16);

macro_rules! api {
    (
        subject { $($own:ident ($($own_arg:ty),*) -> $own_result:ty;)+ }
        $($name:ident ($($arg:ty),*) $(-> $result:ty)?;)+
    ) => {
        pub(crate) struct Api {
            $(pub $name: unsafe extern "C" fn($($arg),*) $(-> $result)?,)+
            $(#[cfg(not(target_os = "macos"))] pub $own: unsafe extern "C" fn($($own_arg),*) -> $own_result,)+
            device_by_type: unsafe extern "C" fn(i32)->Handle,
            /// Our own addition to ggml (`transcribe.patch`): not in every runtime.
            #[cfg(not(target_os = "macos"))]
            pub conv_2d_deform: Option<unsafe extern "C" fn(Handle,Handle,Handle,Handle,Handle,i32,i32,i32,i32)->Handle>,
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
                        $(#[cfg(not(target_os = "macos"))] $own:*base.get(concat!("ggml_",stringify!($own)).as_bytes()).map_err(|e|e.to_string())?,)+
                        device_by_type:*registry.get(b"ggml_backend_dev_by_type").map_err(|e|e.to_string())?,
                        #[cfg(not(target_os = "macos"))]
                        conv_2d_deform:base.get(b"ggml_conv_2d_deform").ok().map(|f|*f),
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
    // What only the network that finds subjects takes.
    subject {
        cast(Handle,Handle,i32)->Handle;
        reshape_4d(Handle,Handle,i64,i64,i64,i64)->Handle;
        repeat_4d(Handle,Handle,i64,i64,i64,i64)->Handle;
        concat(Handle,Handle,Handle,i32)->Handle;
        get_rows(Handle,Handle,Handle)->Handle;
        roll(Handle,Handle,i32,i32,i32,i32)->Handle;
        mean(Handle,Handle)->Handle;
        relu(Handle,Handle)->Handle;
        sigmoid(Handle,Handle)->Handle;
        flash_attn_ext(Handle,Handle,Handle,Handle,Handle,f32,f32,f32)->Handle;
        conv_2d_direct(Handle,Handle,Handle,i32,i32,i32,i32,i32,i32)->Handle;
        interpolate(Handle,Handle,i64,i64,i64,i64,u32)->Handle;
    }
    tensor_overhead()->usize;
    init(Init)->Handle;
    free(Handle);
    backend_free(Handle);
    backend_name(Handle)->*const libc::c_char;
    backend_dev_backend_reg(Handle)->Handle;
    backend_dev_init(Handle,*const libc::c_char)->Handle;
    backend_dev_description(Handle)->*const libc::c_char;
    backend_dev_memory(Handle,*mut usize,*mut usize);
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
    new_tensor_4d(Handle,i32,i64,i64,i64,i64)->Handle;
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

/// One network's devices, weights and graph. Build it again on the
/// processor if the card fails.
pub(crate) struct Machine {
    pub api: Api,
    cpu: Handle,
    set_abort: Option<SetAbort>,
    gpu: Handle,
    sched: Handle,
    storage: Handle,
    buffer: Handle,
    nodes: usize,
    graph: Handle,
    ctx: Handle,
    _lease: crate::lifetime::Lease<'static>,
}
// SAFETY: the machine owns its scheduler, backend instances and every
// tensor. Its owner lets one thread at a time use it.
unsafe impl Send for Machine {}
impl Drop for Machine {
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
impl Machine {
    /// The devices for a graph of up to `nodes` steps. `card` hears the
    /// graphics card's name and can ask for its free bytes, and says whether to
    /// use it.
    pub fn open(
        dir: &Path,
        threads: usize,
        nodes: usize,
        card: impl FnOnce(&str, &dyn Fn() -> usize) -> bool,
    ) -> Result<Self, String> {
        let lease = crate::lifetime::acquire().ok_or("Speech is shutting down.")?;
        let mut this = Self {
            _lease: lease,
            api: Api::load(dir)?,
            cpu: null_mut(),
            set_abort: None,
            gpu: null_mut(),
            sched: null_mut(),
            storage: null_mut(),
            buffer: null_mut(),
            nodes,
            graph: null_mut(),
            ctx: null_mut(),
        };
        let a = &this.api;
        // SAFETY: transcribe_init_backends has registered the devices of this
        // checked runtime. Device types CPU=0, GPU=1 from ggml-backend.h.
        unsafe {
            let device = (a.device_by_type)(0);
            if !device.is_null() {
                this.cpu = (a.backend_dev_init)(device, std::ptr::null());
            }
            if this.cpu.is_null() {
                return Err("No ggml CPU backend.".into());
            }
            let reg = (a.backend_dev_backend_reg)(device);
            let abort =
                (a.backend_reg_get_proc_address)(reg, c"ggml_backend_set_abort_callback".as_ptr());
            if !abort.is_null() {
                this.set_abort = Some(std::mem::transmute::<Handle, SetAbort>(abort));
            }
            let set = (a.backend_reg_get_proc_address)(reg, c"ggml_backend_set_n_threads".as_ptr());
            if !set.is_null() {
                let set: unsafe extern "C" fn(Handle, i32) = std::mem::transmute(set);
                set(this.cpu, threads as i32);
            }
            let device = (a.device_by_type)(1);
            if !device.is_null() {
                let free = || {
                    let (mut free, mut all) = (0, 0);
                    (a.backend_dev_memory)(device, &mut free, &mut all);
                    free
                };
                let name = CStr::from_ptr((a.backend_dev_description)(device)).to_string_lossy();
                if card(&name, &free) {
                    this.gpu = (a.backend_dev_init)(device, std::ptr::null());
                }
            }
            let mut backends = [this.gpu, this.cpu];
            let devices =
                if this.gpu.is_null() { &mut backends[1..] } else { &mut backends[..] };
            this.sched = (a.backend_sched_new)(
                devices.as_mut_ptr(),
                null_mut(),
                devices.len() as i32,
                nodes,
                false,
                true,
            );
            if this.sched.is_null() {
                return Err("Could not create ggml scheduler.".into());
            }
            this.storage = (a.init)(Init { size: 1024 * 1024, buffer: null_mut(), no_alloc: true });
            if this.storage.is_null() {
                return Err("Could not allocate ggml weights.".into());
            }
        }
        Ok(this)
    }

    /// A weight of this type and shape: make them all, then
    /// [`Self::allocate`], then [`Self::set`] each.
    pub fn weight(&self, kind: i32, ne: [i64; 4]) -> Handle {
        // SAFETY: this metadata context lives as long as the machine.
        unsafe { (self.api.new_tensor_4d)(self.storage, kind, ne[0], ne[1], ne[2], ne[3]) }
    }

    pub fn allocate(&mut self) -> Result<(), String> {
        let device = if self.gpu.is_null() { self.cpu } else { self.gpu };
        // SAFETY: both are this machine's own.
        self.buffer = unsafe { (self.api.backend_alloc_ctx_tensors)(self.storage, device) };
        if self.buffer.is_null() { Err("No room for the model’s weights.".into()) } else { Ok(()) }
    }

    /// Fills a whole tensor of this machine.
    pub fn set<T: Copy>(&self, tensor: Handle, values: &[T]) {
        // SAFETY: the caller made `tensor` for these values.
        unsafe {
            (self.api.backend_tensor_set)(tensor, values.as_ptr().cast(), 0, size_of_val(values))
        }
    }

    /// Reads a whole tensor of this machine.
    pub fn get(&self, tensor: Handle, out: &mut [f32]) {
        // SAFETY: the caller made `tensor` for as many values.
        unsafe {
            (self.api.backend_tensor_get)(tensor, out.as_mut_ptr().cast(), 0, size_of_val(out))
        }
    }

    /// A new graph in place of the last one. `build` makes it in a context of
    /// `room` bytes and returns what it ends in.
    pub fn plan(&mut self, room: usize, build: impl FnOnce(&Api, Handle) -> Handle) -> Result<(), String> {
        let a = &self.api;
        // SAFETY: the context and the graph live through its execution.
        unsafe {
            (a.backend_sched_reset)(self.sched);
            if !self.ctx.is_null() {
                (a.free)(self.ctx);
            }
            self.ctx = (a.init)(Init { size: room, buffer: null_mut(), no_alloc: true });
            if self.ctx.is_null() {
                return Err("Could not allocate the model’s graph.".into());
            }
            let output = build(a, self.ctx);
            (a.set_output)(output);
            self.graph = (a.new_graph_custom)(self.ctx, self.nodes, false);
            (a.build_forward_expand)(self.graph, output);
            if !(a.backend_sched_alloc_graph)(self.sched, self.graph) {
                return Err("Could not allocate the model’s buffers.".into());
            }
        }
        Ok(())
    }

    /// Runs the graph. False when `stop` or the card ended it; on the
    /// processor `stop` is asked after every step.
    pub fn compute(&self, mut stop: impl FnMut() -> bool) -> bool {
        let mut stop: Stop<'_> = &mut stop;
        // SAFETY: a planned graph; the closure outlives this synchronous call.
        unsafe {
            if let Some(set) = self.set_abort {
                set(self.cpu, Some(stopped), (&raw mut stop).cast());
            }
            let status = (self.api.backend_sched_graph_compute)(self.sched, self.graph);
            if let Some(set) = self.set_abort {
                set(self.cpu, None, null_mut());
            }
            status == 0
        }
    }

    pub fn is_cpu(&self) -> bool {
        self.gpu.is_null()
    }

    pub fn name(&self) -> String {
        let device = if self.gpu.is_null() { self.cpu } else { self.gpu };
        // SAFETY: the backend owns this name for its lifetime.
        unsafe { CStr::from_ptr((self.api.backend_name)(device)) }.to_string_lossy().into_owned()
    }
}
