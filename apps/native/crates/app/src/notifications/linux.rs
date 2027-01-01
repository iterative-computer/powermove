//! The desktop's notification service presents (org.freedesktop.Notifications;
//! GNOME, KDE and the rest each have one). It asks the person nothing: what it
//! shows, and whether it keeps quiet, is theirs to set there.
use super::{Click, SOUND, chosen, record};
use ashpd::{
    zbus::{Connection, Proxy, Result},
    zvariant::Value,
};
use futures_lite::StreamExt;
use gpui::App;
use pm_services::surface_backing::authorization::{Authorization, CompletionNotice};
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
};

pub(super) fn frontmost(cx: &App) -> bool {
    cx.active_window().is_some()
}

struct Said {
    id: String,
    title: String,
    body: String,
}

/// A thread of its own talks to the desktop: nobody waits for an answer.
pub(super) struct Center {
    say: async_channel::Sender<Option<Said>>,
}
impl Center {
    pub(super) fn new() -> Option<Self> {
        let (say, said) = async_channel::unbounded();
        std::thread::Builder::new()
            .name("pm-notify".into())
            .spawn(move || {
                if pollster::block_on(serve(said)).is_err() {
                    record(Authorization::Unavailable);
                }
            })
            .ok()?;
        Some(Self { say })
    }
    /// Asks the service whether it is there.
    pub(super) fn refresh(&self) {
        let _ = self.say.try_send(None);
    }
    pub(super) fn request(&self) {
        self.refresh();
    }
    pub(super) fn deliver(&self, notice: &CompletionNotice) {
        let _ = self.say.try_send(Some(Said {
            id: notice.identifier().to_owned(),
            title: notice.title.clone(),
            body: notice.body.clone(),
        }));
    }
}

async fn serve(said: async_channel::Receiver<Option<Said>>) -> Result<()> {
    let name = "org.freedesktop.Notifications";
    let connection = Connection::session().await?;
    let service = Proxy::new(&connection, name, "/org/freedesktop/Notifications", name).await?;
    let mut signals = service.receive_all_signals().await?;
    // The service's number for each of ours that still shows.
    let shown = RefCell::new(HashMap::<u32, String>::new());
    let say = async {
        while let Ok(said) = said.recv().await {
            let Some(said) = said else {
                let there = capabilities(&service).await.is_ok();
                record(if there { Authorization::Authorized } else { Authorization::Unavailable });
                continue;
            };
            // Another of the same identity takes the place of the one before.
            let before = shown.borrow().iter().find(|(_, id)| **id == said.id).map(|(n, _)| *n);
            if let Ok(number) = notify(&service, before.unwrap_or(0), &said).await {
                shown.borrow_mut().retain(|_, id| *id != said.id);
                shown.borrow_mut().insert(number, said.id);
            }
        }
    };
    let hear = async {
        // The token comes just before the click it is for.
        let token = Cell::new(None);
        while let Some(signal) = signals.next().await {
            let (header, body) = (signal.header(), signal.body());
            match header.member().map(|member| member.as_str()) {
                Some("ActivationToken") => token.set(body.deserialize::<(u32, String)>().ok()),
                Some("ActionInvoked") => {
                    let Ok((number, _)) = body.deserialize::<(u32, String)>() else {
                        continue;
                    };
                    let id = shown.borrow_mut().remove(&number);
                    if let Some(id) = id {
                        let token = token.take().filter(|(of, _)| *of == number);
                        chosen(Click { id, token: token.map(|(_, token)| token) });
                    }
                }
                Some("NotificationClosed") => {
                    if let Ok((number, _)) = body.deserialize::<(u32, u32)>() {
                        shown.borrow_mut().remove(&number);
                    }
                }
                _ => {}
            }
        }
    };
    futures_lite::future::zip(say, hear).await;
    Ok(())
}

async fn capabilities(service: &Proxy<'_>) -> Result<Vec<String>> {
    service.call("GetCapabilities", &()).await
}

async fn notify(service: &Proxy<'_>, before: u32, said: &Said) -> Result<u32> {
    let markup = capabilities(service).await?.iter().any(|name| name == "body-markup");
    let body = if markup { plain(&said.body) } else { said.body.clone() };
    let sound = std::env::current_exe()
        .ok()
        .and_then(|app| Some(app.parent()?.parent()?.join("share/sounds/powermove").join(SOUND)))
        .filter(|file| file.is_file());
    let mut hints = HashMap::from([("desktop-entry", Value::from(pm_environment::BUNDLE_ID))]);
    if let Some(file) = sound.as_ref().and_then(|file| file.to_str()) {
        hints.insert("sound-file", Value::from(file));
    }
    // "default" is the notification itself, not a button.
    let actions = ["default", "Open"];
    let note = (
        "Powermove", before, pm_environment::BUNDLE_ID, said.title.as_str(), body, actions.as_slice(), hints, -1i32,
    );
    service.call("Notify", &note).await
}

/// The words as they are, where the service would read markup.
fn plain(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}
