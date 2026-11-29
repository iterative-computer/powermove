use crate::*;
use serde_json::Value;
#[cfg(any(target_os = "macos", test))]
use serde_json::json;
use std::collections::VecDeque;
use std::io::Write as _;

pub const MAX_MESSAGE_BYTES: usize = 1024 * 1024;
pub const MAX_PENDING_BYTES: usize = 8 * 1024 * 1024;
/// Redacted Debug intentionally omits the per-generation capability.
pub struct Channel {
    token: String,
    pub generation: Generation,
    next: u64,
    ack: u64,
    bytes: usize,
    queue: VecDeque<QueuedEvent>,
}

struct QueuedEvent {
    sequence: u64,
    /// The exact compact JSON admitted by `send`: one complete JSON value that
    /// a batch can copy unchanged as an array element instead of serializing
    /// the same event again.
    encoded: Vec<u8>,
}
impl std::fmt::Debug for Channel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Channel")
            .field("generation", &self.generation)
            .finish_non_exhaustive()
    }
}
impl Channel {
    pub fn new(token: String, generation: Generation) -> Self {
        Self {
            token,
            generation,
            next: 1,
            ack: 0,
            bytes: 0,
            queue: VecDeque::new(),
        }
    }
    #[cfg(target_os = "macos")]
    pub(crate) fn base(&self) -> String {
        format!("pmcompat://host/{}/", self.token)
    }
    pub fn route(&self, raw: &str) -> Result<(String, Option<String>)> {
        if raw.len() > MAX_MESSAGE_BYTES * 3 {
            return Err(Error::InvalidRequest);
        }
        let u = url::Url::parse(raw).map_err(|_| Error::InvalidRequest)?;
        if u.scheme() != "pmcompat"
            || u.host_str() != Some("host")
            || u.port().is_some()
            || !u.username().is_empty()
            || u.password().is_some()
            || u.fragment().is_some()
        {
            return Err(Error::Forbidden);
        }
        let mut parts = u.path().split('/').skip(1);
        if parts.next() != Some(self.token.as_str()) {
            return Err(Error::Forbidden);
        }
        let route = parts.next().ok_or(Error::InvalidRequest)?.to_owned();
        if parts.next().is_some()
            || !matches!(route.as_str(), "call" | "events" | "canvas" | "font")
        {
            return Err(Error::InvalidRequest);
        }
        let pairs: Vec<_> = u.query_pairs().collect();
        if pairs.len() > 1 || pairs.first().is_some_and(|(k, _)| k != "q") {
            return Err(Error::InvalidRequest);
        }
        let payload = pairs.first().map(|(_, v)| v.to_string());
        if payload
            .as_ref()
            .is_some_and(|p| p.len() > MAX_MESSAGE_BYTES)
        {
            return Err(Error::InvalidRequest);
        }
        Ok((route, payload))
    }
    pub fn send(&mut self, generation: Generation, event: Value) -> Result<()> {
        if generation != self.generation {
            return Err(Error::StaleGeneration);
        }
        let encoded = serde_json::to_vec(&event).map_err(|_| Error::InvalidRequest)?;
        let size = encoded.len();
        if size > MAX_MESSAGE_BYTES
            || self.queue.len() >= 256
            || self.bytes + size > MAX_PENDING_BYTES
        {
            return Err(Error::Backpressure);
        }
        self.queue.push_back(QueuedEvent {
            sequence: self.next,
            encoded,
        });
        self.next += 1;
        self.bytes += size;
        Ok(())
    }
    /// A poll acknowledges the last batch only after the applier has consumed it.
    /// Duplicate polls replay the unacknowledged tail; no silent eviction. A
    /// ready batch is the response's complete JSON body.
    pub fn poll(&mut self, after: u64) -> Result<Option<Vec<u8>>> {
        if after < self.ack || after >= self.next {
            return Err(Error::InvalidRequest);
        }
        self.ack = after;
        while self
            .queue
            .front()
            .is_some_and(|event| event.sequence <= after)
        {
            self.bytes -= self.queue.pop_front().unwrap().encoded.len();
        }
        if self.queue.is_empty() {
            return Ok(None);
        }
        // Bound each response too. A slow page sees backpressure at send().
        let mut used = 0;
        let mut count = 0;
        let mut seq = after;
        for event in &self.queue {
            let size = event.encoded.len();
            if used + size > MAX_MESSAGE_BYTES && count != 0 {
                break;
            }
            used += size;
            seq = event.sequence;
            count += 1;
        }
        // Framing is at most 74 bytes: the three keys, array punctuation and
        // two 20-digit u64s. Count one comma per event after the first.
        let mut body = Vec::with_capacity(used + count - 1 + 74);
        body.extend_from_slice(b"{\"generation\":");
        write!(&mut body, "{}", self.generation).expect("writing to a Vec cannot fail");
        body.extend_from_slice(b",\"seq\":");
        write!(&mut body, "{seq}").expect("writing to a Vec cannot fail");
        body.extend_from_slice(b",\"events\":[");
        for (index, event) in self.queue.iter().take(count).enumerate() {
            if index != 0 {
                body.push(b',');
            }
            body.extend_from_slice(&event.encoded);
        }
        body.extend_from_slice(b"]}");
        Ok(Some(body))
    }
}

