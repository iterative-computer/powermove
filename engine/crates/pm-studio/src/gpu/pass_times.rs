//! What each named pass cost the GPU, for `STUDIO_PASS_TIMES=1`. Unlike the
//! clock on the wall it does not count waiting behind a busy CPU.
use std::sync::{Mutex, OnceLock};

const PASSES: u32 = 512;

struct Times {
    device: wgpu::Device,
    queue: wgpu::Queue,
    set: wgpu::QuerySet,
    labels: Mutex<Vec<&'static str>>,
}
static TIMES: OnceLock<Times> = OnceLock::new();

/// Time the passes of this device. The first one that asks is the one measured.
pub(super) fn begin(device: &wgpu::Device, queue: &wgpu::Queue) {
    if std::env::var_os("STUDIO_PASS_TIMES").is_none() || !device.features().contains(wgpu::Features::TIMESTAMP_QUERY) {
        return;
    }
    TIMES.get_or_init(|| Times {
        device: device.clone(),
        queue: queue.clone(),
        set: device.create_query_set(&wgpu::QuerySetDescriptor {
            label: Some("studio pass times"),
            ty: wgpu::QueryType::Timestamp,
            count: PASSES * 2,
        }),
        labels: Mutex::default(),
    });
}

/// Where the pass called `label` writes its times.
pub(super) fn writes(label: &'static str) -> Option<wgpu::ComputePassTimestampWrites<'static>> {
    let times = TIMES.get()?;
    let mut labels = times.labels.lock().unwrap();
    let i = labels.len() as u32;
    if i >= PASSES {
        return None;
    }
    labels.push(label);
    Some(wgpu::ComputePassTimestampWrites {
        query_set: &times.set,
        beginning_of_pass_write_index: Some(i * 2),
        end_of_pass_write_index: Some(i * 2 + 1),
    })
}

/// Whether playing frames, which never start anew, left enough to print.
pub(super) fn many() -> bool {
    TIMES.get().is_some_and(|times| times.labels.lock().unwrap().len() > 60)
}

/// Print the passes since the last call, in order, and start again.
pub(super) fn print() {
    let Some(times) = TIMES.get() else { return };
    let labels = std::mem::take(&mut *times.labels.lock().unwrap());
    if labels.is_empty() {
        return;
    }
    let size = labels.len() as u64 * 16;
    let buffer = |usage| times.device.create_buffer(&wgpu::BufferDescriptor { label: None, size, usage, mapped_at_creation: false });
    let resolved = buffer(wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC);
    let read = buffer(wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST);
    let mut enc = times.device.create_command_encoder(&Default::default());
    enc.resolve_query_set(&times.set, 0..labels.len() as u32 * 2, &resolved, 0);
    enc.copy_buffer_to_buffer(&resolved, 0, &read, 0, size);
    times.queue.submit([enc.finish()]);
    read.slice(..).map_async(wgpu::MapMode::Read, |_| {});
    let _ = times.device.poll(wgpu::PollType::wait_indefinitely());
    let Ok(data) = read.slice(..).get_mapped_range() else { return };
    let ticks: &[u64] = bytemuck::cast_slice(&data);
    let period = f64::from(times.queue.get_timestamp_period()) * 1e-6;
    let line: Vec<_> = labels
        .iter()
        .zip(ticks.chunks_exact(2))
        .map(|(label, t)| format!("{}={:.2}", label.trim_start_matches("studio ").replace(' ', "_"), t[1].saturating_sub(t[0]) as f64 * period))
        .collect();
    eprintln!("  [PASS_TIMES] {}", line.join(" "));
}
