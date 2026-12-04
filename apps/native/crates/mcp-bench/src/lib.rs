//! Automated, real-execution benchmark crate for Powermove MCP & Agent surfaces.
pub mod capability;
pub mod editing;
pub mod harness;
pub mod integrity;
pub mod latency;
pub mod malleability;
pub mod surface;
pub mod wire;

use capability::CapabilityBatteryReport;
use editing::EditingIntegrityReport;
use harness::{BenchSession, repo_root};
use integrity::StreamingAndGuidanceReport;
use latency::{LatencyStats, ScriptLatencyReport};
use malleability::MalleabilityReport;
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::Path,
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};
use surface::ControlSurfaceReport;
use wire::WireEfficiencyReport;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum BenchSuite {
    #[default]
    All,
    Malleability,
    Editing,
    Core,
}

impl BenchSuite {
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "all" => Ok(Self::All),
            "malleability" => Ok(Self::Malleability),
            "editing" => Ok(Self::Editing),
            "core" => Ok(Self::Core),
            other => Err(format!(
                "Unknown suite {other:?}; expected all|malleability|editing|core"
            )),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BenchReport {
    pub schema_version: u32,
    pub timestamp_unix: u64,
    pub git_head: String,
    pub build_profile: String,
    pub capability_battery: CapabilityBatteryReport,
    pub script_latency: ScriptLatencyReport,
    pub wire_efficiency: WireEfficiencyReport,
    pub control_surface: ControlSurfaceReport,
    pub streaming_and_guidance_integrity: StreamingAndGuidanceReport,
    #[serde(default)]
    pub malleability: MalleabilityReport,
    #[serde(default)]
    pub editing_integrity: EditingIntegrityReport,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MetricDelta {
    pub metric: String,
    pub before: f64,
    pub after: f64,
    pub delta: f64,
    pub ratio: Option<f64>,
    pub pct_change: Option<f64>,
    pub unit: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ComparisonReport {
    pub before_git_head: String,
    pub after_git_head: String,
    pub before_profile: String,
    pub after_profile: String,
    pub metrics: Vec<MetricDelta>,
    pub fixed_tasks: Vec<usize>,
    pub regressed_tasks: Vec<usize>,
    pub newly_mutable_subsystems: Vec<String>,
    #[serde(default)]
    pub fixed_malleability: Vec<String>,
    #[serde(default)]
    pub regressed_malleability: Vec<String>,
    #[serde(default)]
    pub fixed_editing: Vec<String>,
    #[serde(default)]
    pub regressed_editing: Vec<String>,
}

fn git_head() -> String {
    Command::new("git")
        .args(["rev-parse", "--short", "HEAD"])
        .current_dir(repo_root())
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown".to_owned())
}

fn build_profile() -> &'static str {
    if cfg!(debug_assertions) {
        "debug"
    } else {
        "release"
    }
}

fn empty_capability_report() -> CapabilityBatteryReport {
    CapabilityBatteryReport {
        passed: 0,
        total: 0,
        pass_rate_pct: 0.0,
        walls_hit: 0,
        tasks: Vec::new(),
    }
}

fn empty_latency_stats() -> LatencyStats {
    LatencyStats {
        median_ms: 0.0,
        p95_ms: 0.0,
        mean_ms: 0.0,
        min_ms: 0.0,
        max_ms: 0.0,
        scripts_per_sec: 0.0,
    }
}

fn empty_latency_report() -> ScriptLatencyReport {
    ScriptLatencyReport {
        warmup_iterations: 0,
        measured_iterations: 0,
        noop_script_ms: empty_latency_stats(),
        edit_script_ms: empty_latency_stats(),
        burst_10_scripts_total_ms: 0.0,
        burst_scripts_per_sec: 0.0,
    }
}

fn empty_wire_report() -> WireEfficiencyReport {
    WireEfficiencyReport {
        overview_bytes: 0,
        overview_text_bytes: 0,
        compact_overview_available: false,
        compact_overview_bytes: None,
        full_discovery_calls: 0,
        full_discovery_bytes: 0,
        full_discovery_surfaces_missing: Vec::new(),
        full_discovery_fallback_probe_bytes: 0,
        ae_transform_available: false,
        ae_transform_calls: 0,
        ae_transform_bytes: 0,
        ae_transform_blocked_reason: None,
        ae_transform_ts_diagnostics: 0,
    }
}

fn empty_surface_report() -> ControlSurfaceReport {
    ControlSurfaceReport {
        mutable_subsystems: 0,
        total_subsystems: 0,
        coverage_pct: 0.0,
        subsystems: Vec::new(),
    }
}

fn empty_integrity_report() -> StreamingAndGuidanceReport {
    StreamingAndGuidanceReport {
        streaming_cases_total: 0,
        glue_defects: 0,
        oversplit_defects: 0,
        streaming_defect_examples: Vec::new(),
        stale_guidance_refs: 0,
        guidance_findings: Vec::new(),
    }
}

pub fn run_benchmark() -> Result<BenchReport, String> {
    run_benchmark_suite(BenchSuite::All)
}

pub fn run_benchmark_suite(suite: BenchSuite) -> Result<BenchReport, String> {
    let timestamp_unix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());

    let run_core = matches!(suite, BenchSuite::All | BenchSuite::Core);
    let run_malleability = matches!(suite, BenchSuite::All | BenchSuite::Malleability);
    let run_editing = matches!(suite, BenchSuite::All | BenchSuite::Editing);

    let capability_battery = if run_core {
        let mut cap_session = BenchSession::new("pm-mcp-bench capability")?;
        capability::run(&mut cap_session)
    } else {
        empty_capability_report()
    };

    let script_latency = if run_core {
        let mut lat_session = BenchSession::new("pm-mcp-bench latency")?;
        latency::run(&mut lat_session)?
    } else {
        empty_latency_report()
    };

    let wire_efficiency = if run_core {
        let mut wire_session = BenchSession::new("pm-mcp-bench wire")?;
        wire::run(&mut wire_session)
    } else {
        empty_wire_report()
    };

    let control_surface = if run_core {
        let mut surf_session = BenchSession::new("pm-mcp-bench surface")?;
        surface::run(&mut surf_session)
    } else {
        empty_surface_report()
    };

    let streaming_and_guidance_integrity = if run_core {
        integrity::run()
    } else {
        empty_integrity_report()
    };

    let malleability = if run_malleability {
        malleability::run()
    } else {
        MalleabilityReport::default()
    };

    let editing_integrity = if run_editing {
        editing::run()
    } else {
        EditingIntegrityReport::default()
    };

    Ok(BenchReport {
        schema_version: 2,
        timestamp_unix,
        git_head: git_head(),
        build_profile: build_profile().to_owned(),
        capability_battery,
        script_latency,
        wire_efficiency,
        control_surface,
        streaming_and_guidance_integrity,
        malleability,
        editing_integrity,
    })
}

fn delta_row(metric: &str, before: f64, after: f64, unit: &str) -> MetricDelta {
    let delta = after - before;
    let ratio = (before.abs() > f64::EPSILON).then(|| after / before);
    let pct_change = (before.abs() > f64::EPSILON).then(|| ((after - before) / before) * 100.0);
    MetricDelta {
        metric: metric.to_owned(),
        before,
        after,
        delta,
        ratio,
        pct_change,
        unit: unit.to_owned(),
    }
}

pub fn compare_reports(before: &BenchReport, after: &BenchReport) -> ComparisonReport {
    let metrics = vec![
        delta_row(
            "capability_battery.passed",
            before.capability_battery.passed as f64,
            after.capability_battery.passed as f64,
            "tasks",
        ),
        delta_row(
            "capability_battery.pass_rate_pct",
            before.capability_battery.pass_rate_pct,
            after.capability_battery.pass_rate_pct,
            "%",
        ),
        delta_row(
            "capability_battery.walls_hit",
            before.capability_battery.walls_hit as f64,
            after.capability_battery.walls_hit as f64,
            "walls",
        ),
        delta_row(
            "script_latency.noop_median_ms",
            before.script_latency.noop_script_ms.median_ms,
            after.script_latency.noop_script_ms.median_ms,
            "ms",
        ),
        delta_row(
            "script_latency.noop_p95_ms",
            before.script_latency.noop_script_ms.p95_ms,
            after.script_latency.noop_script_ms.p95_ms,
            "ms",
        ),
        delta_row(
            "script_latency.edit_median_ms",
            before.script_latency.edit_script_ms.median_ms,
            after.script_latency.edit_script_ms.median_ms,
            "ms",
        ),
        delta_row(
            "script_latency.burst_10_total_ms",
            before.script_latency.burst_10_scripts_total_ms,
            after.script_latency.burst_10_scripts_total_ms,
            "ms",
        ),
        delta_row(
            "script_latency.burst_scripts_per_sec",
            before.script_latency.burst_scripts_per_sec,
            after.script_latency.burst_scripts_per_sec,
            "scripts/s",
        ),
        delta_row(
            "wire_efficiency.overview_bytes",
            before.wire_efficiency.overview_bytes as f64,
            after.wire_efficiency.overview_bytes as f64,
            "bytes",
        ),
        delta_row(
            "wire_efficiency.min_discovery_schema_bytes",
            before
                .wire_efficiency
                .compact_overview_bytes
                .unwrap_or(before.wire_efficiency.overview_bytes) as f64,
            after
                .wire_efficiency
                .compact_overview_bytes
                .unwrap_or(after.wire_efficiency.overview_bytes) as f64,
            "bytes",
        ),
        delta_row(
            "wire_efficiency.missing_discovery_surfaces",
            before.wire_efficiency.full_discovery_surfaces_missing.len() as f64,
            after.wire_efficiency.full_discovery_surfaces_missing.len() as f64,
            "surfaces",
        ),
        delta_row(
            "wire_efficiency.ae_transform_available",
            if before.wire_efficiency.ae_transform_available {
                1.0
            } else {
                0.0
            },
            if after.wire_efficiency.ae_transform_available {
                1.0
            } else {
                0.0
            },
            "bool",
        ),
        delta_row(
            "wire_efficiency.full_discovery_calls",
            before.wire_efficiency.full_discovery_calls as f64,
            after.wire_efficiency.full_discovery_calls as f64,
            "calls",
        ),
        delta_row(
            "wire_efficiency.full_discovery_bytes",
            before.wire_efficiency.full_discovery_bytes as f64,
            after.wire_efficiency.full_discovery_bytes as f64,
            "bytes",
        ),
        delta_row(
            "control_surface.mutable_subsystems",
            before.control_surface.mutable_subsystems as f64,
            after.control_surface.mutable_subsystems as f64,
            "subsystems",
        ),
        delta_row(
            "control_surface.coverage_pct",
            before.control_surface.coverage_pct,
            after.control_surface.coverage_pct,
            "%",
        ),
        delta_row(
            "streaming_integrity.glue_defects",
            before.streaming_and_guidance_integrity.glue_defects as f64,
            after.streaming_and_guidance_integrity.glue_defects as f64,
            "defects",
        ),
        delta_row(
            "streaming_integrity.stale_guidance_refs",
            before
                .streaming_and_guidance_integrity
                .stale_guidance_refs as f64,
            after
                .streaming_and_guidance_integrity
                .stale_guidance_refs as f64,
            "refs",
        ),
        delta_row(
            "malleability.passed",
            before.malleability.passed as f64,
            after.malleability.passed as f64,
            "scenarios",
        ),
        delta_row(
            "malleability.pass_rate_pct",
            before.malleability.pass_rate_pct,
            after.malleability.pass_rate_pct,
            "%",
        ),
        delta_row(
            "editing_integrity.passed",
            before.editing_integrity.passed as f64,
            after.editing_integrity.passed as f64,
            "scenarios",
        ),
        delta_row(
            "editing_integrity.pass_rate_pct",
            before.editing_integrity.pass_rate_pct,
            after.editing_integrity.pass_rate_pct,
            "%",
        ),
    ];

    let mut fixed_tasks = Vec::new();
    let mut regressed_tasks = Vec::new();
    for after_task in &after.capability_battery.tasks {
        if let Some(before_task) = before
            .capability_battery
            .tasks
            .iter()
            .find(|t| t.id == after_task.id)
        {
            if !before_task.passed && after_task.passed {
                fixed_tasks.push(after_task.id);
            } else if before_task.passed && !after_task.passed {
                regressed_tasks.push(after_task.id);
            }
        }
    }

    let mut newly_mutable_subsystems = Vec::new();
    for after_sub in &after.control_surface.subsystems {
        if after_sub.mutable
            && before
                .control_surface
                .subsystems
                .iter()
                .find(|s| s.id == after_sub.id)
                .is_some_and(|b| !b.mutable)
        {
            newly_mutable_subsystems.push(after_sub.id.clone());
        }
    }

    let mut fixed_malleability = Vec::new();
    let mut regressed_malleability = Vec::new();
    for after_s in &after.malleability.scenarios {
        if let Some(before_s) = before
            .malleability
            .scenarios
            .iter()
            .find(|s| s.id == after_s.id)
        {
            if !before_s.passed && after_s.passed {
                fixed_malleability.push(after_s.id.clone());
            } else if before_s.passed && !after_s.passed {
                regressed_malleability.push(after_s.id.clone());
            }
        }
    }

    let mut fixed_editing = Vec::new();
    let mut regressed_editing = Vec::new();
    for after_s in &after.editing_integrity.scenarios {
        if let Some(before_s) = before
            .editing_integrity
            .scenarios
            .iter()
            .find(|s| s.id == after_s.id)
        {
            if !before_s.passed && after_s.passed {
                fixed_editing.push(after_s.id.clone());
            } else if before_s.passed && !after_s.passed {
                regressed_editing.push(after_s.id.clone());
            }
        }
    }

    ComparisonReport {
        before_git_head: before.git_head.clone(),
        after_git_head: after.git_head.clone(),
        before_profile: before.build_profile.clone(),
        after_profile: after.build_profile.clone(),
        metrics,
        fixed_tasks,
        regressed_tasks,
        newly_mutable_subsystems,
        fixed_malleability,
        regressed_malleability,
        fixed_editing,
        regressed_editing,
    }
}

pub fn render_markdown_scorecard(
    before: &BenchReport,
    after: &BenchReport,
    cmp: &ComparisonReport,
) -> String {
    let mut out = String::new();
    out.push_str("# Powermove MCP Benchmark Scorecard (BEFORE vs AFTER)\n\n");
    out.push_str(&format!(
        "- **BEFORE**: `{}` ({})\n- **AFTER**: `{}` ({})\n\n",
        before.git_head, before.build_profile, after.git_head, after.build_profile
    ));
    out.push_str("| Metric | BEFORE | AFTER | Delta | Ratio | % Change |\n");
    out.push_str("| --- | ---: | ---: | ---: | ---: | ---: |\n");
    for m in &cmp.metrics {
        let ratio_str = m
            .ratio
            .map_or_else(|| "n/a".into(), |r| format!("{r:.2}x"));
        let pct_str = m
            .pct_change
            .map_or_else(|| "n/a".into(), |p| format!("{p:+.1}%"));
        out.push_str(&format!(
            "| {} ({}) | {:.2} | {:.2} | {:+.2} | {} | {} |\n",
            m.metric, m.unit, m.before, m.after, m.delta, ratio_str, pct_str
        ));
    }
    out.push_str(&format!(
        "\n- **Fixed capability tasks**: {:?}\n- **Regressed capability tasks**: {:?}\n- **Newly mutable subsystems**: {:?}\n- **Fixed malleability scenarios**: {:?}\n- **Regressed malleability scenarios**: {:?}\n- **Fixed editing scenarios**: {:?}\n- **Regressed editing scenarios**: {:?}\n",
        cmp.fixed_tasks,
        cmp.regressed_tasks,
        cmp.newly_mutable_subsystems,
        cmp.fixed_malleability,
        cmp.regressed_malleability,
        cmp.fixed_editing,
        cmp.regressed_editing,
    ));
    out
}

pub fn write_text_file(path: &Path, content: &str) -> Result<(), String> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent).map_err(|e| format!("create_dir_all {}: {e}", parent.display()))?;
    }
    fs::write(path, content).map_err(|e| format!("write {}: {e}", path.display()))
}

