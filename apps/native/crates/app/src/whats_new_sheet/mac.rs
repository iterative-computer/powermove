//! The What's New sheet as AppKit draws it.
use super::*;
use objc2::{
    AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send,
    rc::Retained,
    runtime::{AnyObject, NSObject, NSObjectProtocol},
};
use objc2_app_kit::{
    NSAppearance, NSAppearanceCustomization, NSAppearanceNameAqua, NSAppearanceNameDarkAqua,
    NSBackingStoreType,
    NSBezelStyle, NSBezierPath, NSButton, NSColor, NSColorSpace, NSControlSize, NSFont,
    NSFontAttributeName, NSFontWeightMedium, NSFontWeightRegular, NSFontWeightSemibold,
    NSForegroundColorAttributeName, NSGradient, NSGraphicsContext, NSImage, NSImageScaling,
    NSImageSymbolConfiguration, NSImageSymbolScale, NSImageView, NSModalResponse,
    NSModalResponseOK, NSStringDrawing, NSStringDrawingOptions, NSStringNSExtendedStringDrawing,
    NSView, NSWindow, NSWindowStyleMask,
};
use objc2_foundation::{
    NSArray, NSData, NSDictionary, NSPoint, NSRect, NSSize, NSString,
};
use pm_design::{Colors, Ink, Scheme, Tokens};
use pm_shell::appkit::native_color_alpha;
use std::cell::RefCell;

fn attributes(
    font: &NSFont,
    ink: &NSColor,
) -> Retained<NSDictionary<NSString, AnyObject>> {
    NSDictionary::<NSString, AnyObject>::from_slices(
        &[unsafe { NSFontAttributeName }, unsafe {
            NSForegroundColorAttributeName
        }],
        &[font.as_ref(), ink.as_ref()],
    )
}

fn wrapped_height(text: &str, font: &NSFont, width: f64) -> f64 {
    if text.is_empty() {
        return 0.;
    }
    let attrs = attributes(font, &NSColor::labelColor());
    let rect = unsafe {
        NSString::from_str(text).boundingRectWithSize_options_attributes_context(
            NSSize::new(width.max(1.), f64::MAX),
            NSStringDrawingOptions::UsesLineFragmentOrigin
                | NSStringDrawingOptions::UsesFontLeading,
            Some(&attrs),
            None,
        )
    };
    rect.size.height.ceil()
}

fn line_width(text: &str, font: &NSFont) -> f64 {
    let attrs = attributes(font, &NSColor::labelColor());
    unsafe { NSString::from_str(text).sizeWithAttributes(Some(&attrs)) }
        .width
        .ceil()
}

fn line_height(font: &NSFont) -> f64 {
    let attrs = attributes(font, &NSColor::labelColor());
    unsafe { NSString::from_str("Ag").sizeWithAttributes(Some(&attrs)) }
        .height
        .ceil()
}

fn draw_text(text: &str, font: &NSFont, ink: &NSColor, rect: NSRect) {
    if text.is_empty() {
        return;
    }
    let attrs = attributes(font, ink);
    unsafe {
        NSString::from_str(text).drawWithRect_options_attributes_context(
            rect,
            NSStringDrawingOptions::UsesLineFragmentOrigin
                | NSStringDrawingOptions::UsesFontLeading
                | NSStringDrawingOptions::TruncatesLastVisibleLine,
            Some(&attrs),
            None,
        );
    }
}

struct RowMetrics {
    y: f64,
    height: f64,
    title_h: f64,
    sub_h: f64,
}

struct SheetLayout {
    header_y: f64,
    title_h: f64,
    summary_h: f64,
    card_y: f64,
    card_h: f64,
    rows: Vec<RowMetrics>,
    footer_y: f64,
    total_h: f64,
}

struct Fonts {
    kicker: Retained<NSFont>,
    title_hero: Retained<NSFont>,
    title_compact: Retained<NSFont>,
    summary: Retained<NSFont>,
    badge: Retained<NSFont>,
    row_title: Retained<NSFont>,
    row_sub: Retained<NSFont>,
}

