//! One JSON request, one JSON result. The parent owns temp inputs and wall timeout.
use pm_compat_runner::{
    CompatRunner,
    host::{ExtensionHost, HostConfig},
    initial,
};
use serde_json::{Value, json};
use std::{
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
    sync::Arc,
    thread,
    time::{Duration, Instant},
};
type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

fn untitled() -> Result<pm_kernel::OpenSource> {
    Ok(pm_kernel::OpenSource::Untitled(pm_model::json::parse(
        &initial()["document"].to_string(),
    )?))
}
/// One project open in a fresh kernel, and the production host over `roots`,
/// waited for until it is ready or `seconds` pass.
fn start(
    source: pm_kernel::OpenSource,
    roots: Vec<PathBuf>,
    work: &Path,
    seconds: u64,
) -> Result<(pm_kernel::KernelActor, ExtensionHost)> {
    let actor = pm_kernel::KernelActor::spawn(pm_kernel::KernelConfig::default());
    let kernel = actor.handle();
    kernel
        .open("window", source)
        .wait()
        .ok_or("kernel stopped")??;
    let host = ExtensionHost::start(HostConfig {
        kernel,
        project: "window".into(),
        roots,
        cache: work.join("cache"),
        owner: None,
        text: None,
        wake: Arc::new(|| ()),
        frames: None,
        rasters: None,
        clipboard: None,
        vars: None,
    });
    let deadline = Instant::now() + Duration::from_secs(seconds);
    while !host.is_ready() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(5));
    }
    Ok((actor, host))
}
/// A Store release through the production host: admitted, confined, activated.
fn store(input: &Value) -> Result<Value> {
    fn copy(from: &Path, to: &Path) -> io::Result<()> {
        fs::create_dir_all(to)?;
        for entry in fs::read_dir(from)? {
            let (entry, target) = {
                let entry = entry?;
                let target = to.join(entry.file_name());
                (entry, target)
            };
            if entry.file_type()?.is_dir() {
                copy(&entry.path(), &target)?;
            } else {
                fs::copy(entry.path(), target)?;
            }
        }
        Ok(())
    }
    let directory = Path::new(input["extension"].as_str().ok_or("extension required")?);
    let raw: Value = serde_json::from_slice(&fs::read(directory.join("manifest.json"))?)?;
    let id = raw["id"].as_str().ok_or("manifest id")?;
    let root = Path::new(input["work"].as_str().ok_or("work directory required")?);
    let extensions = root.join("extensions");
    copy(directory, &extensions.join(id))?;
    fs::write(
        extensions
            .join(id)
            .join(pm_compat_runner::store_host::STORE_MARKER),
        json!({"repoId":id,"releaseId":input["release"]}).to_string(),
    )?;
    let (actor, host) = start(untitled()?, vec![extensions], root, 30)?;
    let record = host.records().into_iter().find(|r| r["id"] == id);
    let health = record.as_ref().map(|r| r["health"].clone());
    let definitions = host
        .contributions()
        .map_or(0, |c| c["definitions"].as_array().map_or(0, Vec::len));
    drop(host);
    actor.shutdown();
    Ok(
        json!({"version":1,"activation":{"ok":health.as_ref().is_some_and(|h| h["state"] == "ok")},
        "health":health,"definitions":definitions}),
    )
}
/// The definition set a folder of installed extensions contributes, as the
/// app's viewer and exports receive it (`pm-cli render --definitions`).
fn definitions(input: &Value) -> Result<Value> {
    let roots = Path::new(
        input["extensions"]
            .as_str()
            .ok_or("extensions directory required")?,
    );
    let root = Path::new(input["work"].as_str().ok_or("work directory required")?);
    let (actor, host) = start(untitled()?, vec![roots.to_path_buf()], root, 120)?;
    // A partial set would draw a project without some of its effects.
    if !host.is_ready() {
        return Err("the extensions did not finish loading within 120 s".into());
    }
    let definitions = host
        .contributions()
        .map(|c| c["definitions"].clone())
        .unwrap_or(json!([]));
    let records = host.records();
    drop(host);
    actor.shutdown();
    Ok(
        json!({"ready":true,"generation":1,"definitions":definitions,"missing":[],"records":records}),
    )
}
/// A whole profile through the production host, as a project window starts it:
/// every root, one shared realm, against a real project. Reports each record and
/// what reached the kernel.
fn profile(input: &Value) -> Result<Value> {
    let roots: Vec<PathBuf> = input["roots"]
        .as_array()
        .ok_or("roots required")?
        .iter()
        .filter_map(|r| r.as_str().map(Into::into))
        .collect();
    let root = Path::new(input["work"].as_str().ok_or("work directory required")?);
    let source = match input["project"].as_str() {
        Some(path) => pm_kernel::OpenSource::File(pm_kernel::open_project(
            Path::new(path),
            Default::default(),
        )?),
        None => untitled()?,
    };
    let (actor, host) = start(
        source,
        roots,
        root,
        input["seconds"].as_u64().unwrap_or(120),
    )?;
    // Late registrations (timers, promises) settle shortly after activation.
    thread::sleep(Duration::from_millis(500));
    let records = host.records();
    let contributions = host.contributions().map(|c| (*c).clone());
    let ready = host.is_ready();
    let toasts = host.take_toasts();
    drop(host);
    actor.shutdown();
    Ok(
        json!({"version":1,"ready":ready,"records":records,"contributions":contributions,"toasts":toasts}),
    )
}
fn run() -> Result<Value> {
    let mut input = String::new();
    io::stdin()
        .take(16 * 1024 * 1024 + 1)
        .read_to_string(&mut input)?;
    if input.len() > 16 * 1024 * 1024 {
        return Err("request too large".into());
    }
    let input: Value = serde_json::from_str(&input)?;
    if input["store"] == true {
        return store(&input);
    }
    if input["definitions"] == true {
        return definitions(&input);
    }
    if input.get("roots").is_some() {
        return profile(&input);
    }
    let initial = input.get("initial").cloned().unwrap_or_else(initial);
    let prelude = input
        .get("clock_fixture")
        .and_then(Value::as_str)
        .map(fs::read_to_string)
        .transpose()?
        .unwrap_or_default();
    let runner = CompatRunner::with_prelude(&initial, &prelude)?;
    if let Some(driver) = input["driver"].as_str() {
        runner.eval(&fs::read_to_string(driver)?)?;
    }
    let directory = Path::new(input["extension"].as_str().ok_or("extension required")?);
    let raw: Value = serde_json::from_slice(&fs::read(directory.join("manifest.json"))?)?;
    let manifest = pm_compat_runner::manifest::parse(&raw)?;
    let entry = manifest["entry"].as_str().unwrap_or("index.ts");
    let graph = runner.compile(directory, entry, 3)?;
    let activation = runner.install(&manifest, &graph.to_json())?;
    let mut results = vec![];
    if activation["ok"] == true {
        for expression in input["expressions"].as_array().into_iter().flatten() {
            results.push(runner.json(expression.as_str().ok_or("expression must be a string")?)?);
        }
    }
    let dom_batches = if input["inspect_dom"] == true {
        runner.take_dom_batches()
    } else {
        vec![]
    };
    Ok(
        json!({"version":1,"logic":"runtime-v8","activation":activation,"results":results,"dom_batches":dom_batches,"diagnostics":runner.diagnostics(),
            "gates":{"webkit_panels":false,"full_recorder":false}}),
    )
}
fn main() {
    match thread::spawn(run).join() {
        Ok(Ok(value)) => println!("{value}"),
        Ok(Err(error)) => {
            // The harness redirects stderr to its private disposable capture directory.
            eprintln!("{error}");
            std::process::exit(1)
        }
        Err(_) => {
            eprintln!("compat runner failed; inspect private capture artifacts");
            std::process::exit(1)
        }
    }
}
