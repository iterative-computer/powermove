//! The provider gets a one-use connection key. Only the socket that consumed
//! it can follow this process from one run to another. A tool session itself
//! never follows: it holds just one run's ordinary, expiring grant.
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex, OnceLock, Weak},
};

type Close = Box<dyn FnOnce() -> bool + Send>;

#[derive(Default)]
struct State {
    token: Option<String>,
    close: Option<Close>,
    claimed: bool,
    disconnected: bool,
}

type Shared = Mutex<State>;
fn waiting() -> &'static Mutex<BTreeMap<String, Weak<Shared>>> {
    static WAITING: OnceLock<Mutex<BTreeMap<String, Weak<Shared>>>> = OnceLock::new();
    WAITING.get_or_init(Default::default)
}

pub(super) struct Bridge {
    key: String,
    state: Arc<Shared>,
}
impl Bridge {
    pub(super) fn new() -> std::io::Result<Self> {
        let key = crate::launch::grants::random_token()?;
        let state = Arc::new(Shared::default());
        waiting()
            .lock()
            .unwrap()
            .insert(key.clone(), Arc::downgrade(&state));
        Ok(Self { key, state })
    }
    pub(super) fn key(&self) -> &str {
        &self.key
    }
    pub(super) fn live(&self) -> bool {
        !self.state.lock().unwrap().disconnected
    }
    pub(super) fn begin(&self, token: String) {
        self.state.lock().unwrap().token = Some(token);
    }
    pub(super) fn end(&self) -> bool {
        let (claimed, close) = {
            let mut state = self.state.lock().unwrap();
            state.token = None;
            (state.claimed, state.close.take())
        };
        claimed && close.is_none_or(|close| close())
    }
}
impl Drop for Bridge {
    fn drop(&mut self) {
        waiting().lock().unwrap().remove(&self.key);
        self.end();
    }
}

pub struct AgentConnection(Arc<Shared>);
impl AgentConnection {
    pub fn claim(key: &str) -> Option<Self> {
        let state = waiting().lock().unwrap().remove(key)?.upgrade()?;
        state.lock().unwrap().claimed = true;
        Some(Self(state))
    }
    /// Pin the grant at admission, before the call can wait on any other lock.
    pub fn admit(&self, close: impl FnOnce() -> bool + Send + 'static) -> Option<String> {
        let mut state = self.0.lock().unwrap();
        let token = state.token.clone()?;
        if state.close.is_none() {
            state.close = Some(Box::new(close));
        }
        Some(token)
    }
}
impl Drop for AgentConnection {
    fn drop(&mut self) {
        self.0.lock().unwrap().disconnected = true;
    }
}