impl Fonts {
    fn new(t: &Tokens) -> Self {
        let ts = t.text_size;
        Self {
            kicker: NSFont::systemFontOfSize_weight(ts.xs as f64, unsafe { NSFontWeightMedium }),
            title_hero: NSFont::systemFontOfSize_weight((ts.x2l - 1.) as f64, unsafe {
                NSFontWeightSemibold
            }),
            title_compact: NSFont::systemFontOfSize_weight((ts.xl - 1.) as f64, unsafe {
                NSFontWeightSemibold
            }),
            summary: NSFont::systemFontOfSize_weight(ts.sm as f64, unsafe { NSFontWeightRegular }),
            badge: NSFont::monospacedDigitSystemFontOfSize_weight(ts.xs as f64, unsafe {
                NSFontWeightMedium
            }),
            row_title: NSFont::systemFontOfSize_weight(ts.sm as f64, unsafe {
                NSFontWeightMedium
            }),
            row_sub: NSFont::systemFontOfSize_weight(ts.xs as f64, unsafe { NSFontWeightRegular }),
        }
    }
}

fn measure(content: &WhatsNewContent, fonts: &Fonts, has_image: bool) -> SheetLayout {
    let card_w = SHEET_WIDTH - 2. * SIDE_INSET;
    let copy_w = card_w - 2. * ROW_PAD_X - ICON_BOX - ICON_GAP;
    let y;
    let header_y;
    let title_h;
    let summary_h;
    if has_image {
        header_y = HERO_HEIGHT - HERO_OVERLAP;
        let text_w = card_w - 2. * TITLE_INSET;
        let kicker_h = line_height(&fonts.kicker);
        title_h = wrapped_height(&content.title, &fonts.title_hero, text_w);
        summary_h = wrapped_height(&content.summary, &fonts.summary, text_w);
        y = header_y + kicker_h + 4. + title_h + 6. + summary_h + 14.;
    } else {
        header_y = 22.;
        let badge_w = line_width(&content.version_badge, &fonts.badge) + 16.;
        let text_w = card_w - 2. * TITLE_INSET - APP_TILE - 10. - badge_w - 12.;
        title_h = wrapped_height(&content.title, &fonts.title_compact, text_w);
        summary_h = wrapped_height(&content.summary, &fonts.kicker, text_w);
        let head_h = APP_TILE.max(title_h + 2. + summary_h);
        y = header_y + head_h + 14.;
    }
    let card_y = y;
    let mut rows = Vec::with_capacity(content.highlights.len());
    let mut row_y = 0.;
    for item in &content.highlights {
        let th = wrapped_height(&item.title, &fonts.row_title, copy_w);
        let sh = if item.subtitle.is_empty() {
            0.
        } else {
            wrapped_height(&item.subtitle, &fonts.row_sub, copy_w)
        };
        let copy_h = th + if sh > 0. { 2. + sh } else { 0. };
        let row_h = (copy_h.max(ICON_BOX) + 2. * ROW_PAD_Y).ceil();
        rows.push(RowMetrics {
            y: row_y,
            height: row_h,
            title_h: th,
            sub_h: sh,
        });
        row_y += row_h;
    }
    let card_h = row_y;
    let footer_y = card_y + card_h + 16.;
    let total_h = (footer_y + FOOTER_HEIGHT + SIDE_INSET).ceil();
    SheetLayout {
        header_y,
        title_h,
        summary_h,
        card_y,
        card_h,
        rows,
        footer_y,
        total_h,
    }
}

