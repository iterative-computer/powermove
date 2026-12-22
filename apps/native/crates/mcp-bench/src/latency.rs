//! Suite 2: Real wall-clock `run_script` latency & burst throughput benchmarks.
use crate::harness::BenchSession;
use serde::{Deserialize, Serialize};
use std::time::Instant;

const WARMUP_ITERS: usize = 2;
const MEASURED_ITERS: usize = 10;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LatencyStats {
    pub median_ms: f64,
    pub p95_ms: f64,
    pub mean_ms: f64,
    pub min_ms: f64,
    pub max_ms: f64,
    pub scripts_per_sec: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ScriptLatencyReport {
    pub warmup_iterations: usize,
    pub measured_iterations: usize,
    pub noop_script_ms: LatencyStats,
    pub edit_script_ms: LatencyStats,
    pub burst_10_scripts_total_ms: f64,
    pub burst_scripts_per_sec: f64,
}

fn summarize(samples: &[f64]) -> LatencyStats {
    let mut sorted = samples.to_vec();
    sorted.sort_by(f64::total_cmp);
    let n = sorted.len();
    let median_ms = if n == 0 {
        0.0
    } else if n % 2 == 1 {
        sorted[n / 2]
    } else {
        (sorted[n / 2 - 1] + sorted[n / 2]) / 2.0
    };
    let p95_idx = ((n as f64 * 0.95).ceil() as usize)
        .saturating_sub(1)
        .min(n.saturating_sub(1));
    let p95_ms = sorted.get(p95_idx).copied().unwrap_or(0.0);
    let sum: f64 = sorted.iter().sum();
    let mean_ms = if n == 0 { 0.0 } else { sum / n as f64 };
    let min_ms = sorted.first().copied().unwrap_or(0.0);
    let max_ms = sorted.last().copied().unwrap_or(0.0);
    let scripts_per_sec = if mean_ms > 0.0 {
        1000.0 / mean_ms
    } else {
        0.0
    };
    LatencyStats {
        median_ms: round3(median_ms),
        p95_ms: round3(p95_ms),
        mean_ms: round3(mean_ms),
        min_ms: round3(min_ms),
        max_ms: round3(max_ms),
        scripts_per_sec: round3(scripts_per_sec),
    }
}

fn round3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

pub fn run(session: &mut BenchSession) -> Result<ScriptLatencyReport, String> {
    let noop_src = "return 1 + 1;";
    for _ in 0..WARMUP_ITERS {
        let out = session.run_script(noop_src);
        if !out.ok {
            return Err(format!("noop warmup failed: {:?}", out.error));
        }
    }
    let mut noop_samples = Vec::with_capacity(MEASURED_ITERS);
    for _ in 0..MEASURED_ITERS {
        let out = session.run_script(noop_src);
        if !out.ok {
            return Err(format!("noop script failed: {:?}", out.error));
        }
        noop_samples.push(out.elapsed_ms);
    }

    let edit_src = r#"
const ids = [];
for (let i = 0; i < 5; i++) {
  const id = await pm.layers.add("solid", { name: `Bench-${i}`, duration: 4 });
  await pm.properties.set(id, "opacity", 80 - i * 10);
  await pm.properties.set(id, "position.x", 320 + i * 120);
  ids.push(id);
}
const st = await pm.project.state();
await pm.layers.remove(ids);
return { count: st.layerCount, revision: st.revision };
"#;
    for _ in 0..WARMUP_ITERS {
        let out = session.run_script(edit_src);
        if !out.ok {
            return Err(format!("edit warmup failed: {:?}", out.error));
        }
    }
    let mut edit_samples = Vec::with_capacity(MEASURED_ITERS);
    for _ in 0..MEASURED_ITERS {
        let out = session.run_script(edit_src);
        if !out.ok {
            return Err(format!("edit script failed: {:?}", out.error));
        }
        edit_samples.push(out.elapsed_ms);
    }

    let burst_scripts = [
        "return (await pm.project.state()).revision;",
        "const a = await pm.layers.add('solid', { name: 'Burst-1' }); return a;",
        "const [l] = await pm.layers.list(); await pm.properties.set(l.id, 'opacity', 75); return l.id;",
        "const [l] = await pm.layers.list(); const fx = await pm.effects.add(l.id, 'blur', { amount: 8 }); return fx.id;",
        "const t = await pm.text.add('Burst Title', { size: 48 }); return t;",
        "const s = await pm.layers.add('shape', { name: 'Burst Shape', content: { shape: 'rect', w: 120, h: 60 } }); return s;",
        "const ls = await pm.layers.list(); await pm.keyframes.set(ls[0].id, 'opacity', [{ time: 0, value: 0 }, { time: 1, value: 100 }]); return ls.length;",
        "const [l] = await pm.layers.list(); await pm.properties.set(l.id, 'opacity', 80); return l.id;",
        "const st = await pm.project.state(); return { layers: st.layerCount, revision: st.revision };",
        "const ls = await pm.layers.list(); await pm.layers.remove(ls.map((l) => l.id)); return (await pm.project.state()).layerCount;",
    ];
    let burst_start = Instant::now();
    for script in burst_scripts {
        let out = session.run_script(script);
        if !out.ok {
            return Err(format!("burst script failed: {:?}", out.error));
        }
    }
    let burst_10_scripts_total_ms = burst_start.elapsed().as_secs_f64() * 1000.0;
    let burst_scripts_per_sec = if burst_10_scripts_total_ms > 0.0 {
        (burst_scripts.len() as f64) / (burst_10_scripts_total_ms / 1000.0)
    } else {
        0.0
    };

    Ok(ScriptLatencyReport {
        warmup_iterations: WARMUP_ITERS,
        measured_iterations: MEASURED_ITERS,
        noop_script_ms: summarize(&noop_samples),
        edit_script_ms: summarize(&edit_samples),
        burst_10_scripts_total_ms: round3(burst_10_scripts_total_ms),
        burst_scripts_per_sec: round3(burst_scripts_per_sec),
    })
}
