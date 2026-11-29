//! Interactive MCP read/dispatch costs on a synthetic project.
//!
//! cargo bench -p pm-mcp --features synthetic --bench session_scale [-- 1000]
use std::time::{Duration, Instant};

use pm_kernel::project_io::{SaveOptions, SaveTarget};
use pm_mcp::{Automation, McpSession};
use serde_json::{Value, json};

fn reference_model(value: &Value) -> pm_model::Value {
    pm_model::json::parse(&serde_json::to_string(value).expect("serde JSON serialization"))
        .expect("serde JSON output parses")
}

fn direct_model(value: &Value) -> pm_model::Value {
    match value {
        Value::Null => pm_model::Value::Null,
        Value::Bool(value) => pm_model::Value::Bool(*value),
        Value::Number(number) => pm_model::Value::Number(number.as_f64().expect("serde number")),
        Value::String(text) => pm_model::Value::String(pm_model::JsString::from_text(text)),
        Value::Array(values) => pm_model::Value::Array(values.iter().map(direct_model).collect()),
        Value::Object(values) => pm_model::Value::Object(
            values
                .iter()
                .map(|(key, value)| (pm_model::JsString::from_text(key), direct_model(value)))
                .collect(),
        ),
    }
}

fn lossy_json(value: &pm_model::Value) -> Value {
    serde_json::from_str(&pm_model::json::to_canonical_string(value))
        .unwrap_or(Value::String(value.to_string_lossy()))
}

fn reference_json_value(value: &pm_model::Value) -> Value {
    match value {
        pm_model::Value::Array(items) => {
            Value::Array(items.iter().map(reference_json_value).collect())
        }
        pm_model::Value::Object(entries) => Value::Object(
            entries
                .iter()
                .map(|(key, value)| (key.to_string_lossy(), reference_json_value(value)))
                .collect(),
        ),
        scalar => lossy_json(scalar),
    }
}

fn direct_json_number(n: f64) -> Value {
    if !n.is_finite() {
        Value::Null
    } else if n == 0.0 {
        Value::from(0)
    } else if n.fract() == 0.0 && n.abs() < 9_007_199_254_740_992.0 {
        Value::from(n as i64)
    } else if n.fract() != 0.0 {
        serde_json::Number::from_f64(n).map_or(Value::Null, Value::Number)
    } else {
        serde_json::from_str(&pm_model::json::to_canonical_string(
            &pm_model::Value::Number(n),
        ))
        .unwrap_or(Value::Null)
    }
}

fn direct_json_value(value: &pm_model::Value) -> Value {
    match value {
        pm_model::Value::Null => Value::Null,
        pm_model::Value::Bool(value) => Value::Bool(*value),
        pm_model::Value::Number(n) => direct_json_number(*n),
        pm_model::Value::String(text) => Value::String(text.to_string_lossy()),
        pm_model::Value::Array(items) => {
            Value::Array(items.iter().map(direct_json_value).collect())
        }
        pm_model::Value::Object(entries) => Value::Object(
            entries
                .iter()
                .map(|(key, value)| (key.to_string_lossy(), direct_json_value(value)))
                .collect(),
        ),
    }
}

fn time_projection(label: &str, iterations: usize, mut call: impl FnMut()) {
    let mut times = Vec::with_capacity(iterations);
    for _ in 0..iterations {
        let started = Instant::now();
        call();
        times.push(started.elapsed());
    }
    println!(
        "{label:<28} median {:>8.3} ms  worst {:>8.3} ms  projection reference",
        median(times.clone()).as_secs_f64() * 1e3,
        times.iter().max().unwrap().as_secs_f64() * 1e3,
    );
}

fn median(mut values: Vec<Duration>) -> Duration {
    values.sort();
    values[values.len() / 2]
}

fn timed(label: &str, iterations: usize, mut call: impl FnMut(usize) -> Value) {
    let mut times = Vec::with_capacity(iterations);
    let mut bytes = 0;
    for iteration in 0..iterations {
        let started = Instant::now();
        let reply = call(iteration);
        times.push(started.elapsed());
        assert_eq!(reply["isError"], false, "{label}: {reply}");
        if iteration == 0 {
            bytes = serde_json::to_vec(&reply).map_or(0, |bytes| bytes.len());
        }
    }
    let worst = *times.iter().max().unwrap();
    println!(
        "{label:<28} median {:>8.3} ms  worst {:>8.3} ms  first-response-bytes {bytes}",
        median(times).as_secs_f64() * 1e3,
        worst.as_secs_f64() * 1e3,
    );
}

