use super::*;
use pm_transcribe::pipeline::{Segment, Word};
use std::sync::mpsc;

/// The model the fake resolves to, and what the fakes saw.
#[derive(Default)]
struct Fake {
    model: Mutex<String>,
    runs: Mutex<Vec<Request>>,
    busy: AtomicBool,
    off: AtomicBool,
    /// The project nothing can transcribe for.
    without: Mutex<Option<String>>,
    no_speech: AtomicBool,
    heard: AtomicUsize,
    /// Each run waits for a go when set (a job "running" until released),
    /// passing its gate once per block in between.
    hold: Mutex<Option<mpsc::Receiver<()>>>,
    blocks: AtomicUsize,
}
fn transcript(model: &str, words: &[(&str, f64, f64)]) -> Transcript {
    let words: Vec<Word> = words
        .iter()
        .map(|(text, start, end)| Word {
            text: (*text).into(),
            start: *start,
            end: *end,
            confidence: None,
        })
        .collect();
    Transcript {
        model_id: model.into(),
        language: Some("en".into()),
        duration: 10.,
        segments: words
            .iter()
            .map(|w| Segment {
                text: w.text.clone(),
                start: w.start,
                end: w.end,
                words: vec![w.clone()],
            })
            .collect(),
        timing: "word".into(),
        ear: None,
    }
}
fn service(fake: &Arc<Fake>) -> (tempfile::TempDir, Arc<Transcripts>) {
    let profile = tempfile::tempdir().unwrap();
    let (a, b, c, d, e) = (
        fake.clone(),
        fake.clone(),
        fake.clone(),
        fake.clone(),
        fake.clone(),
    );
    let hooks = Hooks {
        resolve: Box::new(move |_, language, _| {
            Ok((
                a.model.lock().unwrap().clone(),
                language.unwrap_or("auto").into(),
            ))
        }),
        run: Box::new(move |request, cancel, mut progress| {
            let model = b.model.lock().unwrap().clone();
            b.runs.lock().unwrap().push(request.clone());
            let hold = b.hold.lock().unwrap().take();
            if let Some(go) = hold {
                loop {
                    if let Some(gate) = &request.background {
                        (gate.0)(&cancel);
                    }
                    if cancel.load(Ordering::Acquire) {
                        return Err(Failure::Cancelled);
                    }
                    b.blocks.fetch_add(1, Ordering::AcqRel);
                    progress(0.5);
                    if go.recv_timeout(Duration::from_millis(20)).is_ok() {
                        break;
                    }
                }
            }
            progress(1.);
            Ok(transcript(
                &model,
                &[("hello", 1., 1.5), ("there", 4., 4.5), ("friend", 8., 8.5)],
            ))
        }),
        hear: Box::new(move |_| {
            c.heard.fetch_add(1, Ordering::AcqRel);
            Ok(Some(if c.no_speech.load(Ordering::Acquire) {
                Verdict::NoSpeech
            } else {
                Verdict::Speech
            }))
        }),
        busy: Box::new(move || d.busy.load(Ordering::Acquire)),
        enabled: Box::new(move |project| {
            !e.off.load(Ordering::Acquire) && e.without.lock().unwrap().as_deref() != Some(project)
        }),
        on_battery: Box::new(|| false),
    };
    *fake.model.lock().unwrap() = "parakeet".into();
    let service = Transcripts::start(profile.path(), hooks);
    (profile, service)
}
fn media(dir: &Path, name: &str, bytes: &[u8]) -> PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, bytes).unwrap();
    path
}
fn request(path: &Path) -> Request {
    Request {
        path: path.to_owned(),
        word_timestamps: true,
        ..Default::default()
    }
}
fn ask(service: &Transcripts, path: &Path) -> Transcript {
    service
        .transcribe(request(path), Arc::default(), |_| {})
        .unwrap()
}
fn settle(service: &Transcripts, asset: &str, want: Status) {
    let until = Instant::now() + Duration::from_secs(10);
    while service.status("p", asset) != Some(want) {
        assert!(
            Instant::now() < until,
            "{asset}: {:?}, wanted {want:?}",
            service.status("p", asset)
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}
/// 16 kHz mono.
fn wav(path: &Path, samples: impl Iterator<Item = f32>) {
    let data: Vec<u8> = samples
        .flat_map(|s| ((s.clamp(-1., 1.) * 32767.) as i16).to_le_bytes())
        .collect();
    let mut out = Vec::new();
    out.extend(b"RIFF");
    out.extend(&(36 + data.len() as u32).to_le_bytes());
    out.extend(b"WAVEfmt ");
    out.extend(&16u32.to_le_bytes());
    out.extend(&1u16.to_le_bytes());
    out.extend(&1u16.to_le_bytes());
    out.extend(&16_000u32.to_le_bytes());
    out.extend(&32_000u32.to_le_bytes());
    out.extend(&2u16.to_le_bytes());
    out.extend(&16u16.to_le_bytes());
    out.extend(b"data");
    out.extend(&(data.len() as u32).to_le_bytes());
    out.extend(data);
    std::fs::write(path, out).unwrap();
}
fn clip(asset: &str, kind: &str, path: &Path) -> (String, String, PathBuf) {
    (asset.into(), kind.into(), path.to_owned())
}

#[test]
fn imported_clips_queue_in_order_and_fill_the_cache() {
    let fake = Arc::new(Fake::default());
    let (profile, service) = service(&fake);
    let a = media(profile.path(), "a.mov", b"talking a");
    let b = media(profile.path(), "b.wav", b"talking b");
    let image = media(profile.path(), "c.png", b"picture");
    // Opening the project only notes what it has.
    service.observe("p", vec![clip("old", "video", &a)], |_| false);
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(service.status("p", "old"), None);
    assert!(fake.runs.lock().unwrap().is_empty());
    // An import (any route) adds clips: audio and video are queued.
    service.observe(
        "p",
        vec![
            clip("old", "video", &a),
            clip("v", "video", &a),
            clip("w", "audio", &b),
            clip("i", "image", &image),
            clip("pulled", "audio", &image),
        ],
        // Someone else's import, which came with a pull.
        |asset| asset == "pulled",
    );
    settle(&service, "w", Status::Ready);
    settle(&service, "v", Status::Ready);
    assert_eq!(service.status("p", "i"), None);
    assert_eq!(service.status("p", "pulled"), None);
    let runs = fake.runs.lock().unwrap().clone();
    // Asset "v" (a.mov) then "w" (b.wav); a whole file, as a background job.
    assert_eq!(runs.len(), 2);
    assert_eq!(runs[0].path, a);
    assert_eq!(runs[1].path, b);
    assert!(
        runs.iter()
            .all(|r| r.background.is_some() && r.start.is_none())
    );
    // An agent's call now answers from the cache, at once.
    let started = Instant::now();
    assert_eq!(ask(&service, &b).segments.len(), 3);
    assert!(started.elapsed() < Duration::from_millis(200));
    assert_eq!(fake.runs.lock().unwrap().len(), 2);
}

#[test]
fn clips_with_no_speech_are_skipped_without_a_model() {
    let fake = Arc::new(Fake::default());
    let (profile, service) = service(&fake);
    let song = media(profile.path(), "song.m4a", b"music");
    fake.no_speech.store(true, Ordering::Release);
    service.observe("p", vec![], |_| false);
    service.observe("p", vec![clip("m", "audio", &song)], |_| false);
    settle(&service, "m", Status::NoSpeech);
    assert!(fake.runs.lock().unwrap().is_empty());
    // The verdict is kept with the media's content: not heard again.
    service.observe("p", vec![], |_| false);
    service.observe("p", vec![clip("m2", "audio", &song)], |_| false);
    settle(&service, "m2", Status::NoSpeech);
    assert_eq!(fake.heard.load(Ordering::Acquire), 1);
    // An agent can still ask for it.
    assert_eq!(ask(&service, &song).model_id, "parakeet");
}

#[test]
fn the_real_voice_check_skips_silence_tones_and_files_without_audio() {
    let dir = tempfile::tempdir().unwrap();
    let silent = dir.path().join("silent.wav");
    wav(&silent, std::iter::repeat_n(0., 16_000 * 10));
    let tone = dir.path().join("tone.wav");
    wav(
        &tone,
        (0..16_000 * 10).map(|i| 0.3 * (i as f32 * 440. * std::f32::consts::TAU / 16_000.).sin()),
    );
    assert_eq!(hear(&silent).unwrap(), Some(Verdict::Silent));
    assert_eq!(hear(&tone).unwrap(), Some(Verdict::NoSpeech));
    let picture = dir.path().join("still.png");
    std::fs::write(&picture, b"not media").unwrap();
    assert!(hear(&picture).is_err() || hear(&picture).unwrap().is_none());
}

#[test]
fn the_queue_waits_while_the_viewer_plays_or_anything_exports() {
    let fake = Arc::new(Fake::default());
    let (profile, service) = service(&fake);
    let a = media(profile.path(), "a.mov", b"talking");
    fake.busy.store(true, Ordering::Release);
    service.observe("p", vec![], |_| false);
    service.observe("p", vec![clip("a", "video", &a)], |_| false);
    std::thread::sleep(Duration::from_millis(700));
    assert_eq!(service.status("p", "a"), Some(Status::Waiting));
    assert!(fake.runs.lock().unwrap().is_empty());
    // Playback stops: the clip starts; it is held between audio blocks
    // when playback starts again.
    let (go, wait) = mpsc::channel();
    *fake.hold.lock().unwrap() = Some(wait);
    fake.busy.store(false, Ordering::Release);
    let until = Instant::now() + Duration::from_secs(5);
    while fake.blocks.load(Ordering::Acquire) < 3 {
        assert!(Instant::now() < until);
        std::thread::sleep(Duration::from_millis(5));
    }
    fake.busy.store(true, Ordering::Release);
    std::thread::sleep(Duration::from_millis(150));
    let held = fake.blocks.load(Ordering::Acquire);
    std::thread::sleep(Duration::from_millis(400));
    assert_eq!(
        fake.blocks.load(Ordering::Acquire),
        held,
        "no block while busy"
    );
    assert!(matches!(
        service.status("p", "a"),
        Some(Status::Transcribing(_))
    ));
    fake.busy.store(false, Ordering::Release);
    go.send(()).unwrap();
    settle(&service, "a", Status::Ready);
    assert!(fake.blocks.load(Ordering::Acquire) > held);
}

#[test]
fn an_export_counts_as_busy() {
    // Other tests' exports may run alongside: only this one's is asserted.
    let export =
        crate::export_coordinator::AgentExport::start("Clip", "p-transcripts", 10).unwrap();
    assert!(crate::export_coordinator::exporting());
    export.finish(Ok(()));
}

#[test]
fn a_moved_or_renamed_file_keeps_its_transcript() {
    let fake = Arc::new(Fake::default());
    let (profile, service) = service(&fake);
    let a = media(profile.path(), "take.mov", b"the same bytes");
    ask(&service, &a);
    let folder = profile.path().join("moved");
    std::fs::create_dir(&folder).unwrap();
    let moved = folder.join("renamed take.mov");
    std::fs::rename(&a, &moved).unwrap();
    ask(&service, &moved);
    assert_eq!(fake.runs.lock().unwrap().len(), 1);
    // A media-cache object is its own name: wherever its project is.
    let objects = crate::media::objects_dir(profile.path());
    std::fs::create_dir_all(&objects).unwrap();
    let object = media(&objects, "0123abcd.mp4", b"embedded");
    ask(&service, &object);
    ask(&service, &object);
    assert_eq!(fake.runs.lock().unwrap().len(), 2);
}

#[test]
fn a_changed_file_a_relinked_file_or_another_model_is_transcribed_again() {
    let fake = Arc::new(Fake::default());
    let (profile, service) = service(&fake);
    let a = media(profile.path(), "take.mov", b"first cut");
    ask(&service, &a);
    // Edited in place (re-encoded, same name).
    std::fs::write(&a, b"second cut, longer").unwrap();
    ask(&service, &a);
    assert_eq!(fake.runs.lock().unwrap().len(), 2);
    // Same length, other bytes, written later: Linux marks a file's time in
    // steps of some milliseconds.
    std::thread::sleep(std::time::Duration::from_millis(20));
    std::fs::write(&a, b"third  cut, longer").unwrap();
    ask(&service, &a);
    assert_eq!(fake.runs.lock().unwrap().len(), 3);
    // Relinked to another file.
    let other = media(profile.path(), "other.mov", b"another take");
    ask(&service, &other);
    assert_eq!(fake.runs.lock().unwrap().len(), 4);
    // Another model: a new transcript, the old one kept.
    *fake.model.lock().unwrap() = "whisper".into();
    assert_eq!(ask(&service, &other).model_id, "whisper");
    assert_eq!(fake.runs.lock().unwrap().len(), 5);
    *fake.model.lock().unwrap() = "parakeet".into();
    assert_eq!(ask(&service, &other).model_id, "parakeet");
    assert_eq!(fake.runs.lock().unwrap().len(), 5);
}

#[test]
fn an_agent_asking_during_the_clips_job_waits_for_it() {
    let fake = Arc::new(Fake::default());
    let (profile, service) = service(&fake);
    let a = media(profile.path(), "a.mov", b"talking");
    let (go, wait) = mpsc::channel();
    *fake.hold.lock().unwrap() = Some(wait);
    service.observe("p", vec![], |_| false);
    service.observe("p", vec![clip("a", "video", &a)], |_| false);
    let until = Instant::now() + Duration::from_secs(5);
    while fake.blocks.load(Ordering::Acquire) == 0 {
        assert!(Instant::now() < until);
        std::thread::sleep(Duration::from_millis(5));
    }
    // Playback starts; the agent's call still gets the job going.
    fake.busy.store(true, Ordering::Release);
    let asking = {
        let (service, a) = (service.clone(), a.clone());
        std::thread::spawn(move || {
            let mut seen = vec![];
            let t = service
                .transcribe(request(&a), Arc::default(), move |p| seen.push(p))
                .unwrap();
            t.segments.len()
        })
    };
    std::thread::sleep(Duration::from_millis(200));
    let before = fake.blocks.load(Ordering::Acquire);
    std::thread::sleep(Duration::from_millis(200));
    assert!(
        fake.blocks.load(Ordering::Acquire) > before,
        "not held while asked for"
    );
    go.send(()).unwrap();
    assert_eq!(asking.join().unwrap(), 3);
    settle(&service, "a", Status::Ready);
    assert_eq!(fake.runs.lock().unwrap().len(), 1, "one job only");
}

#[test]
fn a_persons_job_of_another_clip_goes_first_and_the_queue_resumes() {
    let fake = Arc::new(Fake::default());
    let (profile, service) = service(&fake);
    let long = media(profile.path(), "rushes.mov", b"hours");
    let short = media(profile.path(), "line.wav", b"one line");
    let (go, wait) = mpsc::channel();
    *fake.hold.lock().unwrap() = Some(wait);
    service.observe("p", vec![], |_| false);
    service.observe("p", vec![clip("r", "video", &long)], |_| false);
    let until = Instant::now() + Duration::from_secs(5);
    while fake.blocks.load(Ordering::Acquire) == 0 {
        assert!(Instant::now() < until);
        std::thread::sleep(Duration::from_millis(5));
    }
    // The agent asks for another clip: the background job yields.
    assert_eq!(ask(&service, &short).segments.len(), 3);
    drop(go);
    settle(&service, "r", Status::Ready);
    let runs: Vec<PathBuf> = fake
        .runs
        .lock()
        .unwrap()
        .iter()
        .map(|r| r.path.clone())
        .collect();
    assert_eq!(runs, [long.clone(), short, long]);
}

/// The export's check of its own file waits on the worker, and the export
/// counts as busy until the check is done: a clip held on the worker would
/// never let either finish (#360).
#[test]
fn a_clip_held_by_an_export_frees_the_worker_for_the_exports_check() {
    let fake = Arc::new(Fake::default());
    let (profile, service) = service(&fake);
    let long = media(profile.path(), "voiceover.wav", b"half an hour");
    let (go, wait) = mpsc::channel();
    *fake.hold.lock().unwrap() = Some(wait);
    service.observe("p", vec![], |_| false);
    service.observe("p", vec![clip("v", "audio", &long)], |_| false);
    let until = Instant::now() + Duration::from_secs(5);
    while fake.blocks.load(Ordering::Acquire) == 0 {
        assert!(Instant::now() < until);
        std::thread::sleep(Duration::from_millis(5));
    }
    fake.busy.store(true, Ordering::Release);
    std::thread::sleep(Duration::from_millis(150));
    assert!(matches!(service.status("p", "v"), Some(Status::Transcribing(_))), "held");
    // Off the worker while the export still runs, and queued again (once,
    // however often it is asked).
    service.yield_background();
    service.yield_background();
    settle(&service, "v", Status::Waiting);
    assert_eq!(fake.runs.lock().unwrap().len(), 1);
    drop(go);
    fake.busy.store(false, Ordering::Release);
    settle(&service, "v", Status::Ready);
    assert_eq!(fake.runs.lock().unwrap().len(), 2);
}

#[test]
fn a_span_is_served_from_the_whole_clips_transcript() {
    let fake = Arc::new(Fake::default());
    let (profile, service) = service(&fake);
    let a = media(profile.path(), "a.mov", b"talking");
    ask(&service, &a);
    let span = service
        .transcribe(
            Request {
                start: Some(3.),
                end: Some(6.),
                ..request(&a)
            },
            Arc::default(),
            |_| {},
        )
        .unwrap();
    assert_eq!(fake.runs.lock().unwrap().len(), 1);
    let words: Vec<_> = span.segments.iter().map(|s| s.text.as_str()).collect();
    assert_eq!(words, ["there"]);
    assert_eq!(span.duration, 3.);
}

#[test]
fn a_span_that_is_most_of_its_file_transcribes_the_whole_of_it_once() {
    let fake = Arc::new(Fake::default());
    let (profile, service) = service(&fake);
    let a = profile.path().join("a.wav");
    wav(&a, (0..160_000).map(|i| (i as f32 * 0.05).sin() * 0.2));
    let words = |start, end| {
        let t = service.transcribe(Request { start, end, ..request(&a) }, Arc::default(), |_| {}).unwrap();
        t.segments.iter().map(|s| s.text.clone()).collect::<Vec<_>>()
    };
    assert_eq!(words(Some(3.), Some(9.)), ["there", "friend"]);
    assert_eq!(words(None, None), ["hello", "there", "friend"]);
    let runs = fake.runs.lock().unwrap().clone();
    assert_eq!(runs.len(), 1);
    assert_eq!((runs[0].start, runs[0].end), (None, None));
    // A short look at another file reads only its span.
    let b = profile.path().join("b.wav");
    wav(&b, (0..160_000).map(|i| (i as f32 * 0.07).sin() * 0.2));
    service.transcribe(Request { start: Some(1.), end: Some(3.), ..request(&b) }, Arc::default(), |_| {}).unwrap();
    assert_eq!(fake.runs.lock().unwrap()[1].start, Some(1.));
}

#[test]
fn the_queue_waits_while_a_job_in_steps_is_ahead() {
    let fake = Arc::new(Fake::default());
    let (profile, service) = service(&fake);
    let a = media(profile.path(), "a.mov", b"talking");
    let ahead = service.ahead();
    service.observe("p", vec![], |_| false);
    service.observe("p", vec![clip("v", "video", &a)], |_| false);
    std::thread::sleep(Duration::from_millis(700));
    assert_eq!(service.status("p", "v"), Some(Status::Waiting));
    drop(ahead);
    settle(&service, "v", Status::Ready);
}

#[test]
fn with_the_setting_off_nothing_runs() {
    let fake = Arc::new(Fake::default());
    let (profile, service) = service(&fake);
    let a = media(profile.path(), "a.mov", b"talking");
    fake.off.store(true, Ordering::Release);
    service.observe("p", vec![], |_| false);
    service.observe("p", vec![clip("a", "video", &a)], |_| false);
    std::thread::sleep(Duration::from_millis(700));
    assert_eq!(service.status("p", "a"), None);
    assert!(fake.runs.lock().unwrap().is_empty());
    assert_eq!(fake.heard.load(Ordering::Acquire), 0);
}

#[test]
fn a_project_nothing_can_transcribe_for_holds_up_no_other() {
    let fake = Arc::new(Fake::default());
    let (profile, service) = service(&fake);
    let (a, b) = (media(profile.path(), "a.mov", b"talking"), media(profile.path(), "b.mov", b"more"));
    fake.busy.store(true, Ordering::Release);
    for (project, asset, path) in [("mine", "a", &a), ("p", "b", &b)] {
        service.observe(project, vec![], |_| false);
        service.observe(project, vec![clip(asset, "video", path)], |_| false);
    }
    *fake.without.lock().unwrap() = Some("mine".into());
    fake.busy.store(false, Ordering::Release);
    settle(&service, "b", Status::Ready);
    assert_eq!(service.status("mine", "a"), Some(Status::Waiting));
    let runs = fake.runs.lock().unwrap();
    assert_eq!(runs.iter().map(|run| run.project.as_deref()).collect::<Vec<_>>(), [Some("p")]);
}

#[test]
fn content_names_follow_bytes_not_paths() {
    let fake = Arc::new(Fake::default());
    let (profile, service) = service(&fake);
    // A large file is sampled: its middle counts too.
    let big: Vec<u8> = (0..(20u32 << 20)).map(|i| (i % 251) as u8).collect();
    let a = media(profile.path(), "big.mov", &big);
    let first = service.content(&a).unwrap();
    let mut edited = big.clone();
    // A byte in the 17th of the 32 slices between the first and last 4 MiB.
    let middle = (20usize << 20) - 2 * (4 << 20) - (64 << 10);
    edited[(4 << 20) + middle * 16 / 31] ^= 1;
    let b = media(profile.path(), "big-edit.mov", &edited);
    // Same length, same second: only a sampled slice differs.
    let same_time = std::fs::metadata(&a).unwrap().modified().unwrap();
    std::fs::File::options()
        .write(true)
        .open(&b)
        .unwrap()
        .set_modified(same_time)
        .unwrap();
    assert_ne!(service.content(&b).unwrap(), first);
    assert!(first.starts_with("fp-"));
    assert_eq!(key("fp-x", "m/../x", "en", None), "fp-x/m_.._x.en");
}
