//! Profiles in the Store, against the fixture Store: reached by clicking a
//! maker, left by Back, and edited by the person they are about.
use super::*;

const PICTURE_HASH: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
pub(super) fn picture_path() -> String {
    format!("/v1/store/icons/{PICTURE_HASH}.png")
}
/// A low sun over hills: something with a subject, so a crop or a squash
/// shows.
pub(super) fn picture() -> Vec<u8> {
    let mix = |a: [f32; 3], b: [f32; 3], t: f32| {
        std::array::from_fn::<u8, 3, _>(|i| (a[i] + (b[i] - a[i]) * t.clamp(0., 1.)) as u8)
    };
    let picture = image::RgbImage::from_fn(256, 256, |x, y| {
        let (x, y) = (x as f32, y as f32);
        let ridge = |base: f32, tall: f32, wide: f32, at: f32| base - tall * ((x + at) / wide).sin();
        let sun = ((x - 150.).powi(2) + (y - 104.).powi(2)).sqrt();
        image::Rgb(if y > ridge(206., 16., 46., 30.) {
            mix([38., 52., 58.], [20., 30., 36.], (y - 190.) / 66.)
        } else if y > ridge(172., 22., 70., 90.) {
            mix([92., 104., 104.], [62., 78., 82.], (y - 150.) / 60.)
        } else {
            let sky = mix([232., 178., 128.], [246., 222., 184.], y / 170.);
            mix(sky.map(f32::from), [255., 246., 226.], 35. - sun)
        })
    });
    let mut png = Vec::new();
    picture
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .unwrap();
    png
}
/// Tally began as somebody else's.
pub(super) fn tally_origin() -> Value {
    json!({"repoId":"5a1c0000-0000-4000-8000-0000000000d1","releaseId":"5a1c0000-0000-4000-8000-0000000000d2",
        "handle":"plain","slug":"counter","version":"1.0.0"})
}
pub(super) fn fixture(items: &[Value]) -> Value {
    json!({"id":"5a1c0000-0000-4000-8000-0000000000ff","handle":"fixture","tombstoned":false,"verified":true,
        "name":"Mara Lindqvist","avatarUrl":picture_path(),
        "bio":"Colour and light for people who cut late. Mostly glows, sometimes tools.",
        "link":"https://www.mara.example/work/","joinedAt":"2026-09-01T00:00:00.000Z","items":items})
}
/// Someone who only has a handle.
pub(super) fn plain() -> Value {
    let owner = json!({"id":"5a1c0000-0000-4000-8000-0000000000fe","handle":"plain","tombstoned":false,
        "verified":false,"name":null,"avatarUrl":null});
    let mut item = listing(NOTES_REPO);
    item["owner"] = owner.clone();
    let mut person = owner;
    person["bio"] = Value::Null;
    person["link"] = Value::Null;
    person["joinedAt"] = json!("2026-11-12T00:00:00.000Z");
    person["items"] = json!([item]);
    person
}

/// Who is on screen: the open profile's title once the Store answered.
fn profile(v: &StoreWindow) -> Option<String> {
    let page = v.profile.as_ref()?;
    ready(&page.load).then(|| page.title().to_owned())
}
fn open_listing(v: &StoreWindow) -> Option<String> {
    let (listing, load) = v.detail.as_ref()?;
    ready(load).then(|| listing.name.clone())
}

#[::core::prelude::v1::test]
fn a_makers_name_opens_their_profile_and_back_returns_through_every_page() {
    let f = super::fixture();
    let mut cx = TestAppContext::single();
    let (view, cx) = open(&mut cx, services(&f, true));
    shown(cx, "store-row-soft-glow");
    click(cx, "store-row-soft-glow");
    shown(cx, "store-source-toggle");
    settle(&view, cx, "files ahead", |v| v.source_ready());
    click(cx, "store-source-toggle");
    assert!(cx.debug_bounds("store-folder-shaders").is_some());

    // What the listing said about them is there before their page answers.
    click(cx, "store-maker");
    assert!(cx.debug_bounds("store-profile-name").is_some());
    settle(&view, cx, "profile", |v| {
        profile(v).as_deref() == Some("Mara Lindqvist")
    });
    assert!(cx.debug_bounds("store-profile-bio").is_some());
    // Somebody else's: nothing to edit.
    assert!(cx.debug_bounds("store-profile-picture").is_none());
    assert_eq!(view.read_with(cx, |v, _| v.back_title()), "Soft Glow");

    // Their other extension, and the profile again from there.
    click(cx, "store-row-shot-notes");
    settle(&view, cx, "their other listing", |v| {
        open_listing(v).as_deref() == Some("Shot Notes")
    });
    assert_eq!(view.read_with(cx, |v, _| v.back_title()), "Mara Lindqvist");

    // Back is each page as it was left, with nothing to wait for.
    click(cx, "store-back");
    assert_eq!(view.read_with(cx, |v, _| profile(v)).as_deref(), Some("Mara Lindqvist"));
    click(cx, "store-back");
    assert_eq!(view.read_with(cx, |v, _| open_listing(v)).as_deref(), Some("Soft Glow"));
    assert!(cx.debug_bounds("store-folder-shaders").is_some(), "its files still open");
    assert_eq!(view.read_with(cx, |v, _| v.back_title()), "Extensions");
    click(cx, "store-back");
    assert!(cx.debug_bounds("store-back").is_none());
    assert!(cx.debug_bounds("store-row-soft-glow").is_some());
}