#[cfg(any(target_os = "macos", test))]
pub(crate) fn csp(nonce: &str, trust: &Trust) -> String {
    // Rendering assets retain the manifest's network permission. JS fetch and
    // WebSocket live in V8 and are permission-enforced by the kernel; this page
    // may connect only to its authenticated host channel and local data/blobs.
    let remote = match trust {
        Trust::Trusted => " http: https:",
        Trust::Store { .. } if trust.permits("network") => " https:",
        _ => "",
    };
    format!(
        "default-src 'none'; script-src 'nonce-{nonce}'; style-src 'unsafe-inline' data: blob:{remote}; img-src data: blob:{remote}; font-src pmcompat: data: blob:{remote}; connect-src pmcompat: data: blob:; media-src data: blob:{remote}; object-src 'none'; worker-src 'none'; frame-src 'none'; base-uri 'none'; form-action 'none'"
    )
}
#[cfg(any(target_os = "macos", test))]
static DEFAULT_NATIVE_CSS: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
    crate::native_style::stylesheet(
        &pm_design::Tokens::new(pm_design::Scheme::Light, Default::default()),
        &pm_design::Tokens::new(pm_design::Scheme::Dark, Default::default()),
    )
});

#[cfg(any(target_os = "macos", test))]
pub(crate) fn page(
    base: &str,
    nonce: &str,
    generation: Generation,
    applier: &str,
    trust: &Trust,
) -> String {
    let cfg = json!({"base":base,"generation":generation});
    let native_css = &*DEFAULT_NATIVE_CSS;
    format!(
        "<!doctype html><meta charset=\"utf-8\"><meta http-equiv=\"Content-Security-Policy\" content=\"{}\"><meta name=\"color-scheme\" content=\"dark light\"><style id=\"pm-native\">{native_css}</style><style>[data-pm-contribution]>div{{box-sizing:border-box!important;max-width:100%!important;min-width:0!important}}html:not([data-pm-modal-doc]) [data-pm-modal]{{display:none}}[data-pm-modal-doc] body{{background:transparent;padding:0 20px}}</style><script nonce=\"{}\">const PM_HOST_CONFIG={};{}</script>",
        csp(nonce, trust),
        nonce,
        cfg,
        applier
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    fn channel() -> Channel {
        Channel::new("test-capability".into(), 7)
    }
    fn polled(c: &mut Channel, after: u64) -> Option<Value> {
        c.poll(after)
            .unwrap()
            .map(|bytes| serde_json::from_slice(&bytes).unwrap())
    }
    #[test]
    fn routing_rejects_wrong_authority_and_token() {
        let c = channel();
        for u in [
            "http://host/test-capability/call?q=x",
            "pmcompat://evil/test-capability/call?q=x",
            "pmcompat://host/other/call?q=x",
            "pmcompat://user@host/test-capability/call?q=x",
            "pmcompat://host/test-capability/call?q=x&q=y",
            "pmcompat://host/test-capability/call?q=x#secret",
            "pmcompat://host/test-capability/../call?q=x",
        ] {
            assert!(c.route(u).is_err(), "{u}");
        }
    }
    #[test]
    fn query_decodes_without_double_decode() {
        assert_eq!(
            channel()
                .route("pmcompat://host/test-capability/call?q=%7B%22v%22%3A%22%2520%22%7D")
                .unwrap(),
            ("call".into(), Some("{\"v\":\"%20\"}".into()))
        );
    }
    #[test]
    fn poll_replays_until_acknowledged() {
        let mut c = channel();
        c.send(7, json!({"n":1})).unwrap();
        c.send(7, json!({"n":2})).unwrap();
        let batch = c.poll(0).unwrap().unwrap();
        assert_eq!(batch, c.poll(0).unwrap().unwrap());
        let a: Value = serde_json::from_slice(&batch).unwrap();
        assert_eq!(a["seq"], 2);
        assert_eq!(a["events"].as_array().unwrap().len(), 2);
        assert!(polled(&mut c, 2).is_none());
        assert!(c.poll(1).is_err());
        assert!(c.poll(3).is_err());
    }
    #[test]
    fn stale_generation_never_enters_queue() {
        let mut c = channel();
        assert_eq!(c.send(6, json!({})), Err(Error::StaleGeneration));
        assert!(polled(&mut c, 0).is_none());
    }
    #[test]
    fn bounded_queue_never_silently_drops() {
        let mut c = channel();
        for n in 0..256 {
            c.send(7, json!({"n":n})).unwrap()
        }
        assert_eq!(c.send(7, json!({"n":257})), Err(Error::Backpressure));
        let a = polled(&mut c, 0).unwrap();
        assert_eq!(a["events"][0]["n"], 0);
        assert_eq!(a["seq"], 256);
    }
    #[test]
    fn oversized_messages_fail_before_admission() {
        let mut c = channel();
        assert_eq!(
            c.send(7, json!("x".repeat(MAX_MESSAGE_BYTES))),
            Err(Error::Backpressure)
        );
        assert!(polled(&mut c, 0).is_none());
    }
    #[test]
    fn queued_events_reuse_their_admission_encoding() {
        let mut c = channel();
        let event = json!({
            "nested": {"text": "héllo\nworld", "numbers": [1, 2, 3]},
            "ok": true
        });
        let encoded = serde_json::to_vec(&event).unwrap();
        let expected_event = event.clone();
        c.send(7, event).unwrap();
        assert_eq!(c.queue[0].encoded.as_slice(), encoded.as_slice());

        let body = c.poll(0).unwrap().unwrap();
        let encoded = String::from_utf8(encoded).unwrap();
        let body = String::from_utf8(body).unwrap();
        assert!(body.contains(&format!("[{encoded}]")));
        let body: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(body["generation"], 7);
        assert_eq!(body["seq"], 1);
        assert_eq!(body["events"][0], expected_event);
    }
    #[test]
    fn coalesced_poll_includes_events_at_the_response_bound() {
        let mut c = channel();
        let padding = "x".repeat(MAX_MESSAGE_BYTES / 2 - 2);
        let first = json!(padding.clone());
        let second = json!(padding);
        let first_size = serde_json::to_vec(&first).unwrap().len();
        let second_size = serde_json::to_vec(&second).unwrap().len();
        assert_eq!(first_size + second_size, MAX_MESSAGE_BYTES);
        c.send(7, first).unwrap();
        c.send(7, second).unwrap();

        let batch = polled(&mut c, 0).unwrap();
        assert_eq!(batch["seq"], 2);
        assert_eq!(batch["events"].as_array().unwrap().len(), 2);
    }
    #[test]
    fn coalesced_poll_stops_at_the_response_bound() {
        let mut c = channel();
        let padding = "x".repeat(MAX_MESSAGE_BYTES / 2);
        let first = json!({"n":1,"padding":padding.clone()});
        let second = json!({"n":2,"padding":padding});
        let first_size = serde_json::to_vec(&first).unwrap().len();
        let second_size = serde_json::to_vec(&second).unwrap().len();
        assert!(first_size < MAX_MESSAGE_BYTES);
        assert!(second_size < MAX_MESSAGE_BYTES);
        assert!(first_size + second_size > MAX_MESSAGE_BYTES);
        c.send(7, first).unwrap();
        c.send(7, second).unwrap();

        let first_batch = polled(&mut c, 0).unwrap();
        assert_eq!(first_batch["seq"], 1);
        assert_eq!(first_batch["events"].as_array().unwrap().len(), 1);
        assert_eq!(first_batch["events"][0]["n"], 1);

        let second_batch = polled(&mut c, 1).unwrap();
        assert_eq!(second_batch["seq"], 2);
        assert_eq!(second_batch["events"].as_array().unwrap().len(), 1);
        assert_eq!(second_batch["events"][0]["n"], 2);
    }
    #[test]
    fn pending_byte_admission_and_release_use_encoded_lengths() {
        let payload = "x".repeat(MAX_MESSAGE_BYTES - 2);
        let encoded_len = serde_json::to_vec(&json!(payload.as_str())).unwrap().len();
        assert_eq!(encoded_len, MAX_MESSAGE_BYTES);
        assert!(encoded_len * 2 > MAX_MESSAGE_BYTES);
        let admission = MAX_PENDING_BYTES / encoded_len;
        assert!(admission < 256);

        let mut c = channel();
        for _ in 0..admission {
            c.send(7, json!(payload.clone())).unwrap();
        }
        assert_eq!(c.bytes, admission * encoded_len);
        assert_eq!(c.send(7, json!(payload.clone())), Err(Error::Backpressure));

        let first_batch = polled(&mut c, 0).unwrap();
        assert_eq!(first_batch["seq"], 1);
        assert_eq!(first_batch["events"].as_array().unwrap().len(), 1);
        let second_batch = polled(&mut c, 1).unwrap();
        assert_eq!(second_batch["seq"], 2);
        assert_eq!(c.bytes, (admission - 1) * encoded_len);

        c.send(7, json!(payload)).unwrap();
        assert_eq!(c.bytes, admission * encoded_len);
    }
    #[test]
    fn manifest_network_permission_changes_asset_csp_only() {
        let denied = Trust::Store {
            extension: "fixture".into(),
            permissions: Default::default(),
        };
        let allowed = Trust::Store {
            extension: "fixture".into(),
            permissions: ["network".into()].into(),
        };
        assert!(!csp("fixture", &denied).contains("https:"));
        let granted = csp("fixture", &allowed);
        assert!(granted.contains("img-src data: blob: https:"));
        assert!(granted.contains("connect-src pmcompat: data: blob:;"));
        assert!(!granted.contains(" http:"));
    }
    #[test]
    fn the_page_loads_engine_faces_from_its_own_channel_only() {
        let c = channel();
        assert_eq!(
            c.route("pmcompat://host/test-capability/font?q=DM%20Sans%7C400%7C0")
                .unwrap(),
            ("font".to_owned(), Some("DM Sans|400|0".to_owned()))
        );
        assert!(c.route("pmcompat://host/other/font?q=x").is_err());
        let trusted = csp("fixture", &Trust::Trusted);
        assert!(trusted.contains("font-src pmcompat: data: blob:"));
    }
    #[test]
    fn debug_redacts_capability() {
        assert!(!format!("{:?}", channel()).contains("test-capability"));
    }
    #[test]
    fn only_the_nonced_bundle_runs_and_it_connects_only_to_its_channel() {
        let h = page(
            "pmcompat://host/test/",
            "test-nonce",
            1,
            "window.bundle=true;",
            &Trust::Trusted,
        );
        let policy = csp("test-nonce", &Trust::Trusted);
        assert!(h.contains(&policy));
        assert!(policy.contains("script-src 'nonce-test-nonce';"));
        assert!(!policy.contains("unsafe-eval"));
        assert!(policy.contains("connect-src pmcompat: data: blob:;"));
        assert!(h.contains("<script nonce=\"test-nonce\">const PM_HOST_CONFIG={\"base\":\"pmcompat://host/test/\",\"generation\":1};window.bundle=true;</script>"));
    }
}