struct CanvasState {
    content: WhatsNewContent,
    tokens: Tokens,
    cover: Option<Retained<NSImage>>,
    app_icon: Option<Retained<NSImage>>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "PMWhatsNewCanvas"]
    #[ivars = CanvasState]
    struct Canvas;

    impl Canvas {
        #[unsafe(method(isFlipped))]
        fn flipped(&self) -> bool {
            true
        }

        #[unsafe(method(drawRect:))]
        fn draw(&self, _: NSRect) {
            let state = self.ivars();
            let t = &state.tokens;
            let dark = t.scheme == Scheme::Dark;
            let c = &t.colors;
            let ink = Ink::new();
            let bounds = self.bounds();
            let fonts = Fonts::new(t);
            let has_image = state.cover.is_some();
            let layout = measure(&state.content, &fonts, has_image);

            // Sheet ground.
            let sheet_bg = native_color_alpha(c.window, 1.);
            sheet_bg.setFill();
            NSBezierPath::fillRect(bounds);

            let card_x = SIDE_INSET;
            let card_w = bounds.size.width - 2. * SIDE_INSET;

            // Variant A: Full-bleed hero image + smooth multi-stop fade + floating version pill.
            if let Some(cover) = &state.cover {
                let hero_rect = NSRect::new(NSPoint::ZERO, NSSize::new(bounds.size.width, HERO_HEIGHT));
                NSGraphicsContext::saveGraphicsState_class();
                NSBezierPath::clipRect(hero_rect);
                cover.drawInRect(hero_rect);
                NSGraphicsContext::restoreGraphicsState_class();

                let stops = NSArray::from_retained_slice(&[
                    native_color_alpha(c.window, 0.00),
                    native_color_alpha(c.window, 0.04),
                    native_color_alpha(c.window, 0.36),
                    native_color_alpha(c.window, 0.82),
                    native_color_alpha(c.window, 1.00),
                ]);
                let locations = [0.0_f64, 0.36, 0.58, 0.80, 1.0];
                if let Some(grad) = unsafe {
                    NSGradient::initWithColors_atLocations_colorSpace(
                        NSGradient::alloc(),
                        &stops,
                        locations.as_ptr(),
                        &NSColorSpace::sRGBColorSpace(),
                    )
                } {
                    grad.drawInRect_angle(hero_rect, 90.);
                }

                // Floating version pill at top-right.
                let badge = &state.content.version_badge;
                let bw = line_width(badge, &fonts.badge) + 16.;
                let bh = line_height(&fonts.badge) + 6.;
                let pill_rect = NSRect::new(
                    NSPoint::new(bounds.size.width - 14. - bw, 14.),
                    NSSize::new(bw, bh),
                );
                let pill = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(pill_rect, 6., 6.);
                let dark_c = Colors::of(Scheme::Dark);
                native_color_alpha(dark_c.window, 0.62).setFill();
                pill.fill();
                native_color_alpha(dark_c.text, 0.16).setStroke();
                pill.setLineWidth(0.5);
                pill.stroke();
                draw_text(
                    badge,
                    &fonts.badge,
                    &native_color_alpha(dark_c.text, 0.90),
                    NSRect::new(
                        NSPoint::new(pill_rect.origin.x + 8., pill_rect.origin.y + 3.),
                        NSSize::new(bw - 16., bh - 6.),
                    ),
                );

                // Title block pulled gently into the fade zone.
                let tx = card_x + TITLE_INSET;
                let tw = card_w - 2. * TITLE_INSET;
                let mut y = layout.header_y;
                let kicker_h = line_height(&fonts.kicker);
                draw_text(
                    "What’s New",
                    &fonts.kicker,
                    &native_color_alpha(c.muted, 1.),
                    NSRect::new(NSPoint::new(tx, y), NSSize::new(tw, kicker_h)),
                );
                y += kicker_h + 4.;
                draw_text(
                    &state.content.title,
                    &fonts.title_hero,
                    &native_color_alpha(c.text, 1.),
                    NSRect::new(NSPoint::new(tx, y), NSSize::new(tw, layout.title_h)),
                );
                y += layout.title_h + 6.;
                draw_text(
                    &state.content.summary,
                    &fonts.summary,
                    &native_color_alpha(c.secondary, 1.),
                    NSRect::new(NSPoint::new(tx, y), NSSize::new(tw, layout.summary_h)),
                );
            } else {
                // Variant B: Compact header with Powermove App Icon tile + version pill.
                let hx = card_x + TITLE_INSET;
                let hy = layout.header_y;
                let icon_rect = NSRect::new(NSPoint::new(hx, hy), NSSize::new(APP_TILE, APP_TILE));
                if let Some(icon) = &state.app_icon {
                    icon.drawInRect(icon_rect);
                }
                let badge = &state.content.version_badge;
                let bw = line_width(badge, &fonts.badge) + 16.;
                let bh = line_height(&fonts.badge) + 6.;
                let pill_rect = NSRect::new(
                    NSPoint::new(card_x + card_w - TITLE_INSET - bw, hy + (APP_TILE - bh) / 2.),
                    NSSize::new(bw, bh),
                );
                let pill = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(pill_rect, 6., 6.);
                native_color_alpha(c.panel, 1.).setFill();
                pill.fill();
                native_color_alpha(c.text, ink.edge as f64).setStroke();
                pill.setLineWidth(0.5);
                pill.stroke();
                draw_text(
                    badge,
                    &fonts.badge,
                    &native_color_alpha(c.muted, 1.),
                    NSRect::new(
                        NSPoint::new(pill_rect.origin.x + 8., pill_rect.origin.y + 3.),
                        NSSize::new(bw - 16., bh - 6.),
                    ),
                );

                let tx = hx + APP_TILE + 10.;
                let tw = pill_rect.origin.x - 12. - tx;
                let text_block_h = layout.title_h + 2. + layout.summary_h;
                let ty = hy + ((APP_TILE - text_block_h) / 2.).max(0.);
                draw_text(
                    &state.content.title,
                    &fonts.title_compact,
                    &native_color_alpha(c.text, 1.),
                    NSRect::new(NSPoint::new(tx, ty), NSSize::new(tw, layout.title_h)),
                );
                draw_text(
                    &state.content.summary,
                    &fonts.kicker,
                    &native_color_alpha(c.muted, 1.),
                    NSRect::new(
                        NSPoint::new(tx, ty + layout.title_h + 2.),
                        NSSize::new(tw, layout.summary_h),
                    ),
                );
            }

            // Grouped highlights card (`FormGroup`).
            let card_rect = NSRect::new(
                NSPoint::new(card_x, layout.card_y),
                NSSize::new(card_w, layout.card_h),
            );
            let card_path = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(
                card_rect,
                CARD_RADIUS,
                CARD_RADIUS,
            );
            native_color_alpha(c.panel, 1.).setFill();
            card_path.fill();
            native_color_alpha(c.text, if dark { 0.08 } else { 0.09 }).setStroke();
            card_path.setLineWidth(0.5);
            card_path.stroke();

            let copy_x = card_x + ROW_PAD_X + ICON_BOX + ICON_GAP;
            let copy_w = card_w - 2. * ROW_PAD_X - ICON_BOX - ICON_GAP;

            for (idx, (item, rm)) in state.content.highlights.iter().zip(&layout.rows).enumerate() {
                let ry = layout.card_y + rm.y;
                if idx > 0 {
                    native_color_alpha(c.text, ink.well as f64).setFill();
                    NSBezierPath::fillRect(NSRect::new(
                        NSPoint::new(copy_x, ry),
                        NSSize::new(card_x + card_w - ROW_PAD_X - copy_x, 0.5),
                    ));
                }

                // Icon tile well.
                let icon_y = ry + (rm.height - ICON_BOX) / 2.;
                let well_rect = NSRect::new(
                    NSPoint::new(card_x + ROW_PAD_X, icon_y),
                    NSSize::new(ICON_BOX, ICON_BOX),
                );
                let well = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(well_rect, 7., 7.);
                native_color_alpha(c.text, ink.well as f64).setFill();
                well.fill();
                native_color_alpha(c.text, ink.edge as f64).setStroke();
                well.setLineWidth(0.5);
                well.stroke();

                // Row copy (vertically centered in row).
                let block_h = rm.title_h + if rm.sub_h > 0. { 2. + rm.sub_h } else { 0. };
                let cy = ry + (rm.height - block_h) / 2.;
                draw_text(
                    &item.title,
                    &fonts.row_title,
                    &native_color_alpha(c.text, 1.),
                    NSRect::new(NSPoint::new(copy_x, cy), NSSize::new(copy_w, rm.title_h)),
                );
                if rm.sub_h > 0. {
                    draw_text(
                        &item.subtitle,
                        &fonts.row_sub,
                        &native_color_alpha(c.muted, 1.),
                        NSRect::new(
                            NSPoint::new(copy_x, cy + rm.title_h + 2.),
                            NSSize::new(copy_w, rm.sub_h),
                        ),
                    );
                }
            }
        }
    }
);

