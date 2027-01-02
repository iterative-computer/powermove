//! Settings › Transcription (S092) over the app's speech model store: every
//! catalog model with its facts, download progress and errors, the model in
//! use, the spoken language and the space models take. The app installs the
//! store once; each Settings host wakes when it changes.
use pm_agents::inference::Payer;
use pm_transcribe::store::{Store, format_bytes};
use serde_json::{Value, json};
use std::sync::{
    OnceLock,
    atomic::{AtomicU64, Ordering},
};

static STORE: OnceLock<Store> = OnceLock::new();
static REVISION: AtomicU64 = AtomicU64::new(0);
/// The saved ElevenLabs key, masked (`sk_…a1b2`), as the app last read it.
static CLOUD_KEY: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);
/// Why the key wasn't saved or removed just now, until it is.
static CLOUD_KEY_PROBLEM: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// Powermove's plan as transcription needs it: signed in, and on a paid,
/// active plan (Aerolite) whose credits Powermove Cloud spends.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Plan {
    pub signed_in: bool,
    /// `None` where only the cloud can say.
    pub aerolite: Option<bool>,
}
impl Plan {
    /// The one spent for what `payer` pays: its workspace's, or the person's
    /// own. `None`: who pays isn't known yet.
    pub fn of(self, payer: Option<&Payer>) -> Self {
        let aerolite = payer.and_then(|payer| payer.team.as_ref().map_or(self.aerolite, |team| team.pays));
        Self { aerolite, ..self }
    }
    fn paid(self) -> bool {
        self.aerolite == Some(true)
    }
    /// Whether audio may go to Powermove Cloud: never where nobody pays.
    pub fn may_send(self) -> bool {
        self.signed_in && self.aerolite != Some(false)
    }
}
static PLAN: std::sync::Mutex<Plan> = std::sync::Mutex::new(Plan {
    signed_in: false,
    aerolite: None,
});
/// The quiet note the last cloud transcription left when it fell back to
/// this Mac (offline, out of credits), until one succeeds in the cloud.
static NOTE: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// The app reports the account's plan whenever it changes.
pub fn set_plan(plan: Plan) {
    let mut current = PLAN.lock().unwrap_or_else(|e| e.into_inner());
    if *current != plan {
        *current = plan;
        drop(current);
        changed();
    }
}
/// The person's own plan. What a project spends is [`Plan::of`] its payer.
pub fn own_plan() -> Plan {
    *PLAN.lock().unwrap_or_else(|e| e.into_inner())
}
/// What the person's own workspace is called, once it is known.
static OWN: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);
pub fn set_own(name: Option<String>) {
    let mut current = OWN.lock().unwrap_or_else(|e| e.into_inner());
    if *current != name {
        *current = name;
        drop(current);
        changed();
    }
}
/// The person's own workspace, as the line that says who pays names it.
pub(crate) fn own() -> String {
    OWN.lock().unwrap_or_else(|e| e.into_inner()).clone().unwrap_or_else(|| "This workspace".into())
}
/// The transcription worker reports a fallback (or clears it).
pub fn set_note(note: Option<String>) {
    let mut current = NOTE.lock().unwrap_or_else(|e| e.into_inner());
    if *current != note {
        *current = note;
        drop(current);
        changed();
    }
}
pub fn note_now() -> Option<String> {
    NOTE.lock().unwrap_or_else(|e| e.into_inner()).clone()
}
/// Where transcription runs now: the person's choice, or, unset, Powermove
/// Cloud on Aerolite and this Mac on Free.
pub fn effective(source: pm_transcribe::store::Source, plan: Plan) -> pm_transcribe::store::Source {
    use pm_transcribe::store::Source;
    match source {
        Source::Unset if plan.paid() => Source::Powermove,
        Source::Unset => Source::Local,
        other => other,
    }
}
/// Powermove Cloud's one line, as onboarding and Settings word it.
pub const CLOUD_LINE: &str = "Most accurate. Uses your Aerolite credits.";