pub fn save_json<T: Serialize>(path: &Path, value: &T) -> Result<(), String> {
    let json = serde_json::to_string_pretty(value).map_err(|e| format!("serialize: {e}"))?;
    write_text_file(path, &json)
}

pub fn load_report(path: &Path) -> Result<BenchReport, String> {
    let raw = fs::read_to_string(path).map_err(|e| format!("read {}: {e}", path.display()))?;
    serde_json::from_str(&raw).map_err(|e| format!("parse {}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn capability_battery_has_30_unique_tasks_and_baseline_core_passes() {
        let mut session = BenchSession::new("test-capability").unwrap();
        let report = capability::run(&mut session);
        assert_eq!(report.total, 30);
        assert_eq!(report.tasks.len(), 30);
        let ids: HashSet<usize> = report.tasks.iter().map(|t| t.id).collect();
        assert_eq!(ids.len(), 30);
        assert_eq!(report.passed + report.walls_hit, report.total);
        // Baseline tasks 25..=30 must always pass.
        for task in report.tasks.iter().filter(|t| t.id >= 25) {
            assert!(
                task.passed,
                "baseline task {} ({}) failed: {:?}",
                task.id, task.name, task.wall_reason
            );
        }
    }

    #[test]
    fn script_latency_measures_all_benchmarks() {
        let mut session = BenchSession::new("test-latency").unwrap();
        let report = latency::run(&mut session).unwrap();
        assert_eq!(report.warmup_iterations, 2);
        assert_eq!(report.measured_iterations, 10);
        assert!(report.noop_script_ms.median_ms > 0.0);
        assert!(report.noop_script_ms.p95_ms >= report.noop_script_ms.median_ms);
        assert!(report.edit_script_ms.median_ms > 0.0);
        assert!(report.burst_10_scripts_total_ms > 0.0);
        assert!(report.burst_scripts_per_sec > 0.0);
    }

    #[test]
    fn wire_and_surface_and_integrity_are_deterministic() {
        let mut s1 = BenchSession::new("test-wire-surface").unwrap();
        let wire_report = wire::run(&mut s1);
        assert!(wire_report.overview_bytes > 1000);
        assert!(wire_report.full_discovery_calls >= 3);

        let surface_report = surface::run(&mut s1);
        assert_eq!(surface_report.total_subsystems, 16);
        assert!(surface_report.mutable_subsystems >= 1);
        assert!(
            surface_report
                .subsystems
                .iter()
                .find(|s| s.id == "compositions_and_layers")
                .is_some_and(|s| s.mutable)
        );

        let integrity_a = integrity::run();
        let integrity_b = integrity::run();
        assert_eq!(integrity_a.streaming_cases_total, 100);
        assert_eq!(integrity_a.glue_defects, integrity_b.glue_defects);
        assert_eq!(integrity_a.oversplit_defects, 0);
        assert_eq!(
            integrity_a.stale_guidance_refs,
            integrity_b.stale_guidance_refs
        );
    }

    #[test]
    fn compare_reports_computes_exact_deltas_and_markdown() {
        let mut session = BenchSession::new("test-compare").unwrap();
        let mut before = BenchReport {
            schema_version: 2,
            timestamp_unix: 100,
            git_head: "before".into(),
            build_profile: "debug".into(),
            capability_battery: capability::run(&mut session),
            script_latency: latency::run(&mut session).unwrap(),
            wire_efficiency: wire::run(&mut session),
            control_surface: surface::run(&mut session),
            streaming_and_guidance_integrity: integrity::run(),
            malleability: malleability::run(),
            editing_integrity: editing::run(),
        };
        if before.capability_battery.tasks[0].passed {
            before.capability_battery.tasks[0].passed = false;
            before.capability_battery.passed = before.capability_battery.passed.saturating_sub(1);
            before.capability_battery.walls_hit += 1;
        }
        if before.control_surface.subsystems[1].mutable {
            before.control_surface.subsystems[1].readable = false;
            before.control_surface.subsystems[1].writable = false;
            before.control_surface.subsystems[1].mutable = false;
            before.control_surface.mutable_subsystems =
                before.control_surface.mutable_subsystems.saturating_sub(1);
        }
        let mut after = before.clone();
        after.git_head = "after".into();
        after.capability_battery.tasks[0].passed = true;
        after.capability_battery.passed += 1;
        after.capability_battery.walls_hit = after.capability_battery.walls_hit.saturating_sub(1);
        after.control_surface.subsystems[1].readable = true;
        after.control_surface.subsystems[1].writable = true;
        after.control_surface.subsystems[1].mutable = true;
        after.control_surface.mutable_subsystems += 1;

        let cmp = compare_reports(&before, &after);
        assert_eq!(cmp.fixed_tasks, vec![1]);
        assert!(cmp.regressed_tasks.is_empty());
        assert_eq!(
            cmp.newly_mutable_subsystems,
            vec!["active_tool_and_variant".to_owned()]
        );
        let md = render_markdown_scorecard(&before, &after, &cmp);
        assert!(md.contains("Powermove MCP Benchmark Scorecard"));
        assert!(md.contains("capability_battery.passed"));
        assert!(md.contains("malleability.passed"));
        assert!(md.contains("editing_integrity.passed"));
    }

    #[test]
    fn bench_suite_selection_runs_targeted_suites() {
        assert_eq!(BenchSuite::parse("all").unwrap(), BenchSuite::All);
        assert_eq!(BenchSuite::parse("malleability").unwrap(), BenchSuite::Malleability);
        assert_eq!(BenchSuite::parse("editing").unwrap(), BenchSuite::Editing);
        assert_eq!(BenchSuite::parse("core").unwrap(), BenchSuite::Core);
        assert!(BenchSuite::parse("invalid").is_err());

        let m_only = run_benchmark_suite(BenchSuite::Malleability).unwrap();
        assert_eq!(m_only.schema_version, 2);
        assert_eq!(m_only.malleability.total, 14);
        assert_eq!(m_only.editing_integrity.total, 0);
        assert_eq!(m_only.capability_battery.total, 0);
    }
}
