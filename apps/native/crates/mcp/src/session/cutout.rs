//! `pm.media.cutout`: the subject of a video or a still cut out into a file of its own,
//! added to the project's media.
use super::*;
use std::cell::RefCell;

/// The pseudo-call `pm.media.cutout` makes.
pub const CUTOUT: &str = "script.cutout";

impl McpSession {
    /// Runs without the host lock and stops when the script does. The file
    /// is made in a folder of its own, copied into the project's media and
    /// thrown away.
    pub(crate) fn script_cutout(&mut self, args: &Value) -> Result<Value> {
        self.check_agent_grant()?;
        self.wait_for_pause()?;
        if self.active.as_ref().is_some_and(|a| a.access == "editor") {
            return Err(Error::invalid(
                "pm.media.cutout adds media to the project, which this run may not. Switch Approvals to Supervised, Auto, or Full access.",
            ));
        }
        let project = self
            .active_project()
            .map(str::to_owned)
            .ok_or_else(|| Error::invalid("Open a project first."))?;
        let (engine, request) = {
            let host = Automation::fenced(&self.host, self.active.as_ref().and_then(|a| a.document))?;
            let engine = host.engine.clone().ok_or_else(|| Error::unavailable("the engine (pm.media.cutout)"))?;
            let snapshot = host.freeze(&project)?;
            let (asset, layer) = crate::services::media_target(&snapshot.project, args)?;
            let request = crate::services::MediaRequest {
                operation: crate::services::MediaOperation::Probe,
                snapshot,
                arguments: args.clone(),
                asset,
                layer,
            };
            (engine, request)
        };
        if request.asset.as_ref().is_some_and(|a| a["imageSequence"].is_object()) {
            return Err(Error::invalid("pm.media.cutout: an image sequence can’t be cut out yet."));
        }
        let [start, end] = ["start", "end"].map(|k| args[k].as_f64());
        let (Some(start), Some(end)) = (start, end) else {
            return Err(Error::invalid("pm.media.cutout: which seconds of the media."));
        };
        let name = request.asset.as_ref().and_then(|a| a["name"].as_str()).unwrap_or("Video");
        let stem = std::path::Path::new(name).file_stem().map_or(name.into(), |s| s.to_string_lossy());
        let folder = tempfile::tempdir().map_err(|e| Error::invalid(format!("pm.media.cutout: {e}")))?;
        let name = format!("{} cutout", stem.replace(['/', ':'], "-"));
        let stop = self.watch_stop();
        let made = {
            let sink = RefCell::new((self.progress_sink.as_mut(), -1i64));
            let progress = |done: f64| {
                let mut sink = sink.borrow_mut();
                let percent = (done * 100.0) as i64;
                if percent > sink.1 {
                    sink.1 = percent;
                    if let Some(tell) = &mut sink.0 {
                        tell(json!({"message":"Cutting out the subject","done":percent,"total":100}));
                    }
                }
            };
            let subject = args["subject"].as_str().unwrap_or("auto");
            engine.cut_out(&request, (folder.path(), &name), (start, end), subject, &progress, &stop)?
        };
        // Work the person did meanwhile is where the project is now.
        self.dispatch("get_timeline", &json!({"limit":1}))?;
        self.cut_out_of = Some(made.source);
        let added = self.dispatch("import_media", &json!({"path":made.path}));
        self.cut_out_of = None;
        let added = added?;
        let mut out = json!({
            "assetId": added["assetId"],
            "subject": if made.person { "person" } else { "object" },
            "coverage": (made.coverage * 1000.0).round() / 1000.0,
            "frames": made.frames,
        });
        if cfg!(not(target_os = "macos")) {
            out["note"] = json!("On Linux subject makes no difference: \"person\", \"object\" and none all keep what stands out, people or not.");
        }
        Ok(out)
    }
}
