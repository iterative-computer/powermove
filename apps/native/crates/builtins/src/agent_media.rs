//! Reply file facts are presentation-only. Never put directory listings in the
//! transcript or do filesystem work on the panel's publication thread.
use crate::{LockShared, agent_host::AgentLink};
use pm_services::surfaces::agent_reply::{MediaKind, ReplyMedia, media_type, reply_targets};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

pub type Preview = dyn Fn(&Path, bool) -> Value + Send + Sync;

#[derive(Clone, Debug, Hash, Eq, PartialEq)]
struct Job {
    row: String,
    path: PathBuf,
    folder: bool,
}

#[derive(Default)]
pub(crate) struct Files {
    pub preview: Option<Arc<Preview>>,
    entries: HashMap<Job, Value>,
    pending: VecDeque<Job>,
    running: bool,
}

fn targets(row: &Value, home: &Path) -> (Vec<ReplyMedia>, Vec<PathBuf>) {
    if (row["role"] == "assistant" && row["error"] != true) || row["kind"] == "text" {
        reply_targets(row["text"].as_str().unwrap_or_default(), home)
    } else {
        Default::default()
    }
}

fn directory(path: &Path) -> Option<Value> {
    if !path.symlink_metadata().ok()?.is_dir() || path.extension().is_some_and(|e| e == "app") {
        return None;
    }
    // Only ordinary direct children. No hidden files, symlinks or recursive scans.
    let mut files = Vec::new();
    let mut more = false;
    for (i, entry) in path.read_dir().ok()?.flatten().enumerate() {
        if i == 4096 || files.len() == 100 {
            more = true;
            break;
        }
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if name.starts_with('.') || !entry.file_type().is_ok_and(|t| t.is_file()) {
            continue;
        }
        let file = entry.path();
        let Some((kind, _)) = media_type(&file) else {
            continue;
        };
        files.push(ReplyMedia {
            path: file.to_str()?.into(),
            name,
            kind,
            remote: false,
        });
    }
    files.sort_by(|a, b| a.name.cmp(&b.name));
    let children: Vec<_> = files.iter().map(record).collect();
    Some(
        json!({"kind":"folder","name":path.file_name()?.to_str()?, "path":path,
        "children":children,"more":more}),
    )
}

fn record(m: &ReplyMedia) -> Value {
    json!({"kind":m.kind_name(),"path":m.path,"name":m.name,"remote":m.remote})
}

impl Files {
    fn request(&mut self, needed: &mut HashSet<Job>, job: Job) -> Value {
        needed.insert(job.clone());
        self.entries
            .entry(job.clone())
            .or_insert_with(|| {
                self.pending.push_back(job);
                Value::Null
            })
            .clone()
    }
}

pub(crate) fn decorate(link: &Arc<AgentLink>, thread: &str, rows: &mut [Value], home: &Path) {
    let mut needed = HashSet::new();
    for row in rows {
        let (media, folders) = targets(&row["value"], home);
        if media.is_empty() && folders.is_empty() {
            continue;
        }
        let id = format!("{thread}/{}", row["id"].as_str().unwrap_or_default());
        let mut files = link.files.shared();
        let mut groups = vec![];
        let mut grouped = HashSet::new();
        for path in folders {
            let group = files.request(
                &mut needed,
                Job {
                    row: id.clone(),
                    path,
                    folder: true,
                },
            );
            if group.is_null() {
                continue;
            }
            for child in group["children"].as_array().into_iter().flatten() {
                grouped.insert(child["path"].as_str().unwrap_or_default().to_owned());
            }
            groups.push(group);
        }
        let mut cards: Vec<_> = media
            .iter()
            .filter(|m| !grouped.contains(&m.path))
            .map(record)
            .collect();
        cards.extend(groups);
        if files.preview.is_some() {
            for file in cards
                .iter_mut()
                .flat_map(|card| {
                    if card["kind"] == "folder" {
                        card["children"].as_array_mut().unwrap().as_mut_slice()
                    } else {
                        std::slice::from_mut(card)
                    }
                })
                .filter(|f| {
                    f["remote"] != true && matches!(f["kind"].as_str(), Some("video" | "image"))
                })
                .take(24)
            {
                let path = PathBuf::from(file["path"].as_str().unwrap());
                let facts = files.request(
                    &mut needed,
                    Job {
                        row: id.clone(),
                        path,
                        folder: false,
                    },
                );
                if let Some(obj) = facts.as_object() {
                    file.as_object_mut().unwrap().extend(obj.clone());
                }
            }
        }
        if !cards.is_empty() {
            row["value"]["media"] = Value::Array(cards);
        }
    }
    let mut files = link.files.shared();
    files.entries.retain(|job, _| needed.contains(job));
    files.pending.retain(|job| needed.contains(job));
    if files.running || files.pending.is_empty() {
        return;
    }
    files.running = true;
    let weak = Arc::downgrade(link);
    std::thread::spawn(move || {
        while let Some(link) = weak.upgrade() {
            let (job, preview) = {
                let mut files = link.files.shared();
                let Some(job) = files.pending.pop_front() else {
                    files.running = false;
                    return;
                };
                (job, files.preview.clone())
            };
            let value = if job.folder {
                directory(&job.path).unwrap_or_default()
            } else if let Some(preview) = preview {
                preview(
                    &job.path,
                    matches!(media_type(&job.path), Some((MediaKind::Video, _))),
                )
            } else {
                Value::Null
            };
            if !value.is_null() {
                let mut files = link.files.shared();
                if let Some(entry) = files.entries.get_mut(&job) {
                    *entry = value;
                    drop(files);
                    link.touch();
                    link.publish_now();
                }
            }
        }
    });
}

