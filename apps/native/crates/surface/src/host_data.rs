//! Concrete worker-side data service. KernelData is the application adapter to
//! pm-kernel's immutable publications/QueryMirror and nonblocking actor mailbox.
//! No document store, command executor or success-shaped backend lives here.
use crate::host_api::{
    HOST_API_VERSION, HostAck, HostOperation, HostPublication, HostRequest, Identity, KernelQueue,
    Query, validate_operation,
};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::mpsc::SyncSender;

const SAFE_INTEGER: u64 = 9_007_199_254_740_991;

#[derive(Clone, Debug, PartialEq)]
pub struct QuerySnapshot {
    pub revision: u64,
    pub value: Value,
}

pub trait KernelData {
    /// Read one immutable publication. Evaluated queries use a worker-owned
    /// QueryMirror synced to that publication; never combine revisions.
    fn query(
        &mut self,
        identity: &Identity,
        query: &Query,
        channels: Option<&[String]>,
        time: Option<f64>,
    ) -> Result<QuerySnapshot, String>;
    /// Read the current revision without materializing a full project snapshot.
    /// Defaults to querying `Query::Project` for adapters that don't override it.
    fn current_revision(&mut self, identity: &Identity) -> Result<u64, String> {
        self.query(identity, &Query::Project, None, None)
            .map(|s| s.revision)
    }
    /// Route edits/commands to KernelHandle::call/call_with, settings to
    /// state_transaction, bindings to the actor. Admit expectedRevision and
    /// writer generation atomically there, with request-ID -> txid dedupe.
    /// A multi-command Edit is one transaction, including rollback on failure.
    /// Send only the actual actor/persistence ack; never wait in this method.
    fn enqueue(&mut self, request: HostRequest, reply: SyncSender<HostAck>) -> Result<(), String>;
    /// Seal the actor writer and release its bindings. Must be retryable.
    fn retire(&mut self, identity: &Identity) -> Result<(), String>;
}

struct Subscription {
    query: Query,
    channels: Option<Vec<String>>,
    last_revision: u64,
    last_hash: (u64, u64),
    sequence: u64,
}

/// Deterministic 128-bit streaming content hash over a JSON value without cloning
/// or retaining the value tree in memory.
fn hash_json_value(value: &Value) -> (u64, u64) {
    struct Hasher {
        h1: u64,
        h2: u64,
    }
    impl Hasher {
        fn new() -> Self {
            Self {
                h1: 0xcbf29ce484222325,
                h2: 0x9e3779b97f4a7c15,
            }
        }
        #[inline]
        fn write_u64(&mut self, x: u64) {
            self.h1 = (self.h1 ^ x).wrapping_mul(0x100000001b3);
            self.h2 = (self.h2.rotate_left(27) ^ x.wrapping_mul(0xbf58476d1ce4e5b9))
                .wrapping_mul(0x94d049bb133111eb);
        }
        #[inline]
        fn write_bytes(&mut self, bytes: &[u8]) {
            self.write_u64(bytes.len() as u64);
            let mut chunks = bytes.chunks_exact(8);
            for chunk in &mut chunks {
                let mut buf = [0u8; 8];
                buf.copy_from_slice(chunk);
                self.write_u64(u64::from_le_bytes(buf));
            }
            let rem = chunks.remainder();
            if !rem.is_empty() {
                let mut buf = [0u8; 8];
                buf[..rem.len()].copy_from_slice(rem);
                self.write_u64(u64::from_le_bytes(buf));
            }
        }
        fn visit(&mut self, value: &Value) {
            match value {
                Value::Null => self.write_u64(1),
                Value::Bool(b) => self.write_u64(if *b { 2 } else { 3 }),
                Value::Number(n) => {
                    self.write_u64(4);
                    if let Some(u) = n.as_u64() {
                        self.write_u64(1);
                        self.write_u64(u);
                    } else if let Some(i) = n.as_i64() {
                        self.write_u64(2);
                        self.write_u64(i as u64);
                    } else if let Some(f) = n.as_f64() {
                        self.write_u64(3);
                        self.write_u64(f.to_bits());
                    }
                }
                Value::String(s) => {
                    self.write_u64(5);
                    self.write_bytes(s.as_bytes());
                }
                Value::Array(items) => {
                    self.write_u64(6);
                    self.write_u64(items.len() as u64);
                    for item in items {
                        self.visit(item);
                    }
                }
                Value::Object(map) => {
                    self.write_u64(7);
                    self.write_u64(map.len() as u64);
                    for (k, v) in map {
                        self.write_bytes(k.as_bytes());
                        self.visit(v);
                    }
                }
            }
        }
    }
    let mut h = Hasher::new();
    h.visit(value);
    (h.h1, h.h2)
}

/// Use behind HostRouter for bounded request/ack journaling and lost-ack fencing.
/// All methods run on the native worker; the main thread only enqueues work.
pub struct HostDataService<K> {
    identity: Identity,
    kernel: K,
    subscriptions: BTreeMap<String, Subscription>,
    used_subscriptions: BTreeSet<String>,
    retired: bool,
}
impl<K: KernelData> HostDataService<K> {
    pub fn new(identity: Identity, kernel: K) -> Result<Self, String> {
        if identity.realm.is_empty()
            || identity.project.is_empty()
            || identity.generation == 0
            || identity.generation > SAFE_INTEGER
        {
            return Err("invalid host identity".into());
        }
        Ok(Self {
            identity,
            kernel,
            subscriptions: BTreeMap::new(),
            used_subscriptions: BTreeSet::new(),
            retired: false,
        })
    }