/// The app reports whether a cloud key is saved (masked) after reading it.
pub fn set_cloud_key(masked: Option<String>) {
    *CLOUD_KEY.lock().unwrap_or_else(|e| e.into_inner()) = masked;
    *CLOUD_KEY_PROBLEM.lock().unwrap_or_else(|e| e.into_inner()) = None;
    changed();
}
pub fn set_cloud_key_problem(why: String) {
    *CLOUD_KEY_PROBLEM.lock().unwrap_or_else(|e| e.into_inner()) = Some(why);
    changed();
}
pub fn cloud_key() -> Option<String> {
    CLOUD_KEY.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// The app's store (profile `models/transcription`), set once at launch.
pub fn install(store: Store) {
    let _ = STORE.set(store);
    changed();
}
pub fn store() -> Option<&'static Store> {
    STORE.get()
}
/// Moves an existing profile to the model that replaces its own, once
/// where it transcribes is known: the person's Cloud | Local choice, or,
/// unset, the plan once the account has been read (`plan_known`).
pub fn migrate(plan_known: bool) {
    use pm_transcribe::store::Source;
    let Some(store) = store() else {
        return;
    };
    let source = store.source();
    if source != Source::Unset || plan_known {
        // By their own plan: a team's is only for its projects.
        store.migrate(effective(source, own_plan()) == Source::Local);
    }
}
/// The store's change callback: every Settings host publishes again.
pub fn changed() {
    REVISION.fetch_add(1, Ordering::AcqRel);
    crate::wakers::wake_all();
}
pub(crate) fn revision() -> u64 {
    REVISION.load(Ordering::Acquire)
}