#[::core::prelude::v1::test]
fn a_catalogue_rows_maker_opens_them_and_the_rest_of_the_row_the_extension() {
    let f = super::fixture();
    let mut cx = TestAppContext::single();
    let (view, cx) = open(&mut cx, services(&f, true));
    shown(cx, "store-row-soft-glow");
    let maker: &'static str = Box::leak(format!("store-list-{GLOW_REPO}-maker").into_boxed_str());
    click(cx, maker);
    settle(&view, cx, "profile", |v| profile(v).is_some());
    assert!(view.read_with(cx, |v, _| v.detail.is_none()));
    // A list page is a fresh start: nothing to go back to.
    click(cx, "store-library");
    assert!(cx.debug_bounds("store-back").is_none());
    click(cx, "store-extensions");
    assert!(view.read_with(cx, |v, _| v.profile.is_none()));
}

#[::core::prelude::v1::test]
fn a_profile_nobody_has_and_a_store_nobody_can_reach_say_so() {
    let f = super::fixture();
    let mut cx = TestAppContext::single();
    let (view, cx) = open(&mut cx, services(&f, true));
    settle(&view, cx, "storefront", |v| ready(&v.shelves));
    view.update(cx, |v, cx| v.open_profile("gone", cx));
    settle(&view, cx, "no such profile", |v| {
        matches!(v.profile.as_ref().map(|p| &p.load), Some(Load::Ready(None)))
    });
    // A plain handle is a whole profile: no name, line, page or picture.
    view.update(cx, |v, cx| v.open_profile("plain", cx));
    settle(&view, cx, "a bare profile", |v| profile(v).as_deref() == Some("plain"));
    assert!(cx.debug_bounds("store-profile-bio").is_none());
    assert!(cx.debug_bounds("store-profile-link").is_none());

    let unreachable = Fixture {
        origin: "http://127.0.0.1:9/",
        ..super::fixture()
    };
    let mut cx = TestAppContext::single();
    let (view, cx) = open(&mut cx, services(&unreachable, true));
    view.update(cx, |v, cx| v.open_profile("fixture", cx));
    settle(&view, cx, "offline", |v| {
        matches!(v.profile.as_ref().map(|p| &p.load), Some(Load::Failed(_)))
    });
    // Try Again asks for the same person, not one page further in.
    click(cx, "store-retry");
    settle(&view, cx, "offline still", |v| {
        matches!(v.profile.as_ref().map(|p| &p.load), Some(Load::Failed(_)))
    });
    assert_eq!(view.read_with(cx, |v, _| v.back_title()), "Extensions");
}