/// Authorize a displayed child only through an explicit folder in this thread.
/// A folder itself may only be revealed in Finder, never launched.
pub(crate) fn action(
    row: &Value,
    home: &Path,
    path: &str,
    reveal: bool,
    cache: &Mutex<Files>,
) -> Option<Value> {
    let (media, folders) = targets(row, home);
    if let Some(m) = media.iter().find(|m| m.path == path) {
        return Some(json!({"path":m.path,"remote":m.remote,"reveal":reveal}));
    }
    if folders.is_empty() {
        return None;
    }
    let files = cache.shared();
    for (job, group) in &files.entries {
        if !job.folder || group.is_null() || !folders.contains(&job.path) {
            continue;
        }
        if reveal && group["path"] == path {
            return Some(json!({"path":path,"folder":true,"reveal":true}));
        }
        if group["children"]
            .as_array()?
            .iter()
            .any(|child| child["path"] == path)
        {
            return Some(json!({"path":path,"remote":false,"reveal":reveal,"parent":job.path}));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        time::{Duration, Instant},
    };

    #[test]
    fn reply_folders_require_a_real_named_directory_and_grant_only_listed_media() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path();
        let folder = home.join("Social clips");
        fs::create_dir(&folder).unwrap();
        for name in ["B.mp4", "A.mp4", ".hidden.mp4", "notes.txt"] {
            fs::write(folder.join(name), []).unwrap();
        }
        fs::create_dir(folder.join("nested")).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(folder.join("A.mp4"), folder.join("alias.mp4")).unwrap();
        let link = Arc::new(AgentLink::default());
        link.files.shared().preview = Some(Arc::new(
            |_, _| json!({"thumbnail":"agent-thumb/test","width":1080,"height":1920}),
        ));
        let mut rows = [json!({"id":"history:1","value":{"role":"assistant",
            "text":"[A](~/Social%20clips/A.mp4) [B](~/Social%20clips/B.mp4) [Missing](~/Missing/)"}})];
        let update = |rows: &mut [Value]| {
            decorate(&link, "thread", rows, home);
            let deadline = Instant::now() + Duration::from_secs(5);
            while link.files.shared().running {
                assert!(Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(2));
            }
            decorate(&link, "thread", rows, home);
        };
        update(&mut rows);
        let cards = &rows[0]["value"]["media"];
        assert_eq!(cards.as_array().unwrap().len(), 2);
        assert_eq!(cards[0]["kind"], "video");
        assert_eq!(cards[1]["width"], 1080);
        rows[0]["value"]["text"] =
            "[Exports](~/Social%20clips/) [A](~/Social%20clips/A.mp4)".into();
        update(&mut rows);
        update(&mut rows);
        let row = &rows[0]["value"];
        assert_eq!(row["media"].as_array().unwrap().len(), 1);
        let group = &row["media"][0];
        assert_eq!(group["name"], "Social clips");
        assert_eq!(group["children"].as_array().unwrap().len(), 2);
        assert_eq!(group["children"][0]["name"], "A.mp4");
        assert_eq!(group["children"][1]["height"], 1920);
        let press = |p: &Path, reveal| action(row, home, p.to_str().unwrap(), reveal, &link.files);
        assert_eq!(press(&folder, true).unwrap()["folder"], true);
        assert!(press(&folder, false).is_none());
        for reveal in [false, true] {
            assert_eq!(
                press(&folder.join("B.mp4"), reveal).unwrap()["parent"],
                json!(folder)
            );
        }
        for name in ["alias.mp4", ".hidden.mp4", "nested/video.mp4", "notes.txt"] {
            assert!(press(&folder.join(name), false).is_none());
        }
    }
}