struct TargetState {
    sheet: pm_shell::OsWindow,
    releases_url: String,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "PMWhatsNewTarget"]
    #[ivars = TargetState]
    struct Target;

    unsafe impl NSObjectProtocol for Target {}

    impl Target {
        #[unsafe(method(dismiss:))]
        fn dismiss(&self, _: &AnyObject) {
            let sheet = &self.ivars().sheet;
            if let Some(parent) = sheet.sheetParent() {
                parent.endSheet_returnCode(sheet, NSModalResponseOK);
            } else {
                sheet.close();
            }
        }

        #[unsafe(method(openNotes:))]
        fn open_notes(&self, _: &AnyObject) {
            crate::platform::open_url(&self.ivars().releases_url);
        }
    }
);

struct ActiveSheet {
    _window: pm_shell::OsWindow,
    _target: Retained<Target>,
}

thread_local! {
    static ACTIVE: RefCell<Option<ActiveSheet>> = const { RefCell::new(None) };
}

/// Presents the native What's New sheet attached to `owner`.
pub fn present(owner: &pm_shell::OsWindowRef, content: WhatsNewContent, tokens: &Tokens) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    if owner.attachedSheet().is_some() || gpui_macos::child_window::sheet_pending(owner) {
        return;
    }

    let dark = tokens.scheme == Scheme::Dark;
    let cover = content.cover_image.as_deref().and_then(|bytes| {
        let data = NSData::with_bytes(bytes);
        NSImage::initWithData(NSImage::alloc(), &data)
    });
    let has_image = cover.is_some();
    let app_icon = (!has_image)
        .then(|| pm_shell::settings_window::tile_image("powermove", dark, APP_TILE))
        .flatten();

    let fonts = Fonts::new(tokens);
    let layout = measure(&content, &fonts, has_image);

    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::ZERO, NSSize::new(SHEET_WIDTH, layout.total_h)),
            NSWindowStyleMask::Titled,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    unsafe { window.setReleasedWhenClosed(false) };
    let appearance_name = unsafe {
        if dark {
            NSAppearanceNameDarkAqua
        } else {
            NSAppearanceNameAqua
        }
    };
    window.setAppearance(NSAppearance::appearanceNamed(appearance_name).as_deref());
    window.setBackgroundColor(Some(&native_color_alpha(tokens.colors.window, 1.)));
    window.setTitle(&NSString::from_str("What’s New"));

    let canvas: Retained<Canvas> = unsafe {
        msg_send![
            super(Canvas::alloc(mtm).set_ivars(CanvasState {
                content: content.clone(),
                tokens: tokens.clone(),
                cover,
                app_icon,
            })),
            initWithFrame: NSRect::new(NSPoint::ZERO, NSSize::new(SHEET_WIDTH, layout.total_h))
        ]
    };

    // Place crisp tinted SF Symbols inside each highlight row's icon tile.
    let sym_cfg = NSImageSymbolConfiguration::configurationWithPointSize_weight_scale(
        13.5,
        unsafe { NSFontWeightRegular },
        NSImageSymbolScale::Medium,
    );
    let sym_tint = native_color_alpha(tokens.colors.secondary, 1.);
    for (item, rm) in content.highlights.iter().zip(&layout.rows) {
        let symbol = NSImage::imageWithSystemSymbolName_accessibilityDescription(
            &NSString::from_str(&item.symbol),
            None,
        )
        .or_else(|| {
            NSImage::imageWithSystemSymbolName_accessibilityDescription(
                &NSString::from_str("checkmark.circle"),
                None,
            )
        })
        .and_then(|img| img.imageWithSymbolConfiguration(&sym_cfg));
        if let Some(img) = symbol {
            let iv = NSImageView::imageViewWithImage(&img, mtm);
            iv.setContentTintColor(Some(&sym_tint));
            iv.setImageScaling(NSImageScaling::ScaleProportionallyDown);
            let icon_y = layout.card_y + rm.y + (rm.height - ICON_BOX) / 2.;
            iv.setFrame(NSRect::new(
                NSPoint::new(SIDE_INSET + ROW_PAD_X + 4., icon_y + 4.),
                NSSize::new(ICON_BOX - 8., ICON_BOX - 8.),
            ));
            canvas.addSubview(&iv);
        }
    }

    let target: Retained<Target> = unsafe {
        msg_send![
            super(Target::alloc(mtm).set_ivars(TargetState {
                sheet: window.clone(),
                releases_url: content.releases_url.clone(),
            })),
            init
        ]
    };

    // Footer left: quiet "Release Notes ↗" action.
    let notes_btn = unsafe {
        NSButton::buttonWithTitle_target_action(
            &NSString::from_str("Release Notes ↗"),
            Some(&target),
            Some(objc2::sel!(openNotes:)),
            mtm,
        )
    };
    notes_btn.setBordered(false);
    notes_btn.setFont(Some(&NSFont::systemFontOfSize_weight(
        tokens.text_size.sm as f64,
        unsafe { NSFontWeightRegular },
    )));
    notes_btn.setContentTintColor(Some(&native_color_alpha(tokens.colors.muted, 1.)));
    let notes_w = line_width("Release Notes ↗", &fonts.summary) + 8.;
    notes_btn.setFrame(NSRect::new(
        NSPoint::new(SIDE_INSET + TITLE_INSET - 2., layout.footer_y + 2.),
        NSSize::new(notes_w, FOOTER_HEIGHT - 4.),
    ));
    canvas.addSubview(&notes_btn);

    // Footer right: accent "Continue" default push button (Return + Escape).
    let cont_btn = unsafe {
        NSButton::buttonWithTitle_target_action(
            &NSString::from_str("Continue"),
            Some(&target),
            Some(objc2::sel!(dismiss:)),
            mtm,
        )
    };
    cont_btn.setBezelStyle(NSBezelStyle::Push);
    cont_btn.setControlSize(NSControlSize::Regular);
    cont_btn.setBezelColor(Some(&native_color_alpha(tokens.colors.accent, 1.)));
    cont_btn.setKeyEquivalent(&NSString::from_str("\r"));
    let cont_w = (line_width("Continue", &fonts.row_title) + 32.).max(88.);
    cont_btn.setFrame(NSRect::new(
        NSPoint::new(SHEET_WIDTH - SIDE_INSET - cont_w, layout.footer_y),
        NSSize::new(cont_w, FOOTER_HEIGHT),
    ));
    canvas.addSubview(&cont_btn);

    // Hidden Escape button so Esc closes the sheet like every macOS sheet.
    let esc_btn = unsafe {
        NSButton::buttonWithTitle_target_action(
            &NSString::from_str(""),
            Some(&target),
            Some(objc2::sel!(dismiss:)),
            mtm,
        )
    };
    esc_btn.setKeyEquivalent(&NSString::from_str("\u{1b}"));
    esc_btn.setTransparent(true);
    esc_btn.setFrame(NSRect::new(NSPoint::ZERO, NSSize::new(1., 1.)));
    canvas.addSubview(&esc_btn);

    window.setContentView(Some(&canvas));

    let handler = block2::RcBlock::new(move |_: NSModalResponse| {
        ACTIVE.with(|slot| {
            *slot.borrow_mut() = None;
        });
    });

    let on: pm_shell::OsWindow = objc2::Message::retain(owner);
    let shown = window.clone();
    ACTIVE.with(|slot| {
        *slot.borrow_mut() = Some(ActiveSheet {
            _window: window.clone(),
            _target: target,
        });
    });
    gpui_macos::child_window::sheet(
        owner,
        &window,
        move || on.beginSheet_completionHandler(&shown, Some(&handler)),
        || {
            ACTIVE.with(|slot| {
                *slot.borrow_mut() = None;
            });
        },
    );
}
