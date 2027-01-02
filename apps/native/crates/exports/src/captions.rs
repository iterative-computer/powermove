//! Captions as subtitle files.
use crate::{Error, ExportChild, Result, export_file_name, project::model, request::write_text};
use serde_json::{Value, json};

/// A captions layer of project `p` as `args` asks for it: its file text, the
/// sentences to translate, or a translation timed to the speech.
pub fn export(p: &Value, args: &Value, child: &dyn ExportChild, folder: &std::path::Path) -> Result<Value> {
    let layer = p["layers"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|l| l["id"] == args["layerId"] && l["type"] == "captions")
        .ok_or_else(|| Error::invalid("Read a captions layer ID from get_project_state."))?;
    let format = args["format"].as_str().unwrap_or("srt");
    let from = layer["from"].as_f64().unwrap_or(0.);
    let source_cues = || {
        let mut n = 0;
        pm_captions::normalize_cues(&layer["d"]["cues"], &mut || {
            n += 1;
            format!("c{n}")
        })
    };
    // The sentences to translate, in composition seconds.
    if args["sentences"] == true {
        let list: Vec<Value> = pm_captions::deliver::sentences(&source_cues())
            .iter()
            .enumerate()
            .map(|(i, w)| json!({"i": i, "text": w.iter().map(|x| x.text.as_str()).collect::<Vec<_>>().join(" "), "start": round(from + w[0].start), "end": round(from + w[w.len() - 1].end)}))
            .collect();
        return Ok(json!({"layerId": layer["id"], "sentences": list}));
    }
    // A translation, one line per sentence: re-timed to the speech and
    // cut to the rules (composition seconds).
    if let Some(lines) = args["translate"].as_array() {
        let lines: Vec<String> = lines.iter().map(|l| l.as_str().unwrap_or_default().to_owned()).collect();
        let rules: pm_captions::deliver::Rules = serde_json::from_value(args.get("rules").cloned().filter(|r| r.is_object()).unwrap_or(json!({})))
            .map_err(|e| Error::invalid(format!("Caption rules: {e}")))?;
        let timed = pm_captions::deliver::translated(&source_cues(), &lines).map_err(Error::invalid)?;
        let (out, report) = pm_captions::deliver::deliver(&timed, &rules.sane());
        let cues: Vec<Value> = out.iter().map(|c| json!({"start": round(from + c.start), "end": round(from + c.end), "text": c.text})).collect();
        return Ok(json!({"layerId": layer["id"], "cues": cues, "report": report}));
    }
    let mut result = json!({"layerId":layer["id"],"format":format,"cues":layer["d"]["cues"].as_array().map_or(0,Vec::len)});
    // Deliverable rules: the cues re-cut by phrase from their words
    // (characters per line, lines, durations, reading speed, fillers).
    let text = match args.get("rules").filter(|r| r.is_object()) {
        Some(rules) => {
            let rules: pm_captions::deliver::Rules = serde_json::from_value(rules.clone())
                .map_err(|e| Error::invalid(format!("Caption rules: {e}")))?;
            let (out, report, text) = delivered(layer, format, &rules);
            result["cues"] = json!(out.len());
            if report.over_cps > 0 {
                // w262: an agent read a stricter maxCps as making it worse.
                result["note"] = json!(format!(
                    "{} cue(s) read faster than {} characters a second (fastest {}): the speech there is that fast, and those cues already stay up into the pause after them. Only shorter text (rewording) meets it.",
                    report.over_cps, rules.clone().sane().max_cps, report.max_cps
                ));
            }
            result["report"] = json!(report);
            if args["returnCues"] == true {
                result["delivered"] = json!(out);
            }
            text
        }
        None => child.captions(layer, format)?,
    };
    // Written where the person finds their exports, under the name asked.
    if let Some(asked) = args["path"].as_str().filter(|s| !s.trim().is_empty()) {
        std::fs::create_dir_all(folder)?;
        let extension = if format == "vtt" { "vtt" } else { "srt" };
        let replace = args["replace"] == true;
        let stem = std::path::Path::new(asked.trim())
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let stem = stem
            .strip_suffix(&format!(".{extension}"))
            .map(str::to_owned)
            .unwrap_or(stem);
        let name = export_file_name(folder, &stem, extension, replace);
        let path = folder.join(&name);
        write_text(&path, &text, replace)?;
        result["path"] = json!(path);
        if name != format!("{}.{extension}", stem.trim()) {
            result["note"] = json!(format!("“{}.{extension}” is already in the export folder: written as “{name}” (replace: true replaces it).", stem.trim()));
        }
    }
    result["text"] = json!(text);
    Ok(result)
}
/// A captions layer's cues re-cut to `rules`, and the file text in
/// composition seconds (clipped to the layer's span).
pub fn delivered(
    layer: &Value,
    format: &str,
    rules: &pm_captions::deliver::Rules,
) -> (Vec<pm_captions::CaptionCue>, pm_captions::deliver::Report, String) {
    let mut n = 0;
    let cues = pm_captions::normalize_cues(&layer["d"]["cues"], &mut || {
        n += 1;
        format!("c{n}")
    });
    let (out, report) = pm_captions::deliver::deliver(&cues, rules);
    let from = layer["from"].as_f64().unwrap_or(0.);
    let to = from + layer["dur"].as_f64().unwrap_or(f64::INFINITY);
    let options = pm_captions::WriteOptions {
        offset: from,
        from: Some(from),
        to: Some(to),
        rebase: 0.,
        language: layer["d"]["language"].as_str().map(str::to_owned),
    };
    let kind = if format == "vtt" { pm_captions::CaptionFormat::Vtt } else { pm_captions::CaptionFormat::Srt };
    let text = pm_captions::format_captions(kind, &out, &options);
    (out, report, text)
}
fn round(n: f64) -> f64 {
    (n * 1000.).round() / 1000.
}
fn stamp(n: f64, separator: char) -> String {
    let ms = (n * 1000.).round().max(0.) as u64;
    format!(
        "{:02}:{:02}:{:02}{}{:03}",
        ms / 3600000,
        ms / 60000 % 60,
        ms / 1000 % 60,
        separator,
        ms % 1000
    )
}
/// Normalise the tagged caption text/times, sort/de-overlap, then clip to the
/// visible layer interval. IDs/styles/words do not affect exported text.
pub fn text(layer: &Value, format: &str) -> Result<String> {
    let mut cues = vec![];
    let spaces = regex::Regex::new(r"[\t ]+").unwrap();
    for cue in layer["d"]["cues"].as_array().into_iter().flatten() {
        let finite = |v: Option<&Value>| -> Option<f64> {
            let v = v?;
            if v.as_str()
                .is_some_and(|s| pm_model::json::js_trim(s).is_empty())
            {
                return None;
            }
            let n = match v {
                Value::Null => 0.,
                Value::Bool(b) => {
                    if *b {
                        1.
                    } else {
                        0.
                    }
                }
                Value::Number(n) => n.as_f64()?,
                _ => pm_model::json::string_to_number(
                    &model(v).to_js_string().to_string_lossy(),
                ),
            };
            n.is_finite().then_some(n)
        };
        let (Some(mut start), Some(mut end)) = (finite(cue.get("start")), finite(cue.get("end")))
        else {
            continue;
        };
        if end < start {
            std::mem::swap(&mut start, &mut end)
        }
        start = start.max(0.);
        end = end.max(0.);
        if end - start < 0.04 - 1e-6 {
            continue;
        }
        let raw = cue
            .get("text")
            .filter(|v| !v.is_null())
            .map(|v| model(v).to_js_string().to_string_lossy())
            .unwrap_or_default()
            .replace("\r\n", "\n")
            .replace('\r', "\n");
        let text = raw
            .lines()
            .map(|s| pm_model::json::js_trim(&spaces.replace_all(s, " ")).to_owned())
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("\n");
        if !text.is_empty() {
            cues.push(((start * 1e6).round() / 1e6, (end * 1e6).round() / 1e6, text));
        }
    }
    cues.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut normal: Vec<(f64, f64, String)> = vec![];
    for cue in cues {
        if let Some(prev) = normal.last_mut()
            && cue.0 < prev.1 - 1e-6
        {
            if cue.0 - prev.0 < 0.04 {
                prev.2.push('\n');
                prev.2.push_str(&cue.2);
                prev.1 = prev.1.max(cue.1);
                continue;
            } else {
                prev.1 = cue.0;
            }
        }
        normal.push(cue);
    }
    let from = layer["from"].as_f64().unwrap_or(0.);
    let to = from + layer["dur"].as_f64().unwrap_or(0.);
    let mut blocks = vec![];
    for (start, end, text) in normal {
        let start = (start + from).max(from);
        let end = (end + from).min(to);
        if end - start < 0.02 {
            continue;
        }
        let start = round(start);
        let end = round(end).max(start + 0.001);
        let text = if format == "vtt" {
            text.replace('&', "&amp;")
                .replace('<', "&lt;")
                .replace('>', "&gt;")
        } else {
            text
        };
        let separator = if format == "vtt" { '.' } else { ',' };
        let prefix = if format == "vtt" {
            String::new()
        } else {
            format!("{}\n", blocks.len() + 1)
        };
        blocks.push(format!(
            "{prefix}{} --> {}\n{text}\n",
            stamp(start, separator),
            stamp(end, separator)
        ));
    }
    if format == "vtt" {
        let language = layer["d"]["language"].as_str().filter(|s| {
            regex::Regex::new(r"^[A-Za-z]{2,3}(?:-[A-Za-z0-9]{2,8})*$")
                .unwrap()
                .is_match(s)
        });
        let header =
            language.map_or_else(|| "WEBVTT\n".into(), |l| format!("WEBVTT\nLanguage: {l}\n"));
        blocks.insert(0, header);
    }
    Ok(blocks.join("\n"))
}