/// A language tag's English name (the catalog's codes; others as given).
pub fn language_name(code: &str) -> String {
    const NAMES: &[(&str, &str)] = &[
        ("af", "Afrikaans"),
        ("am", "Amharic"),
        ("ar", "Arabic"),
        ("as", "Assamese"),
        ("az", "Azerbaijani"),
        ("ba", "Bashkir"),
        ("be", "Belarusian"),
        ("bg", "Bulgarian"),
        ("bn", "Bangla"),
        ("bo", "Tibetan"),
        ("br", "Breton"),
        ("bs", "Bosnian"),
        ("ca", "Catalan"),
        ("cs", "Czech"),
        ("cy", "Welsh"),
        ("da", "Danish"),
        ("de", "German"),
        ("el", "Greek"),
        ("en", "English"),
        ("es", "Spanish"),
        ("et", "Estonian"),
        ("eu", "Basque"),
        ("fa", "Persian"),
        ("fi", "Finnish"),
        ("fo", "Faroese"),
        ("fr", "French"),
        ("gl", "Galician"),
        ("gu", "Gujarati"),
        ("ha", "Hausa"),
        ("haw", "Hawaiian"),
        ("he", "Hebrew"),
        ("hi", "Hindi"),
        ("hr", "Croatian"),
        ("ht", "Haitian Creole"),
        ("hu", "Hungarian"),
        ("hy", "Armenian"),
        ("id", "Indonesian"),
        ("is", "Icelandic"),
        ("it", "Italian"),
        ("ja", "Japanese"),
        ("jw", "Javanese"),
        ("ka", "Georgian"),
        ("kk", "Kazakh"),
        ("km", "Khmer"),
        ("kn", "Kannada"),
        ("ko", "Korean"),
        ("la", "Latin"),
        ("lb", "Luxembourgish"),
        ("ln", "Lingala"),
        ("lo", "Lao"),
        ("lt", "Lithuanian"),
        ("lv", "Latvian"),
        ("mg", "Malagasy"),
        ("mi", "Māori"),
        ("mk", "Macedonian"),
        ("ml", "Malayalam"),
        ("mn", "Mongolian"),
        ("mr", "Marathi"),
        ("ms", "Malay"),
        ("mt", "Maltese"),
        ("my", "Burmese"),
        ("nb", "Norwegian Bokmål"),
        ("ne", "Nepali"),
        ("nl", "Dutch"),
        ("nn", "Norwegian Nynorsk"),
        ("no", "Norwegian"),
        ("oc", "Occitan"),
        ("pa", "Punjabi"),
        ("pl", "Polish"),
        ("ps", "Pashto"),
        ("pt", "Portuguese"),
        ("ro", "Romanian"),
        ("ru", "Russian"),
        ("sa", "Sanskrit"),
        ("sd", "Sindhi"),
        ("si", "Sinhala"),
        ("sk", "Slovak"),
        ("sl", "Slovenian"),
        ("sn", "Shona"),
        ("so", "Somali"),
        ("sq", "Albanian"),
        ("sr", "Serbian"),
        ("su", "Sundanese"),
        ("sv", "Swedish"),
        ("sw", "Swahili"),
        ("ta", "Tamil"),
        ("te", "Telugu"),
        ("tg", "Tajik"),
        ("th", "Thai"),
        ("tk", "Turkmen"),
        ("tl", "Filipino"),
        ("tr", "Turkish"),
        ("tt", "Tatar"),
        ("uk", "Ukrainian"),
        ("ur", "Urdu"),
        ("uz", "Uzbek"),
        ("vi", "Vietnamese"),
        ("yi", "Yiddish"),
        ("yo", "Yoruba"),
        ("zh", "Chinese"),
    ];
    NAMES
        .iter()
        .find(|(c, _)| *c == code)
        .map_or_else(|| code.to_owned(), |(_, n)| (*n).to_owned())
}
/// "English only", or how many languages a model transcribes.
fn reach(model: &Value) -> String {
    if model["languages"] == "en" {
        return "English only".into();
    }
    match model["languageCodes"].as_array().map_or(0, Vec::len) {
        n if n > 1 => format!("{n} languages"),
        _ => "Many languages".into(),
    }
}
/// The facts line: size, languages, and the timings a model gives when they
/// are less than each word's (`timing`: `segment` for phrases, `none`).
pub fn facts(model: &Value) -> String {
    let mut parts = vec![
        format_bytes(model["size"].as_u64().unwrap_or(0)),
        reach(model),
    ];
    match model["timing"].as_str() {
        Some("segment") => parts.push("Phrase timings".into()),
        _ if model["wordTimestamps"] != true => parts.push("Text only, no timings".into()),
        _ => {}
    }
    parts.join(" · ")
}
/// The Settings rows for each catalog model (`SpeechModel`), downloaded first.
pub(crate) fn models(status: &Value) -> Vec<Value> {
    let active = status["activeModelId"].as_str();
    let mut rows: Vec<(bool, Value)> = status["models"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|m| {
            let state = match m["state"].as_str() {
                Some("ready") => "installed",
                Some("downloading") => "downloading",
                Some("error") => "error",
                _ => "available",
            };
            let mut detail = facts(m);
            if state == "downloading" || m["downloadedBytes"].as_u64().is_some_and(|b| b > 0) {
                detail = format!(
                    "{} of {}",
                    format_bytes(m["downloadedBytes"].as_u64().unwrap_or(0)),
                    format_bytes(m["size"].as_u64().unwrap_or(0))
                );
            }
            let aligner = m["role"] == "aligner";
            let subject = m["role"] == "subject";
            if (aligner || subject) && state != "downloading" {
                let does = if aligner { "Times every model’s words to the sound" } else { "Finds what Cut Out Subject keeps" };
                detail = format!("{} · {does}", format_bytes(m["size"].as_u64().unwrap_or(0)));
            }
            // Neither is chosen: the aligner works for every model once it is here.
            let mut row = json!({"id":m["id"],"name":m["name"],"size":detail,"state":state,
                "inUse": (active.is_some() && m["id"].as_str() == active) || ((aligner || subject) && state == "installed"),
                "recommended": m["recommended"] == true || aligner});
            if subject {
                // Wherever transcription runs.
                row["always"] = json!(true);
            }
            if let Some(p) = m["progress"].as_f64() {
                row["progress"] = json!(p);
            }
            // Another app has it: Download clones that copy instead.
            if state == "available"
                && let Some(app) = m["foundIn"].as_str()
            {
                row["foundIn"] = json!(app);
                row["size"] = json!(format!("{detail} · Already in {app}"));
            }
            if state == "error" {
                row["error"] = json!(
                    m["error"]
                        .as_str()
                        .unwrap_or("The download failed. Try again.")
                );
            }
            (state == "installed", row)
        })
        .collect();
    rows.sort_by_key(|(installed, _)| !installed);
    rows.into_iter().map(|(_, r)| r).collect()
}
/// The Models group's quiet line while a profile moves to the model that
/// replaces its own ([`Store::migrate`]) and it is downloading: the model in
/// use stays until then. Never a prompt.
pub(crate) fn note(status: &Value) -> Option<String> {
    let to = status["migratingTo"].as_str()?;
    let models = status["models"].as_array()?;
    let name = |id: &str| models.iter().find(|m| m["id"] == id)?["name"].as_str();
    let target = models.iter().find(|m| m["id"] == to)?;
    if target["state"] != "downloading" {
        return None;
    }
    let to = target["name"].as_str()?;
    Some(match status["activeModelId"].as_str().and_then(name) {
        Some(now) => format!("Switching to {to} once it’s downloaded. {now} transcribes until then."),
        None => format!("Switching to {to} once it’s downloaded."),
    })
}
/// Spoken Language and Downloaded Models rows (generic Settings rows), for the
/// project `payer` pays for.
pub(crate) fn rows(status: &Value, payer: &Payer) -> Vec<Value> {
    let models = status["models"].as_array().cloned().unwrap_or_default();
    let active = models
        .iter()
        .find(|m| m["id"].as_str().is_some() && m["id"] == status["activeModelId"]);
    let cloud = status["cloud"] == true;
    let plan = own_plan().of(Some(payer));
    let source = effective(source_of(status), plan);
    let in_cloud = source != pm_transcribe::store::Source::Local;
    let language = status["language"].as_str().unwrap_or("auto");
    let mut codes: Vec<String> = active
        .and_then(|m| m["languageCodes"].as_array())
        .map(|c| {
            c.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    codes.sort_by_key(|c| language_name(c));
    let mut options = vec![json!({"v":"auto","label":"Detect Automatically"})];
    options.extend(
        codes
            .iter()
            .map(|c| json!({"v":c,"label":language_name(c)})),
    );
    if language != "auto" && !codes.iter().any(|c| c == language) {
        options.push(json!({"v":language,"label":language_name(language)}));
    }
    let detail = match active {
        Some(m) if m["detectsLanguage"] == false && m["languages"] != "en" => format!(
            "{} can’t detect the language, so it hears English until you choose another.",
            m["name"].as_str().unwrap_or("This model")
        ),
        _ => "Detected automatically. Choose one to label transcripts for captions and subtitles."
            .into(),
    };
    let storage = status["storageBytes"].as_u64().unwrap_or(0);
    // With no model (and the cloud off) nothing runs: the row says so and
    // points at the models.
    let installed = active.is_some() || in_cloud;
    let computer = if cfg!(target_os = "macos") { "Mac" } else { "computer" };
    let local_detail = format!("Transcription runs on this {computer} and your audio is never uploaded.");
    let on_import = json!({"id":"speech.onImport","section":"transcription","group":"Import",
    "label":"Transcribe Speech on Import","control":"switch",
    "value": installed && status["transcribeOnImport"] != false,
    "disabled": !installed,
    "detail": if installed && cfg!(target_os = "linux") {
        "Clips with speech are transcribed in the background as you import them. Transcription waits while you play or export."
    } else if installed {
        "Clips with speech are transcribed in the background as you import them, so captions and your agent start at once. It waits while you play or export."
    } else {
        "Download a model below to transcribe clips with speech as you import them."
    }});
    // Cloud | Local leads: it decides what the rest of the page is for.
    source_rows(status, plan, &payer.team.as_ref().map_or_else(own, |team| team.name.clone()))
        .into_iter()
        .chain([
        on_import,
        json!({"id":"speech.language","section":"transcription","group":"Language",
            "label":"Spoken Language","control":"choice","value":language,"options":options,
            "detail":detail,"disabled":!in_cloud && (active.is_none() || active.is_some_and(|m| m["languages"] == "en"))}),
        json!({"id":"speech.storage","section":"transcription","group":"Storage",
            "label":"Downloaded Models","control":"status",
            "value": if storage > 0 { format!("{} in Powermove’s data folder.", format_bytes(storage)) } else { format!("No models on this {computer} yet.") },
            "detail": if cloud {
                "Your own ElevenLabs key is on: audio goes to ElevenLabs instead of these models."
            } else if in_cloud {
                "Cloud is on: audio goes to Powermove Cloud instead of these models."
            } else {
                &local_detail
            }}),
        ])
        .chain(cloud_rows(cloud))
        .collect()
}
/// The source the store has (`status.source`).
fn source_of(status: &Value) -> pm_transcribe::store::Source {
    use pm_transcribe::store::Source;
    match status["source"].as_str() {
        Some("powermove") => Source::Powermove,
        Some("local") => Source::Local,
        Some("elevenlabs-scribe-v3") => Source::Byo,
        _ if status["cloud"] == true => Source::Byo,
        _ => Source::Unset,
    }
}
/// Whether the Models list is the one in use (Local): greyed out otherwise.
pub(crate) fn local_in_use(status: &Value, payer: &Payer) -> bool {
    effective(source_of(status), own_plan().of(Some(payer))) == pm_transcribe::store::Source::Local
}
/// Cloud | Local, then Powermove Cloud's row: Recommended, its line, and
/// `payer`, the workspace that pays for it, or
/// Buy Aerolite on Free (Checkout, as Settings › Account's).
fn source_rows(status: &Value, plan: Plan, payer: &str) -> Vec<Value> {
    let segment = source_of(status).segment(plan.paid());
    // A fallback's quiet note stays in view; otherwise the line is for
    // VoiceOver.
    let note = note_now();
    let line = if plan.paid() { "Most accurate. Uses the workspace’s credits." } else { CLOUD_LINE };
    let detail = match (&note, segment) {
        (Some(note), _) => note.clone(),
        (None, "cloud") => line.to_owned(),
        (None, _) => "Runs on this Mac. Your audio is never uploaded.".to_owned(),
    };
    let mut choice = json!({"id":"speech.source","section":"transcription","group":"Source",
        "label":"Transcribe With","control":"choice","value":segment,
        "options":[{"v":"cloud","label":"Cloud"},{"v":"local","label":"Local"}],"detail":detail});
    if note.is_some() {
        choice["reading"] = json!(true);
    }
    let name = format!("{} · Recommended", pm_transcribe::cloud::POWERMOVE_NAME);
    let offer = if plan.paid() {
        json!({"id":"speech.powermove","section":"transcription","group":"Source",
            "label":name,"control":"status","value":format!("{payer} pays"),
            "detail":line,"reading":true})
    } else {
        json!({"id":"speech.powermove","section":"transcription","group":"Source",
            "label":name,"control":"action","action":"speech.buy","actionLabel":"Buy Aerolite",
            "detail":line,"reading":true})
    };
    vec![choice, offer]
}
/// Advanced: the person's own ElevenLabs key, and the switch that uses it
/// (off until turned on, and only with a key).
fn cloud_rows(on: bool) -> Vec<Value> {
    let key = cloud_key();
    let switch = json!({"id":"speech.cloud","section":"transcription","group":"Advanced",
        "label":"Use Your Own ElevenLabs Key","control":"switch","value": on && key.is_some(),
        "disabled": key.is_none() && !on,
        "detail": format!("Sends the audio of every transcription, including clips transcribed on import, to {} with your key instead of Powermove Cloud. It keeps every um and restart.", pm_transcribe::cloud::SCRIBE_NAME)});
    let problem = CLOUD_KEY_PROBLEM.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let key_row = match key {
        Some(masked) => json!({"id":"speech.cloudKey","section":"transcription","group":"Advanced",
            "label":"ElevenLabs API Key","control":"action","action":"speech.cloud.key.remove",
            "actionLabel":"Remove","target":masked,
            "detail":format!("{masked} · {} Billed to your ElevenLabs account.",
                problem.as_deref().unwrap_or("Saved in your Keychain."))}),
        None => json!({"id":"speech.cloudKey","section":"transcription","group":"Advanced",
            "label":"ElevenLabs API Key","control":"action","action":"speech.cloud.key",
            "actionLabel":"Add Key…",
            "detail":format!("{} Cloud transcription uses your own ElevenLabs account.",
                problem.as_deref().unwrap_or("Not added."))}),
    };
    vec![switch, key_row]
}
/// The store's status, or `None` before the app installs it.
pub(crate) fn status() -> Option<Value> {
    store().map(Store::status)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pm_agents::inference::Team;
    #[test]
    fn rows_name_facts_progress_and_the_model_in_use() {
        let status = json!({"activeModelId":"a","language":"auto","storageBytes":731_000_000u64,"models":[
            {"id":"b","name":"B","size":218_000_000u64,"languages":"multi","languageCodes":["en","de"],"wordTimestamps":false,"state":"downloading","progress":0.5,"downloadedBytes":109_000_000u64},
            {"id":"a","name":"A","size":731_000_000u64,"languages":"en","languageCodes":["en"],"wordTimestamps":true,"state":"ready","detectsLanguage":false},
            {"id":"c","name":"C","size":1_770_000_000u64,"languages":"multi","languageCodes":["en"],"wordTimestamps":false,"state":"error","error":"Network down"}
        ]});
        let rows = models(&status);
        assert_eq!(rows[0]["id"], "a");
        assert_eq!(rows[0]["state"], "installed");
        assert_eq!(rows[0]["inUse"], true);
        assert_eq!(rows[0]["size"], "731 MB · English only");
        assert_eq!(rows[1]["size"], "109 MB of 218 MB");
        assert_eq!(rows[1]["progress"], 0.5);
        assert_eq!(rows[2]["error"], "Network down");
        // A model another app has says so, and only while it is available.
        let found = json!({"models":[
            {"id":"d","name":"D","size":731_000_000u64,"languages":"en","state":"absent","foundIn":"Handy","wordTimestamps":true},
            {"id":"e","name":"E","size":731_000_000u64,"languages":"en","state":"error","error":"x","foundIn":"Hex","wordTimestamps":true}
        ]});
        let found = models(&found);
        assert_eq!(found[0]["foundIn"], "Handy");
        assert_eq!(found[0]["size"], "731 MB · English only · Already in Handy");
        assert!(found[1]["foundIn"].is_null());
        assert_eq!(
            facts(&status["models"][2]),
            "1.8 GB · Many languages · Text only, no timings"
        );
        let phrases = json!({"size":831_000_000u64,"languages":"multi","languageCodes":["en","de"],
            "wordTimestamps":false,"timing":"segment"});
        assert_eq!(facts(&phrases), "831 MB · 2 languages · Phrase timings");
        let settings = rows_of(&status);
        // Transcribe Speech on Import: on by default once a model is in use.
        assert_eq!(settings[0]["id"], "speech.onImport");
        assert_eq!(settings[0]["control"], "switch");
        assert_eq!(settings[0]["value"], true);
        assert_eq!(settings[0]["disabled"], false);
        assert_eq!(settings[1]["disabled"], true);
        assert_eq!(settings[2]["value"], "731 MB in Powermove’s data folder.");
        let mut off = status.clone();
        off["transcribeOnImport"] = json!(false);
        assert_eq!(rows_of(&off)[0]["value"], false);
        // With no model nothing runs, and the row says so.
        let none = json!({"activeModelId":null,"language":"auto","models":[]});
        let row = &rows_of(&none)[0];
        assert_eq!(
            (row["value"].clone(), row["disabled"].clone()),
            (json!(false), json!(true))
        );
        assert!(
            row["detail"]
                .as_str()
                .unwrap()
                .starts_with("Download a model")
        );
    }
    /// The page's rows after Cloud | Local and Powermove Cloud's.
    fn rows_of(status: &Value) -> Vec<Value> {
        let rows = rows(status, &Payer::default());
        assert_eq!((rows[0]["id"].as_str(), rows[1]["id"].as_str()), (Some("speech.source"), Some("speech.powermove")));
        rows[2..].to_vec()
    }
    #[test]
    fn the_aligner_row_has_nothing_to_choose_and_the_cloud_is_off_and_labelled() {
        let status = json!({"activeModelId":"a","language":"auto","storageBytes":1u64,"cloud":false,"models":[
            {"id":"a","name":"A","size":731_000_000u64,"languages":"en","languageCodes":["en"],"wordTimestamps":true,"state":"ready"},
            {"id":"w","name":"Word Timing Aligner","size":377_607_901u64,"languages":"en","wordTimestamps":true,"state":"ready","role":"aligner"},
            {"id":"s","name":"Subject Finder","size":444_473_596u64,"languages":"multi","wordTimestamps":false,"state":"ready","role":"subject"}
        ]});
        let rows = models(&status);
        let subject = rows.iter().find(|r| r["id"] == "s").unwrap();
        assert_eq!((&subject["inUse"], &subject["always"]), (&json!(true), &json!(true)));
        assert_eq!(subject["size"], "444 MB · Finds what Cut Out Subject keeps");
        let aligner = rows.iter().find(|r| r["id"] == "w").unwrap();
        assert_eq!(aligner["inUse"], true, "no Use button: it serves every model");
        assert_eq!(aligner["size"], "378 MB · Times every model’s words to the sound");
        set_cloud_key(None);
        let settings = rows_of(&status);
        let cloud = settings.iter().find(|r| r["id"] == "speech.cloud").unwrap();
        assert_eq!((cloud["value"].clone(), cloud["disabled"].clone()), (json!(false), json!(true)));
        assert!(cloud["detail"].as_str().unwrap().contains("Sends the audio"));
        let key = settings.iter().find(|r| r["id"] == "speech.cloudKey").unwrap();
        assert_eq!(key["action"], "speech.cloud.key");
        set_cloud_key(Some("sk_…a1b2".into()));
        let mut on = status.clone();
        on["cloud"] = json!(true);
        let settings = rows_of(&on);
        let cloud = settings.iter().find(|r| r["id"] == "speech.cloud").unwrap();
        assert_eq!(cloud["value"], true);
        let storage = settings.iter().find(|r| r["id"] == "speech.storage").unwrap();
        assert!(storage["detail"].as_str().unwrap().contains("audio goes to ElevenLabs"));
        let key = settings.iter().find(|r| r["id"] == "speech.cloudKey").unwrap();
        assert_eq!(key["action"], "speech.cloud.key.remove");
        set_cloud_key(None);
    }
    /// The quiet line names the model a migration is downloading and the
    /// one in use until it lands; nothing otherwise.
    #[test]
    fn a_migration_is_named_only_while_it_downloads() {
        let models = |state: &str| json!([
            {"id":"cohere-transcribe-2.0-nano","name":"Cohere Transcribe 2 Nano","state":state},
            {"id":"parakeet-ultra","name":"Parakeet Ultra","state":"ready"}
        ]);
        let status = |state: &str, active: Value, to: Value| {
            json!({"activeModelId":active,"migratingTo":to,"models":models(state)})
        };
        let nano = json!("cohere-transcribe-2.0-nano");
        assert_eq!(
            note(&status("downloading", json!("parakeet-ultra"), nano.clone())).as_deref(),
            Some("Switching to Cohere Transcribe 2 Nano once it’s downloaded. Parakeet Ultra transcribes until then.")
        );
        assert_eq!(
            note(&status("downloading", Value::Null, nano.clone())).as_deref(),
            Some("Switching to Cohere Transcribe 2 Nano once it’s downloaded.")
        );
        for state in ["absent", "error", "ready"] {
            assert_eq!(note(&status(state, json!("parakeet-ultra"), nano.clone())), None);
        }
        assert_eq!(note(&status("downloading", json!("parakeet-ultra"), Value::Null)), None);
    }
    /// Cloud | Local follows the plan until the person picks; Powermove
    /// Cloud's row offers Buy Aerolite on Free and says who pays on
    /// Aerolite.
    #[test]
    fn cloud_or_local_follows_the_plan_until_picked() {
        use pm_transcribe::store::Source;
        let free = Plan { signed_in: true, aerolite: Some(false) };
        let aerolite = Plan { signed_in: true, aerolite: Some(true) };
        assert_eq!(effective(Source::Unset, free), Source::Local);
        assert_eq!(effective(Source::Unset, aerolite), Source::Powermove);
        assert_eq!(effective(Source::Local, aerolite), Source::Local);
        assert_eq!(effective(Source::Powermove, free), Source::Powermove);
        assert_eq!(effective(Source::Byo, free), Source::Byo);
        let unset = json!({"source":null});
        let rows = source_rows(&unset, free, "Ana’s Workspace");
        assert_eq!(rows[0]["id"], "speech.source");
        assert_eq!(rows[0]["value"], "local");
        assert_eq!(rows[0]["options"], json!([{"v":"cloud","label":"Cloud"},{"v":"local","label":"Local"}]));
        assert_eq!(rows[1]["label"], "Powermove Cloud · Recommended");
        assert_eq!(rows[1]["detail"], CLOUD_LINE);
        assert_eq!((rows[1]["action"].clone(), rows[1]["actionLabel"].clone()), (json!("speech.buy"), json!("Buy Aerolite")));
        let rows = source_rows(&unset, aerolite, "Ana’s Workspace");
        assert_eq!(rows[0]["value"], "cloud");
        assert_eq!(rows[0]["detail"], "Most accurate. Uses the workspace’s credits.");
        assert_eq!((rows[1]["control"].clone(), rows[1]["value"].clone()), (json!("status"), json!("Ana’s Workspace pays")));
        let local = json!({"source":"local"});
        assert_eq!(source_rows(&local, aerolite, "Ana’s Workspace")[0]["value"], "local");
        // A shared project's workspace pays, said in the same words.
        let rows = source_rows(&unset, aerolite, "Harbour Films");
        assert_eq!(rows[0]["value"], "cloud");
        assert_eq!(rows[1]["value"], "Harbour Films pays");
        assert_eq!(rows[1]["detail"], "Most accurate. Uses the workspace’s credits.");
        // Another's plan is only for its projects, and nobody's audio is sent
        // where nobody pays.
        let of = |pays| Payer { team: Some(Team { id: "w".into(), name: "Harbour".into(), owner: false, pays }), ..Payer::default() };
        let (mine, harbour) = (Payer::default(), of(Some(true)));
        assert_eq!(effective(Source::Unset, free.of(Some(&harbour))), Source::Powermove);
        assert_eq!(effective(Source::Unset, free.of(Some(&mine))), Source::Local);
        assert!(free.of(Some(&harbour)).may_send() && !free.of(Some(&mine)).may_send());
        assert!(!aerolite.of(Some(&of(Some(false)))).may_send(), "their own plan isn't for it");
        for unknown in [Some(&of(None)), None] {
            assert_eq!(effective(Source::Unset, aerolite.of(unknown)), Source::Local);
            assert!(aerolite.of(unknown).may_send(), "asked for: the cloud says who pays");
        }
        // The person's own key counts as Cloud.
        assert_eq!(source_rows(&json!({"source":"elevenlabs-scribe-v3","cloud":true}), free, "Ana’s Workspace")[0]["value"], "cloud");
        assert_eq!(source_of(&json!({"source":"powermove"})), Source::Powermove);
    }
    #[test]
    fn languages_read_by_name() {
        assert_eq!(language_name("de"), "German");
        assert_eq!(language_name("xx"), "xx");
    }
}
