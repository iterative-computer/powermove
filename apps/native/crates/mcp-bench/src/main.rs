//! CLI binary `pm-mcp-bench` for saving baselines and comparing BEFORE vs AFTER reports.
use pm_mcp_bench::{
    BenchSuite, compare_reports, load_report, render_markdown_scorecard, run_benchmark_suite,
    save_json, write_text_file,
};
use std::{env, path::PathBuf, process};

fn usage() -> &'static str {
    "Usage:
  pm-mcp-bench [--suite all|malleability|editing|core] --save-baseline <path>
  pm-mcp-bench [--suite all|malleability|editing|core] --compare <baseline_path> [--out-json <path>] [--out-md <path>]
  pm-mcp-bench [--suite all|malleability|editing|core]
  pm-mcp-bench --help"
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!("{}", usage());
        return;
    }

    let mut suite = BenchSuite::All;
    let mut save_baseline: Option<PathBuf> = None;
    let mut compare_path: Option<PathBuf> = None;
    let mut out_json: Option<PathBuf> = None;
    let mut out_md: Option<PathBuf> = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--suite" => {
                i += 1;
                let Some(s) = args.get(i) else {
                    eprintln!("--suite requires a value\n{}", usage());
                    process::exit(2);
                };
                suite = match BenchSuite::parse(s) {
                    Ok(v) => v,
                    Err(e) => {
                        eprintln!("{e}\n{}", usage());
                        process::exit(2);
                    }
                };
            }
            "--save-baseline" => {
                i += 1;
                let Some(p) = args.get(i) else {
                    eprintln!("--save-baseline requires a path\n{}", usage());
                    process::exit(2);
                };
                save_baseline = Some(PathBuf::from(p));
            }
            "--compare" => {
                i += 1;
                let Some(p) = args.get(i) else {
                    eprintln!("--compare requires a path\n{}", usage());
                    process::exit(2);
                };
                compare_path = Some(PathBuf::from(p));
            }
            "--out-json" => {
                i += 1;
                let Some(p) = args.get(i) else {
                    eprintln!("--out-json requires a path\n{}", usage());
                    process::exit(2);
                };
                out_json = Some(PathBuf::from(p));
            }
            "--out-md" => {
                i += 1;
                let Some(p) = args.get(i) else {
                    eprintln!("--out-md requires a path\n{}", usage());
                    process::exit(2);
                };
                out_md = Some(PathBuf::from(p));
            }
            other => {
                eprintln!("Unknown argument: {other}\n{}", usage());
                process::exit(2);
            }
        }
        i += 1;
    }

    if save_baseline.is_some() && compare_path.is_some() {
        eprintln!("Pass either --save-baseline or --compare, not both.");
        process::exit(2);
    }

    let report = match run_benchmark_suite(suite) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("Benchmark failed: {e}");
            process::exit(1);
        }
    };

    if let Some(path) = save_baseline {
        if let Err(e) = save_json(&path, &report) {
            eprintln!("Failed to save baseline: {e}");
            process::exit(1);
        }
        println!(
            "Saved baseline to {} (profile={}, git_head={})",
            path.display(),
            report.build_profile,
            report.git_head
        );
        println!(
            "  1. capability_battery: {}/{} ({:.1}%, {} walls)",
            report.capability_battery.passed,
            report.capability_battery.total,
            report.capability_battery.pass_rate_pct,
            report.capability_battery.walls_hit
        );
        println!(
            "  2. script_latency: noop median={:.2}ms p95={:.2}ms | edit median={:.2}ms | burst10={:.2}ms ({:.2}/s)",
            report.script_latency.noop_script_ms.median_ms,
            report.script_latency.noop_script_ms.p95_ms,
            report.script_latency.edit_script_ms.median_ms,
            report.script_latency.burst_10_scripts_total_ms,
            report.script_latency.burst_scripts_per_sec
        );
        println!(
            "  3. wire_efficiency: overview={}B | discovery={} calls / {}B | ae_transform={}",
            report.wire_efficiency.overview_bytes,
            report.wire_efficiency.full_discovery_calls,
            report.wire_efficiency.full_discovery_bytes,
            if report.wire_efficiency.ae_transform_available {
                "available"
            } else {
                "blocked"
            }
        );
        println!(
            "  4. control_surface: {}/{} mutable ({:.1}%)",
            report.control_surface.mutable_subsystems,
            report.control_surface.total_subsystems,
            report.control_surface.coverage_pct
        );
        println!(
            "  5. streaming_and_guidance_integrity: glue_defects={}/{} (oversplit={}) | stale_guidance_refs={}",
            report.streaming_and_guidance_integrity.glue_defects,
            report.streaming_and_guidance_integrity.streaming_cases_total,
            report.streaming_and_guidance_integrity.oversplit_defects,
            report.streaming_and_guidance_integrity.stale_guidance_refs
        );
        println!(
            "  6. malleability: {}/{} ({:.1}%)",
            report.malleability.passed,
            report.malleability.total,
            report.malleability.pass_rate_pct
        );
        println!(
            "  7. editing_integrity: {}/{} ({:.1}%)",
            report.editing_integrity.passed,
            report.editing_integrity.total,
            report.editing_integrity.pass_rate_pct
        );
        return;
    }

    if let Some(baseline_path) = compare_path {
        let before = match load_report(&baseline_path) {
            Ok(b) => b,
            Err(e) => {
                eprintln!("Failed to load baseline: {e}");
                process::exit(1);
            }
        };
        let cmp = compare_reports(&before, &report);
        let md = render_markdown_scorecard(&before, &report, &cmp);
        println!("{md}");
        if let Some(path) = out_json
            && let Err(e) = save_json(
                &path,
                &serde_json::json!({
                    "before": before,
                    "after": report,
                    "comparison": cmp,
                }),
            )
        {
            eprintln!("Failed to write comparison JSON: {e}");
            process::exit(1);
        }
        if let Some(path) = out_md
            && let Err(e) = write_text_file(&path, &md)
        {
            eprintln!("Failed to write comparison Markdown: {e}");
            process::exit(1);
        }
        return;
    }

    println!(
        "{}",
        serde_json::to_string_pretty(&report).expect("serialize report")
    );
}
