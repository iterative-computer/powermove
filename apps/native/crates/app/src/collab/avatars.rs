//! Everybody's picture, as their account says it, and the photos among them.
use gpui::App;
use pm_cloud_client::wire::{Uuid, avatar::Who};
use pm_shell::avatar::{self, Avatar, Person};

/// A picture as the cloud says it; nobody's while it doesn't.
pub fn of(said: Option<&pm_cloud_client::wire::avatar::Avatar>) -> Avatar {
    said.and_then(|said| serde_json::from_value(serde_json::to_value(said).ok()?).ok()).unwrap_or_default()
}
pub fn person(who: &Who) -> Person {
    Person { name: who.name.clone(), avatar: of(who.avatar.as_ref()) }
}
pub fn people<'a>(of: impl IntoIterator<Item = &'a Who>) -> Vec<Person> {
    of.into_iter().map(person).collect()
}
/// Who is signed in.
pub fn me(cx: &App) -> Option<Person> {
    let account = crate::cloud::shared_account(cx)?;
    Some(Person { name: account.name, avatar: crate::cloud::avatar(cx) })
}
/// Has the photos of `people` here, then calls `ready`, unless they all are.
pub fn photos<'a>(people: impl IntoIterator<Item = &'a Person>, cx: &mut App, ready: impl FnOnce(&mut App) + 'static) {
    let ids = avatar::missing(people.into_iter().map(|person| &person.avatar));
    let ids: Vec<Uuid> = ids.iter().filter_map(|id| Uuid::new(id)).collect();
    if ids.is_empty() {
        return;
    }
    let read = move |cloud: &pm_cloud_client::Cloud| Ok(ids.iter().filter(|id| match cloud.photo(id) {
        Ok(photo) => {
            avatar::keep(id.as_str(), &photo);
            true
        }
        Err(_) => false,
    }).count());
    super::run(cx, read, move |came, cx| {
        if came.is_ok_and(|came| came > 0) {
            ready(cx);
        }
    });
}