fn main() {
    let layers: usize = std::env::args()
        .nth(1)
        .and_then(|arg| arg.parse().ok())
        .unwrap_or(1000);
    let dir =
        std::env::temp_dir().join(format!("pm-session-scale-{}-{layers}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("scale.pmv");
    let kernel_project = pm_kernel::synthetic::project(layers);
    let serde_project: Value =
        serde_json::from_str(&pm_model::json::to_canonical_string(&kernel_project)).unwrap();
    time_projection("legacy serde-to-model", 10, || {
        std::hint::black_box(reference_model(std::hint::black_box(&serde_project)));
    });
    time_projection("direct serde-to-model", 20, || {
        std::hint::black_box(direct_model(std::hint::black_box(&serde_project)));
    });
    time_projection("legacy model-to-serde", 10, || {
        std::hint::black_box(reference_json_value(std::hint::black_box(&kernel_project)));
    });
    time_projection("direct model-to-serde", 20, || {
        std::hint::black_box(direct_json_value(std::hint::black_box(&kernel_project)));
    });
    let mut store = pm_kernel::DocumentStore::new_untitled(kernel_project);
    let plan = store
        .prepare_save(
            SaveTarget::SaveAs {
                path: path.clone(),
                replace: true,
            },
            SaveOptions::default(),
        )
        .unwrap();
    store.finish_save(plan.run().unwrap()).unwrap();
    drop(store);

    let mut host = Automation::new(dir.join("profile"), dir.join("exports")).unwrap();
    host.open_file("scale", path).unwrap();
    let mut session = McpSession::new(std::sync::Arc::new(std::sync::Mutex::new(host)));
    let started = session.call("start_session", json!({"prompt":"Session scale bench"}));
    assert_eq!(started["isError"], false, "{started}");

    let mut legacy_catalog_times = Vec::new();
    for _ in 0..100 {
        let started_at = Instant::now();
        // The former session implementation rebuilt the concatenated tool tree
        // and then copied that tree into a JSON array on every tools/list call.
        let tools = json!(
            pm_mcp::catalog::tools()
                .iter()
                .chain(pm_mcp::catalog::native_tools())
                .cloned()
                .collect::<Vec<_>>()
        );
        legacy_catalog_times.push(started_at.elapsed());
        assert!(tools.as_array().is_some_and(|tools| !tools.is_empty()));
    }
    println!(
        "{:<28} median {:>8.3} ms  worst {:>8.3} ms  reference implementation",
        "legacy tools/list projection",
        median(legacy_catalog_times.clone()).as_secs_f64() * 1e3,
        legacy_catalog_times.iter().max().unwrap().as_secs_f64() * 1e3,
    );

    let mut catalog_times = Vec::new();
    let mut catalog_bytes = 0;
    for iteration in 0..100 {
        let started_at = Instant::now();
        let tools = session.tools();
        catalog_times.push(started_at.elapsed());
        assert!(tools.as_array().is_some_and(|tools| !tools.is_empty()));
        if iteration == 0 {
            catalog_bytes = serde_json::to_vec(&tools).map_or(0, |bytes| bytes.len());
        }
    }
    println!(
        "{:<28} median {:>8.3} ms  worst {:>8.3} ms  first-response-bytes {catalog_bytes}",
        "tools/list",
        median(catalog_times.clone()).as_secs_f64() * 1e3,
        catalog_times.iter().max().unwrap().as_secs_f64() * 1e3,
    );
    timed("get_project_state", 60, |_| {
        session.call("get_project_state", json!({}))
    });
    timed("get_project_state indexOnly", 100, |_| {
        session.call(
            "get_project_state",
            json!({"indexOnly":true,"layerLimit":200}),
        )
    });
    timed("apply_commands set_property", 40, |iteration| {
        session.call(
            "apply_commands",
            json!({"commands":[{"type":"set_property","target":1,"path":"position.x","value":iteration}]}),
        )
    });
    let _ = session.call("finish_session", json!({"commit":false}));
    let _ = std::fs::remove_dir_all(&dir);
}