#[::core::prelude::v1::test]
fn your_own_profile_opens_from_the_sidebar_and_saves_who_you_are() {
    let account = Arc::new(Mutex::new(Account::default()));
    account.lock().unwrap().sessions.insert("mine".into());
    let f = fixture_with(account.clone());
    let origin = f.origin;
    let sealed = json!({"origin":origin,"token":"mine","expiresAt":"2099-01-01T00:00:00.000Z"})
        .to_string()
        .into_bytes();
    let path = f.profile.path().to_owned();
    let signed_in = Services {
        account: Arc::new(move || {
            crate::cloud::Http::new(
                origin,
                Box::new(crate::cloud::Memory(Some(sealed.clone()))),
                path.clone(),
            )
        }),
        ..services(&f, true)
    };
    let mut cx = TestAppContext::single();
    let (view, cx) = open(&mut cx, signed_in);
    view.update(cx, |v, _| v.store_capture_account());
    shown(cx, "store-row-soft-glow");
    click(cx, "store-row-soft-glow");
    settle(&view, cx, "listing", |v| open_listing(v).is_some());
    click(cx, "store-account");
    settle(&view, cx, "own profile", |v| profile(v).is_some());
    assert!(cx.debug_bounds("store-profile-picture").is_some());

    let save = |cx: &mut VisualTestContext, fields: Value| {
        let saved = view.update(cx, |v, _| v.save_profile(|| Ok(fields)));
        saved.recv_blocking().unwrap()
    };
    // A refusal says why, in words.
    assert_eq!(
        save(cx, json!({"name":"Powermove"})).unwrap_err(),
        "That name is reserved. Choose another."
    );
    let (fields, person) = save(cx, json!({"name":"Mara","bio":"","link":"https://mara.example"})).unwrap();
    view.update(cx, |v, cx| v.profile_saved(Some(&fields), &person, cx));
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        let Load::Ready(Some(profile)) = &v.profile.as_ref().unwrap().load else {
            unreachable!()
        };
        assert_eq!(profile.name.as_deref(), Some("Mara"));
        assert_eq!(profile.bio, None);
        assert_eq!(profile.link.as_deref(), Some("https://mara.example"));
    });

    // A picture goes out as a PNG; removing it leaves the initial. The
    // listing underneath says the same when you go back to it.
    let file = f.profile.path().join("me.png");
    std::fs::write(&file, picture()).unwrap();
    view.update(cx, |v, cx| v.save_picture(Some(file), cx));
    settle(&view, cx, "picture saved", |v| {
        v.message.is_none() && !v.profile.as_ref().unwrap().saving()
    });
    assert_eq!(account.lock().unwrap().person["avatarUrl"], picture_path());
    view.update(cx, |v, cx| v.save_picture(None, cx));
    settle(&view, cx, "picture removed", |v| {
        !v.profile.as_ref().unwrap().saving()
            && v.profile.as_ref().unwrap().known().unwrap().avatar_url.is_none()
    });
    click(cx, "store-back");
    view.read_with(cx, |v, _| {
        let (listing, _) = v.detail.as_ref().unwrap();
        assert_eq!(listing.owner_name.as_deref(), Some("Mara"));
        assert_eq!(listing.avatar_url, None);
    });
}

#[::core::prelude::v1::test]
#[ignore = "writes synthetic review captures"]
fn capture_store_profiles() {
    use crate::utility_capture_tests::{capture, capture_with_hover};
    if std::env::var("PM_UTILITY_CAPTURE").is_err() {
        return;
    }
    let f = super::fixture();
    let picture = format!("{}{}", f.origin.trim_end_matches('/'), picture_path());
    let window = |f: &Fixture, mine: bool, handle: Option<&'static str>| {
        let services = services(f, true);
        let picture = picture.clone();
        move |_: &mut gpui::Window, cx: &mut gpui::App| {
            cx.new(|cx| {
                let mut view = StoreWindow::new(services, pm_shell::tokens(), cx);
                if mine {
                    view.store_capture_account();
                    view.store_capture_avatar(picture);
                }
                if let Some(handle) = handle {
                    view.open_profile(handle, cx);
                }
                view
            })
        }
    };
    capture("store-redesign-profile", window(&f, false, Some("fixture")));
    capture_with_hover(
        "store-redesign-profile-own",
        Some("store-profile-picture"),
        window(&f, true, Some("fixture")),
    );
    capture("store-redesign-profile-plain", window(&f, true, Some("plain")));
    capture("store-redesign-profile-gone", window(&f, true, Some("gone")));
    capture("store-redesign-profile-catalogue", window(&f, true, None));
    for (name, value) in [
        ("store-redesign-profile-listing", listing(GLOW_REPO)),
        ("store-redesign-profile-fork", listing(TALLY_REPO)),
    ] {
        let services = services(&f, true);
        capture(name, move |_, cx| {
            cx.new(|cx| {
                let mut view = StoreWindow::new(services, pm_shell::tokens(), cx);
                view.open_detail(
                    pm_services::surfaces::store::Listing::from_value(&value).unwrap(),
                    cx,
                );
                view
            })
        });
    }
    let slow = Fixture {
        origin: Box::leak(
            serve_delayed(0, Arc::default(), Duration::from_secs(60)).into_boxed_str(),
        ),
        ..super::fixture()
    };
    capture("store-redesign-profile-loading", window(&slow, false, Some("fixture")));
}
