//! Keep an Inhibit request open only for the lifetime of the activity.
//! The desktop may decline it. Neither starting nor ending waits on the UI.
use ashpd::{
    desktop::inhibit::{InhibitFlags, InhibitOptions, InhibitProxy},
    zvariant::OwnedObjectPath,
};

pub struct Busy {
    _until_drop: Option<async_channel::Sender<()>>,
}

impl Busy {
    pub fn begin(_: &str) -> Self {
        Self { _until_drop: None }
    }

    pub fn awake(reason: &str) -> Self {
        let reason = reason.to_owned();
        let (tx, rx) = async_channel::bounded(1);
        let _ = std::thread::Builder::new()
            .name("pm-inhibit".into())
            .spawn(move || {
                let _ = pollster::block_on(inhibit(&reason, rx));
            });
        Self {
            _until_drop: Some(tx),
        }
    }
}

async fn inhibit(reason: &str, done: async_channel::Receiver<()>) -> ashpd::Result<()> {
    let proxy = InhibitProxy::new().await?;
    let options = InhibitOptions::default().set_reason(reason);
    // Prevent automatic sleep, leaving an explicit suspend alone.
    let flags = InhibitFlags::Idle;
    // Inhibit stays pending until Close. Take the handle without waiting
    // for Response as a one-shot portal request would.
    let handle: OwnedObjectPath = proxy.call("Inhibit", &("", flags, &options)).await?;
    let _ = done.recv().await;
    let request = ashpd::zbus::Proxy::new(
        proxy.connection(),
        "org.freedesktop.portal.Desktop",
        handle,
        "org.freedesktop.portal.Request",
    )
    .await?;
    request.call::<_, _, ()>("Close", &()).await?;
    Ok(())
}
