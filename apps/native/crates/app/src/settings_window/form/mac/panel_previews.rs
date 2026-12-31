//! Snapshot only already-running panels. Settings must never activate an extension.
use super::*;
use crate::{panel_library as library, panel_library_preview as covers};
use std::cell::RefCell;

const WIDTH: f64 = 80.;
pub(super) const HEIGHT: f64 = 50.;

pub(super) struct Preview {
    image: Retained<NSImageView>,
    placeholder: Option<Retained<NSImage>>,
    request: RefCell<Option<Rc<String>>>,
}

impl Preview {
    pub(super) fn new(mtm: objc2::MainThreadMarker, body: &NSView) -> (Retained<NSView>, Self) {
        let view = NSImageView::new(mtm);
        view.setTranslatesAutoresizingMaskIntoConstraints(false);
        view.setAccessibilityElement(false);
        let symbol = NSImage::imageWithSystemSymbolName_accessibilityDescription(
            &NSString::from_str("macwindow"),
            None,
        );
        let (frame, image) = framed_image(mtm, view, symbol, WIDTH, HEIGHT);
        let placeholder = image.image();
        (
            leading_tile(mtm, &frame, WIDTH, body, row_inset()),
            Self {
                image,
                placeholder,
                request: RefCell::new(None),
            },
        )
    }

    fn clear(&self) {
        if self.request.take().is_some() {
            self.image
                .setContentTintColor(Some(&NSColor::tertiaryLabelColor()));
            self.image.setImageScaling(NSImageScaling::ScaleNone);
            self.image.setImage(self.placeholder.as_deref());
        }
    }
}

impl Form {
    pub(crate) fn refresh_panel_previews(&self, editor: &Controller, cx: &mut Context<Controller>) {
        let Some(publication) = &self.publication else {
            return;
        };
        let mut targets = Vec::new();
        let mut live = HashMap::new();
        let mut cards = Vec::new();
        let mut web = Vec::new();
        for (&key, widget) in &self.widgets {
            let Widget::Row(Row::IconCopy(row)) = widget else {
                continue;
            };
            let Some(preview) = &row.preview else {
                continue;
            };
            let Some(node) = publication.surface.node(key) else {
                continue;
            };
            let meta = metadata(node);
            let Some(id) = meta["panelPreview"].as_str() else {
                continue;
            };
            if meta["panelEnabled"] != true {
                preview.clear();
                continue;
            }
            if preview
                .request
                .borrow()
                .as_deref()
                .is_some_and(|old| old == id)
            {
                continue;
            }
            preview.clear();
            if editor
                .extensions
                .surfaces
                .get(id)
                .is_some_and(|(title, _)| title.is_some())
                && let Some(view) = editor.builtins.views.get(id)
            {
                live.insert(id.to_owned(), view.read(cx).publication.clone());
                cards.push(library::PanelCard {
                    id: id.to_owned(),
                    title: id.to_owned(),
                    origin: library::Origin::Yours,
                    open: true,
                });
            } else if let Some(ticket) = editor
                .extensions
                .stores
                .iter()
                .filter(|(_, (owner, _))| owner == id)
                .find_map(|(panel, _)| library::web_cover(editor, panel))
                .or_else(|| library::web_cover(editor, id))
            {
                web.push((id.to_owned(), ticket));
            } else {
                continue;
            }
            // Recycled rows and closed windows invalidate outstanding work.
            let request = Rc::new(id.to_owned());
            targets.push((
                Rc::downgrade(&request),
                objc2::rc::Weak::<NSImageView>::from(&preview.image),
            ));
            preview.request.replace(Some(request));
        }
        if targets.is_empty() {
            return;
        }
        let kernel = editor.kernel.clone();
        let project = editor.session.as_ref().map(|s| s.project.clone());
        let tokens = editor.host.borrow().tokens.clone();
        let dir = crate::media::cache_root(&editor.profile).join("panel-covers-v1");
        cx.spawn(async move |_, cx| {
            let images = cx
                .background_executor()
                .spawn(async move {
                    let mut images = covers::capture(
                        kernel,
                        project,
                        cards,
                        live,
                        tokens,
                        dir,
                        Default::default(),
                    );
                    library::collect_web_covers(web, &mut images, &Default::default());
                    images.retain(|_, png| !covers::blank(png));
                    images
                })
                .await;
            for (request, view) in targets {
                if let Some(id) = request.upgrade()
                    && let Some(view) = view.load()
                    && let Some(bytes) = images.get(id.as_str())
                    && let Some(image) =
                        NSImage::initWithData(NSImage::alloc(), &NSData::with_bytes(bytes))
                {
                    view.setContentTintColor(None);
                    view.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
                    view.setImage(Some(&image));
                }
            }
        })
        .detach();
    }
}

fn leading_tile(
    mtm: objc2::MainThreadMarker,
    tile: &NSView,
    width: f64,
    body: &NSView,
    inset: f64,
) -> Retained<NSView> {
    let gap = pm_shell::scale().settings.app_icon_gap as f64;
    let container = NSView::new(mtm);
    container.setTranslatesAutoresizingMaskIntoConstraints(false);
    container.addSubview(tile);
    container.addSubview(body);
    constraints(&[
        tile.leadingAnchor()
            .constraintEqualToAnchor_constant(&container.leadingAnchor(), inset),
        tile.centerYAnchor()
            .constraintEqualToAnchor(&container.centerYAnchor()),
        body.leadingAnchor()
            .constraintEqualToAnchor_constant(&container.leadingAnchor(), width + gap),
        body.trailingAnchor()
            .constraintEqualToAnchor(&container.trailingAnchor()),
        body.topAnchor()
            .constraintEqualToAnchor(&container.topAnchor()),
        body.bottomAnchor()
            .constraintEqualToAnchor(&container.bottomAnchor()),
    ]);
    container
}