    /// Called after a kernel/transport publication wake. Time may change at the
    /// same document revision, so value and sequence both matter. The receiver
    /// receives an initial snapshot in the subscribe ack, closing the read/subscribe gap.
    pub fn publications(&mut self) -> Result<Vec<HostPublication>, String> {
        if self.retired {
            return Err("host generation retired".into());
        }
        // Stage before updating cursors: a failed read cannot lose earlier changes.
        let mut changes = Vec::new();
        for (id, subscription) in &self.subscriptions {
            let snapshot = self.kernel.query(
                &self.identity,
                &subscription.query,
                subscription.channels.as_deref(),
                None,
            )?;
            if snapshot.revision > SAFE_INTEGER || snapshot.revision < subscription.last_revision {
                return Err("stale/invalid kernel publication".into());
            }
            let hash = hash_json_value(&snapshot.value);
            if snapshot.revision != subscription.last_revision || hash != subscription.last_hash {
                if subscription.sequence == SAFE_INTEGER {
                    return Err("publication sequence exhausted".into());
                }
                changes.push((id.clone(), snapshot, hash));
            }
        }
        Ok(changes
            .into_iter()
            .map(|(id, snapshot, hash)| {
                let subscription = self
                    .subscriptions
                    .get_mut(&id)
                    .expect("staged subscription");
                subscription.sequence += 1;
                subscription.last_revision = snapshot.revision;
                subscription.last_hash = hash;
                HostPublication {
                    version: HOST_API_VERSION,
                    realm: self.identity.realm.clone(),
                    generation: self.identity.generation,
                    project: self.identity.project.clone(),
                    subscription: id,
                    revision: snapshot.revision,
                    sequence: subscription.sequence,
                    value: snapshot.value,
                }
            })
            .collect())
    }

    pub fn subscription_count(&self) -> usize {
        self.subscriptions.len()
    }

    fn snapshot(
        &mut self,
        query: &Query,
        channels: Option<&[String]>,
        time: Option<f64>,
        expected: u64,
    ) -> Result<QuerySnapshot, String> {
        let snapshot = self.kernel.query(&self.identity, query, channels, time)?;
        if snapshot.revision < expected || snapshot.revision > SAFE_INTEGER {
            return Err("stale/invalid kernel query publication".into());
        }
        Ok(snapshot)
    }
}
impl<K: KernelData> KernelQueue for HostDataService<K> {
    fn enqueue(&mut self, request: HostRequest, reply: SyncSender<HostAck>) -> Result<(), String> {
        if self.retired
            || request.version != HOST_API_VERSION
            || request.realm != self.identity.realm
            || request.project != self.identity.project
            || request.generation != self.identity.generation
        {
            return Err("stale host generation/version/project".into());
        }
        validate_operation(&request.operation)?;
        let mut registration = None;
        let mut removal = None;
        let snapshot = match &request.operation {
            HostOperation::Query {
                query,
                channels,
                time,
            } => self.snapshot(query, channels.as_deref(), *time, request.expected_revision)?,
            HostOperation::Subscribe {
                subscription,
                query,
                channels,
            } => {
                if self.used_subscriptions.contains(subscription) {
                    return Err("duplicate or retired subscription ID".into());
                }
                if self.subscriptions.len() >= 256 || self.used_subscriptions.len() >= 4096 {
                    return Err("subscription capacity".into());
                }
                let snapshot =
                    self.snapshot(query, channels.as_deref(), None, request.expected_revision)?;
                let hash = hash_json_value(&snapshot.value);
                registration = Some((
                    subscription.clone(),
                    Subscription {
                        query: query.clone(),
                        channels: channels.clone(),
                        last_revision: snapshot.revision,
                        last_hash: hash,
                        sequence: 0,
                    },
                ));
                snapshot
            }
            HostOperation::Unsubscribe { subscription } => {
                let revision = self.kernel.current_revision(&self.identity)?;
                if revision < request.expected_revision || revision > SAFE_INTEGER {
                    return Err("stale/invalid kernel query publication".into());
                }
                removal = Some(subscription.clone());
                QuerySnapshot {
                    revision,
                    value: Value::Null,
                }
            }
            _ => return self.kernel.enqueue(request, reply),
        };
        reply
            .try_send(HostAck {
                version: HOST_API_VERSION,
                realm: request.realm,
                generation: request.generation,
                project: request.project,
                request_id: request.request_id,
                revision: snapshot.revision,
                accepted: true,
                state_revision: None,
                value: Some(snapshot.value),
                error: None,
            })
            .map_err(|_| String::from("host reply queue unavailable"))?;
        if let Some((id, subscription)) = registration {
            self.used_subscriptions.insert(id.clone());
            self.subscriptions.insert(id, subscription);
        }
        if let Some(id) = removal {
            self.subscriptions.remove(&id);
        }
        Ok(())
    }
    fn retire(&mut self, identity: &Identity) -> Result<(), String> {
        if identity != &self.identity {
            return Err("foreign host identity".into());
        }
        if !self.retired {
            self.kernel.retire(identity)?;
            self.subscriptions.clear();
            self.retired = true;
        }
        Ok(())
    }
}
