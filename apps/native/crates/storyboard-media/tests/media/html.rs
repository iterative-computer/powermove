//! Pictures of HTML pages, made by WebKit on the main thread.
use crate::Test;
use crate::support::{self, media, pixel};
use objc2::MainThreadMarker;
use pm_storyboard_media::Error;
use pm_storyboard_media::html::{self, Viewport};
use std::{io::ErrorKind, net::TcpListener, time::Duration};

pub fn tests() -> Vec<(&'static str, Test)> {
    vec![
        (
            "html::a_page_is_pictured_once_it_has_drawn",
            Test::Main(a_page_is_pictured_once_it_has_drawn),
        ),
        (
            "html::a_missing_page_says_so_at_once",
            Test::Main(a_missing_page_says_so_at_once),
        ),
        (
            "html::a_preview_loads_relative_files_but_makes_no_http_or_websocket_connection",
            Test::Main(a_preview_loads_relative_files_but_makes_no_http_or_websocket_connection),
        ),
    ]
}

fn a_preview_loads_relative_files_but_makes_no_http_or_websocket_connection(mtm: MainThreadMarker) {
    let media = media();
    let directory = support::scratch();
    let page = directory.join("offline.html");
    let server = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    server.set_nonblocking(true).unwrap();
    let address = server.local_addr().unwrap();
    std::fs::write(directory.join("local.css"), "html { background: #00f; }").unwrap();
    std::fs::write(directory.join("local.js"), format!(
        "fetch('http://{address}/preview').catch(() => {{}});\
         try {{ new WebSocket('ws://{address}/preview'); }} catch {{}}\
         document.title = 'Local script loaded';"
    )).unwrap();
    std::fs::write(
        &page,
        "<!doctype html><title>No script</title><link rel=\"stylesheet\" href=\"local.css\"><script defer src=\"local.js\"></script>",
    ).unwrap();

    let ticket = html::snapshot(mtm, &media, &page, Viewport { width: 100, height: 100, scale: 1. }, None);
    support::until("the offline snapshot", Duration::from_secs(25), || ticket.is_ready());
    let snapshot = ticket.try_take().unwrap().unwrap();
    assert_eq!(snapshot.title.as_deref(), Some("Local script loaded"));
    let paint = pixel(&media, &snapshot.picture, 50, 50);
    assert!(paint[0] > 200 && paint[2] < 60, "the local stylesheet painted blue: {paint:?}");
    assert_eq!(server.accept().unwrap_err().kind(), ErrorKind::WouldBlock);
}

fn a_page_is_pictured_once_it_has_drawn(mtm: MainThreadMarker) {
    let media = media();
    let page = support::scratch().join("page.html");
    std::fs::write(
        &page,
        "<!doctype html><title>Moodboard</title><style>html,body{margin:0;height:100%;background:#f00}\
         div{position:absolute;left:50%;top:0;right:0;bottom:0;background:#00f}</style><div></div>",
    )
    .unwrap();
    let viewport = Viewport {
        width: 320,
        height: 200,
        scale: 2.,
    };
    let ticket = html::snapshot(mtm, &media, &page, viewport, None);
    support::until("the snapshot", Duration::from_secs(25), || {
        ticket.is_ready()
    });
    let snapshot = ticket.try_take().unwrap().unwrap();
    assert_eq!(snapshot.title.as_deref(), Some("Moodboard"));
    assert_eq!(snapshot.picture.size(), (640, 400));
    let left = pixel(&media, &snapshot.picture, 160, 200);
    let right = pixel(&media, &snapshot.picture, 480, 200);
    assert!(left[2] > 200 && left[0] < 60, "red on the left: {left:?}");
    assert!(
        right[0] > 200 && right[2] < 60,
        "blue on the right: {right:?}"
    );
}

fn a_missing_page_says_so_at_once(mtm: MainThreadMarker) {
    let media = media();
    let page = support::scratch().join("gone.html");
    let ticket = html::snapshot(
        mtm,
        &media,
        &page,
        Viewport {
            width: 100,
            height: 100,
            scale: 1.,
        },
        None,
    );
    assert_eq!(
        ticket.try_take().unwrap().unwrap_err(),
        Error::Missing(page)
    );
}
