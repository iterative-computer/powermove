//! Settings › Mods & Extensions native AppKit presentation:
//! - `ModBanner`: active studio card using Powermove's native Settings `NSBox`
//!   surface, appearance-aware Retina thumbnail (matching `previews.rs` tokens
//!   and macOS traffic lights), and trailing Switch/Customize/Reset controls.
//! - `ModGrid`: 2-column grid of equal-width `ModCard` tiles matching Settings'
//!   `560pt` column width and `space().md` rhythm.
//! - `ModCard`: concentric rounded card (`Radii::nested`) with appearance-aware
//!   Light & Dark 2× Retina `resvg` previews built strictly from
//!   `pm_design::Colors` & `Settings::picker`, a subtle appearance-aware dashed
//!   well when OFF, and a flush-right native `NSSwitch`.
use super::{constraints, font, group_radius, regular, row_inset, space, st, text_size};
use objc2::{MainThreadMarker, MainThreadOnly, rc::Retained};
use objc2_app_kit::*;
use objc2_foundation::{NSArray, NSEdgeInsets, NSPoint, NSRect, NSSize, NSString};
use pm_design::{Colors, Scheme, Settings, css};
use serde_json::Value;

/// Builds a dynamic `NSImage` that selects between `light_svg` and `dark_svg`
/// at draw time from `NSAppearance::currentDrawingAppearance()`, matching
/// `previews.rs`.
fn adaptive_svg_image(light_svg: &str, dark_svg: &str, w: f64, h: f64) -> Option<Retained<NSImage>> {
    let size = NSSize::new(w, h);
    let light = pm_shell::settings_window::svg_image(light_svg, size)?;
    let dark = pm_shell::settings_window::svg_image(dark_svg, size)?;
    let rect = NSRect::new(NSPoint::ZERO, size);
    let draw = block2::RcBlock::new(move |_: NSRect| -> objc2::runtime::Bool {
        let names = unsafe { [NSAppearanceNameAqua, NSAppearanceNameDarkAqua] };
        let dark_now = NSAppearance::currentDrawingAppearance()
            .bestMatchFromAppearancesWithNames(&NSArray::from_slice(&names))
            .is_some_and(|name| &*name == names[1]);
        (if dark_now { &dark } else { &light }).drawInRect(rect);
        objc2::runtime::Bool::YES
    });
    Some(NSImage::imageWithSize_flipped_drawingHandler(
        size, false, &draw,
    ))
}

fn safe_hex(v: Option<&str>, fallback: String) -> String {
    let Some(raw) = v else {
        return fallback;
    };
    let s = raw.trim();
    if s.starts_with('#')
        && (s.len() == 4 || s.len() == 7)
        && s[1..].bytes().all(|b| b.is_ascii_hexdigit())
    {
        s.to_owned()
    } else {
        fallback
    }
}

fn card_box(mtm: MainThreadMarker, radius: f64) -> Retained<NSBox> {
    let bx = NSBox::new(mtm);
    bx.setBoxType(NSBoxType::Custom);
    bx.setTitlePosition(NSTitlePosition::NoTitle);
    bx.setCornerRadius(radius);
    bx.setBorderWidth(0.5);
    bx.setBorderColor(&NSColor::separatorColor());
    bx.setFillColor(&pm_shell::settings_window::form_background(true));
    bx.setContentViewMargins(NSSize::ZERO);
    bx.setTranslatesAutoresizingMaskIntoConstraints(false);
    bx
}

fn pin_box_content(bx: &NSBox, child: &NSView) {
    let content = bx.contentView().expect("NSBox has a content view");
    content.addSubview(child);
    constraints(&[
        child
            .leadingAnchor()
            .constraintEqualToAnchor(&content.leadingAnchor()),
        child
            .trailingAnchor()
            .constraintEqualToAnchor(&content.trailingAnchor()),
        child
            .topAnchor()
            .constraintEqualToAnchor(&content.topAnchor()),
        child
            .bottomAnchor()
            .constraintEqualToAnchor(&content.bottomAnchor()),
    ]);
}

/// Appearance-aware miniature window thumbnail for the Active Studio Banner,
/// using `pm_design::Settings::picker` traffic lights and `Colors::of(scheme)`.
fn banner_svg(scheme: Scheme, accent_override: Option<&str>, flat: bool) -> String {
    let c = Colors::of(scheme);
    let s = Settings::of(scheme);
    let p = s.picker;
    let accent = safe_hex(accent_override, css(c.accent));
    let win_bg = css(c.window);
    let pane_small = css(if scheme == Scheme::Dark {
        c.floating
    } else {
        c.panel
    });
    let pane_wide = css(if scheme == Scheme::Dark {
        c.viewer
    } else {
        c.panel_secondary
    });
    let ink = css(c.text);
    let edge_op = p.window_edge;
    let pr = if flat { 1.5 } else { 2.5 };
    format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="48" height="32" viewBox="0 0 48 32">
  <rect x="0.5" y="0.5" width="47" height="31" rx="6" fill="{win_bg}" stroke="{ink}" stroke-opacity="{edge_op}" stroke-width="0.6"/>
  <circle cx="5.5" cy="5.5" r="1.4" fill="{tl0}"/>
  <circle cx="9.3" cy="5.5" r="1.4" fill="{tl1}"/>
  <circle cx="13.1" cy="5.5" r="1.4" fill="{tl2}"/>
  <rect x="33" y="4" width="10" height="3" rx="1.2" fill="{accent}" fill-opacity="0.9"/>
  <rect x="4" y="9.5" width="9" height="14.5" rx="{pr}" fill="{pane_small}"/>
  <rect x="15" y="9.5" width="18" height="14.5" rx="{pr}" fill="{pane_wide}"/>
  <rect x="35" y="9.5" width="9" height="14.5" rx="{pr}" fill="{pane_small}"/>
  <rect x="4" y="26" width="40" height="2" rx="1" fill="{accent}" fill-opacity="0.85"/>
</svg>"##,
        tl0 = css(p.close),
        tl1 = css(p.minimize),
        tl2 = css(p.zoom),
    )
}

/// Appearance-aware 2× Retina vector preview for one mod/extension tile,
/// styled strictly with `pm_design::Colors` and `Settings::picker` tokens.
fn mod_preview_svg(
    scheme: Scheme,
    kind: &str,
    enabled: bool,
    preview: &Value,
    radius: f64,
) -> String {
    let w = 254.0_f64;
    let h = 104.0_f64;
    let r = radius.max(4.0);
    let c = Colors::of(scheme);
    let s = Settings::of(scheme);
    let p = s.picker;
    let ink = css(c.text);

    if !enabled {
        let well_bg = css(c.panel_secondary);
        let stroke_op = if scheme == Scheme::Dark { 0.16 } else { 0.18 };
        return format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}" viewBox="0 0 {w} {h}">
  <rect x="0.75" y="0.75" width="{bw}" height="{bh}" rx="{r}" fill="{well_bg}" fill-opacity="0.7" stroke="{ink}" stroke-opacity="{stroke_op}" stroke-width="0.9" stroke-dasharray="4 3"/>
</svg>"##,
            bw = w - 1.5,
            bh = h - 1.5
        );
    }

    let accent = safe_hex(preview["accent"].as_str(), css(c.accent));
    let dark = scheme == Scheme::Dark;
    let win_bg = if dark {
        safe_hex(preview["windowBg"].as_str(), css(c.window))
    } else {
        css(c.window)
    };
    let panel_bg = if dark {
        safe_hex(preview["panelBg"].as_str(), css(c.panel))
    } else {
        css(c.panel)
    };
    let viewer_bg = css(if dark { c.viewer } else { c.panel_secondary });
    let raised_bg = css(c.raised);
    let tl0 = css(p.close);
    let tl1 = css(p.minimize);
    let tl2 = css(p.zoom);
    let edge = p.window_edge;
    let soft_op = if dark { 0.08 } else { 0.07 };
    let mid_op = if dark { 0.34 } else { 0.28 };
    let hi_op = if dark { 0.78 } else { 0.68 };
    let lbl_blue = css(c.labels.blue);
    let lbl_red = css(c.labels.red);
    let lbl_green = css(c.labels.green);
    let lbl_amber = css(c.labels.yellow);

    let inner = match kind {
        "chrome" => format!(
            r##"  <rect x="8" y="8" width="238" height="17" rx="3.5" fill="{panel_bg}" stroke="{ink}" stroke-opacity="{soft_op}" stroke-width="0.6"/>
  <circle cx="15" cy="16.5" r="2.2" fill="{tl0}"/>
  <circle cx="22" cy="16.5" r="2.2" fill="{tl1}"/>
  <circle cx="29" cy="16.5" r="2.2" fill="{tl2}"/>
  <rect x="40" y="11.5" width="15" height="10" rx="2.5" fill="{accent}"/>
  <rect x="58" y="11.5" width="14" height="10" rx="2.5" fill="{ink}" fill-opacity="{soft_op}"/>
  <rect x="75" y="11.5" width="14" height="10" rx="2.5" fill="{ink}" fill-opacity="{soft_op}"/>
  <rect x="108" y="12" width="44" height="9" rx="2.5" fill="{ink}" fill-opacity="{soft_op}"/>
  <rect x="116" y="15.3" width="28" height="2.4" rx="1.2" fill="{ink}" fill-opacity="{mid_op}"/>
  <rect x="208" y="11.5" width="32" height="10" rx="2.5" fill="{raised_bg}" stroke="{ink}" stroke-opacity="{edge}" stroke-width="0.5"/>
  <rect x="215" y="15.3" width="18" height="2.4" rx="1.2" fill="{ink}" fill-opacity="{hi_op}"/>
  <rect x="8" y="29" width="48" height="66" rx="3" fill="{panel_bg}" stroke="{ink}" stroke-opacity="{soft_op}" stroke-width="0.6"/>
  <rect x="14" y="36" width="26" height="3" rx="1.5" fill="{ink}" fill-opacity="{mid_op}"/>
  <rect x="14" y="44" width="36" height="14" rx="2" fill="{ink}" fill-opacity="{soft_op}"/>
  <rect x="60" y="29" width="134" height="66" rx="3" fill="{viewer_bg}" stroke="{ink}" stroke-opacity="{soft_op}" stroke-width="0.6"/>
  <rect x="80" y="41" width="94" height="42" rx="2.5" fill="{panel_bg}" fill-opacity="0.55"/>
  <circle cx="127" cy="62" r="9.5" fill="{accent}" fill-opacity="0.22"/>
  <polygon points="124.5,57.5 132.5,62 124.5,66.5" fill="{accent}"/>
  <rect x="198" y="29" width="48" height="66" rx="3" fill="{panel_bg}" stroke="{ink}" stroke-opacity="{soft_op}" stroke-width="0.6"/>
  <rect x="204" y="36" width="28" height="3" rx="1.5" fill="{ink}" fill-opacity="{mid_op}"/>
  <rect x="204" y="46" width="36" height="4" rx="2" fill="{ink}" fill-opacity="{soft_op}"/>
  <rect x="204" y="46" width="22" height="4" rx="2" fill="{accent}" fill-opacity="0.78"/>
  <rect x="204" y="56" width="36" height="4" rx="2" fill="{ink}" fill-opacity="{soft_op}"/>
  <rect x="204" y="66" width="30" height="4" rx="2" fill="{ink}" fill-opacity="{soft_op}"/>"##
        ),
        "rail" => {
            let count = preview["items"]
                .as_array()
                .map(|a| a.len().clamp(3, 7))
                .unwrap_or(6);
            let active_idx = preview["items"]
                .as_array()
                .and_then(|arr| {
                    let active = preview["active"].as_str()?;
                    arr.iter().position(|v| {
                        v.as_str()
                            .is_some_and(|s| s.eq_ignore_ascii_case(active))
                    })
                })
                .unwrap_or(1.min(count.saturating_sub(1)));
            let step = 220.0 / (count as f64);
            let mut tabs = String::new();
            for idx in 0..count {
                let cx = 17.0 + step * (idx as f64 + 0.5);
                let is_active = idx == active_idx;
                let fill = if is_active { accent.as_str() } else { ink.as_str() };
                let op = if is_active { 0.92 } else { mid_op };
                let bar_w = (step * 0.48).min(18.0);
                tabs += &format!(
                    r##"  <rect x="{:.1}" y="76" width="7" height="6" rx="1.5" fill="{fill}" fill-opacity="{op}"/>
  <rect x="{:.1}" y="84.5" width="{bar_w:.1}" height="2.4" rx="1.2" fill="{ink}" fill-opacity="{}"/>
"##,
                    cx - 3.5,
                    cx - bar_w / 2.0,
                    if is_active { hi_op } else { mid_op }
                );
                if is_active {
                    let ul_w = (step * 0.72).min(28.0);
                    tabs += &format!(
                        r##"  <rect x="{:.1}" y="90.5" width="{ul_w:.1}" height="2.2" rx="1.1" fill="{accent}"/>
"##,
                        cx - ul_w / 2.0
                    );
                }
            }
            format!(
                r##"  <rect x="10" y="10" width="234" height="56" rx="3.5" fill="{panel_bg}" stroke="{ink}" stroke-opacity="{soft_op}" stroke-width="0.6"/>
  <rect x="18" y="17" width="44" height="42" rx="2.5" fill="{win_bg}" stroke="{ink}" stroke-opacity="{soft_op}" stroke-width="0.5"/>
  <rect x="66" y="17" width="122" height="42" rx="2.5" fill="{viewer_bg}" stroke="{ink}" stroke-opacity="{soft_op}" stroke-width="0.5"/>
  <rect x="192" y="17" width="44" height="42" rx="2.5" fill="{win_bg}" stroke="{ink}" stroke-opacity="{soft_op}" stroke-width="0.5"/>
  <rect x="10" y="71" width="234" height="24" rx="3" fill="{win_bg}" stroke="{ink}" stroke-opacity="{edge}" stroke-width="0.6"/>
{tabs}"##
            )
        }
        "tabs" => format!(
            r##"  <rect x="10" y="12" width="234" height="30" rx="3.5" fill="{panel_bg}" stroke="{ink}" stroke-opacity="{soft_op}" stroke-width="0.6"/>
  <rect x="18" y="19" width="26" height="16" rx="2.5" fill="{ink}" fill-opacity="{soft_op}"/>
  <rect x="23" y="25.5" width="16" height="3" rx="1.5" fill="{ink}" fill-opacity="{mid_op}"/>
  <rect x="52" y="15" width="66" height="24" rx="2.5" fill="{raised_bg}"/>
  <rect x="68" y="25" width="34" height="3.2" rx="1.6" fill="{ink}" fill-opacity="{hi_op}"/>
  <rect x="52" y="38" width="66" height="2.2" rx="1.1" fill="{accent}"/>
  <rect x="122" y="15" width="66" height="24" rx="2.5" fill="transparent"/>
  <rect x="139" y="25" width="32" height="3.2" rx="1.6" fill="{ink}" fill-opacity="{mid_op}"/>
  <rect x="10" y="48" width="234" height="45" rx="3.5" fill="{viewer_bg}" stroke="{ink}" stroke-opacity="{soft_op}" stroke-width="0.6"/>
  <line x1="18" y1="58" x2="236" y2="58" stroke="{ink}" stroke-opacity="{soft_op}" stroke-width="0.8"/>
  <rect x="44" y="65" width="84" height="11" rx="2.5" fill="{lbl_blue}" fill-opacity="0.72"/>
  <rect x="136" y="65" width="58" height="11" rx="2.5" fill="{lbl_red}" fill-opacity="0.72"/>
  <line x1="94" y1="50" x2="94" y2="91" stroke="{accent}" stroke-width="1.3"/>
  <polygon points="90,50 98,50 94,55" fill="{accent}"/>"##
        ),
        "fork" | "timeline" => format!(
            r##"  <rect x="10" y="10" width="34" height="84" rx="3" fill="{panel_bg}" stroke="{ink}" stroke-opacity="{soft_op}" stroke-width="0.6"/>
  <rect x="16" y="22" width="16" height="3" rx="1.5" fill="{ink}" fill-opacity="{mid_op}"/>
  <rect x="16" y="48" width="16" height="3" rx="1.5" fill="{ink}" fill-opacity="{mid_op}"/>
  <rect x="16" y="74" width="16" height="3" rx="1.5" fill="{ink}" fill-opacity="{mid_op}"/>
  <rect x="48" y="10" width="196" height="84" rx="3" fill="{viewer_bg}" stroke="{ink}" stroke-opacity="{soft_op}" stroke-width="0.6"/>
  <rect x="56" y="16" width="110" height="16" rx="2.5" fill="{lbl_blue}" fill-opacity="0.78"/>
  <polygon points="176,19 181,24 176,29 171,24" fill="{lbl_amber}"/>
  <rect x="56" y="42" width="150" height="16" rx="2.5" fill="{lbl_red}" fill-opacity="0.78"/>
  <polygon points="216,45 221,50 216,55 211,50" fill="{lbl_amber}"/>
  <rect x="56" y="68" width="174" height="16" rx="2.5" fill="{lbl_green}" fill-opacity="0.78"/>
  <line x1="128" y1="10" x2="128" y2="94" stroke="{accent}" stroke-width="1.4"/>
  <polygon points="124,10 132,10 128,15" fill="{accent}"/>"##
        ),
        "effect" => format!(
            r##"  <defs>
    <radialGradient id="bloom" cx="50%" cy="50%" r="46%">
      <stop offset="0%" stop-color="{accent}" stop-opacity="0.88"/>
      <stop offset="45%" stop-color="{lbl_amber}" stop-opacity="0.28"/>
      <stop offset="100%" stop-color="{win_bg}" stop-opacity="0"/>
    </radialGradient>
  </defs>
  <rect x="1" y="1" width="252" height="102" rx="{r}" fill="url(#bloom)"/>
  <circle cx="127" cy="52" r="24" fill="none" stroke="{ink}" stroke-opacity="{mid_op}" stroke-width="0.9" stroke-dasharray="3 2.5"/>
  <circle cx="127" cy="52" r="5.5" fill="{accent}"/>"##
        ),
        _ => format!(
            r##"  <rect x="10" y="10" width="234" height="18" rx="3.5" fill="{panel_bg}" stroke="{ink}" stroke-opacity="{soft_op}" stroke-width="0.6"/>
  <circle cx="20" cy="19" r="2.8" fill="{accent}"/>
  <rect x="29" y="17" width="66" height="4" rx="2" fill="{ink}" fill-opacity="{mid_op}"/>
  <rect x="10" y="33" width="234" height="60" rx="3.5" fill="{panel_bg}" fill-opacity="0.75" stroke="{ink}" stroke-opacity="{soft_op}" stroke-width="0.6"/>
  <rect x="20" y="44" width="90" height="4.2" rx="2.1" fill="{ink}" fill-opacity="{mid_op}"/>
  <rect x="178" y="43" width="54" height="6" rx="3" fill="{accent}" fill-opacity="0.78"/>
  <rect x="20" y="59" width="124" height="4.2" rx="2.1" fill="{ink}" fill-opacity="{soft_op}"/>
  <rect x="20" y="73" width="76" height="4.2" rx="2.1" fill="{ink}" fill-opacity="{soft_op}"/>"##
        ),
    };

    format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}" viewBox="0 0 {w} {h}">
  <rect x="0.5" y="0.5" width="{bw}" height="{bh}" rx="{r}" fill="{win_bg}" stroke="{ink}" stroke-opacity="{edge}" stroke-width="0.6"/>
{inner}
</svg>"##,
        bw = w - 1.0,
        bh = h - 1.0
    )
}

/// Active Studio Banner (`settingsLayout: "modBanner"`).
pub(super) struct ModBanner {
    pub(super) box_view: Retained<NSBox>,
    thumb: Retained<NSImageView>,
    title: Retained<NSTextField>,
    subtitle: Retained<NSTextField>,
    actions: Retained<NSStackView>,
    last_thumb_key: String,
}

impl ModBanner {
    pub(super) fn new(mtm: MainThreadMarker) -> Self {
        let box_view = card_box(mtm, group_radius());

        let thumb = NSImageView::new(mtm);
        thumb.setTranslatesAutoresizingMaskIntoConstraints(false);
        thumb.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
        constraints(&[
            thumb.widthAnchor().constraintEqualToConstant(48.),
            thumb.heightAnchor().constraintEqualToConstant(32.),
        ]);

        let title = NSTextField::labelWithString(&NSString::from_str("Default Powermove"), mtm);
        title.setFont(Some(&font(text_size().base, st().heading_weight)));
        title.setTextColor(Some(&NSColor::labelColor()));
        title.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        title.setTranslatesAutoresizingMaskIntoConstraints(false);
        title.setContentCompressionResistancePriority_forOrientation(
            250.,
            NSLayoutConstraintOrientation::Horizontal,
        );

        let subtitle = NSTextField::labelWithString(&NSString::from_str(""), mtm);
        subtitle.setFont(Some(&font(text_size().xs, regular())));
        subtitle.setTextColor(Some(&NSColor::secondaryLabelColor()));
        subtitle.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        subtitle.setTranslatesAutoresizingMaskIntoConstraints(false);
        subtitle.setContentCompressionResistancePriority_forOrientation(
            250.,
            NSLayoutConstraintOrientation::Horizontal,
        );

        let copy = NSStackView::new(mtm);
        copy.setOrientation(NSUserInterfaceLayoutOrientation::Vertical);
        copy.setAlignment(NSLayoutAttribute::Leading);
        copy.setSpacing(2.);
        copy.setTranslatesAutoresizingMaskIntoConstraints(false);
        copy.addArrangedSubview(&title);
        copy.addArrangedSubview(&subtitle);

        let leading = NSStackView::new(mtm);
        leading.setOrientation(NSUserInterfaceLayoutOrientation::Horizontal);
        leading.setAlignment(NSLayoutAttribute::CenterY);
        leading.setSpacing(space().md as f64);
        leading.setTranslatesAutoresizingMaskIntoConstraints(false);
        leading.setContentHuggingPriority_forOrientation(
            1.,
            NSLayoutConstraintOrientation::Horizontal,
        );
        leading.addArrangedSubview(&thumb);
        leading.addArrangedSubview(&copy);

        let spacer = NSView::new(mtm);
        spacer.setTranslatesAutoresizingMaskIntoConstraints(false);
        spacer.setContentHuggingPriority_forOrientation(
            1.,
            NSLayoutConstraintOrientation::Horizontal,
        );
        spacer.setContentCompressionResistancePriority_forOrientation(
            1.,
            NSLayoutConstraintOrientation::Horizontal,
        );

        let actions = NSStackView::new(mtm);
        actions.setOrientation(NSUserInterfaceLayoutOrientation::Horizontal);
        actions.setAlignment(NSLayoutAttribute::CenterY);
        actions.setSpacing(space().sm as f64);
        actions.setTranslatesAutoresizingMaskIntoConstraints(false);
        actions.setContentHuggingPriority_forOrientation(
            750.,
            NSLayoutConstraintOrientation::Horizontal,
        );
        actions.setContentCompressionResistancePriority_forOrientation(
            1000.,
            NSLayoutConstraintOrientation::Horizontal,
        );

        let inset = row_inset();
        let row = NSStackView::new(mtm);
        row.setOrientation(NSUserInterfaceLayoutOrientation::Horizontal);
        row.setAlignment(NSLayoutAttribute::CenterY);
        row.setSpacing(space().md as f64);
        row.setEdgeInsets(NSEdgeInsets {
            top: space().md as f64,
            left: inset,
            bottom: space().md as f64,
            right: inset,
        });
        row.setTranslatesAutoresizingMaskIntoConstraints(false);
        row.addArrangedSubview(&leading);
        row.addArrangedSubview(&spacer);
        row.addArrangedSubview(&actions);

        pin_box_content(&box_view, &row);

        Self {
            box_view,
            thumb,
            title,
            subtitle,
            actions,
            last_thumb_key: String::new(),
        }
    }

    pub(super) fn update(&mut self, meta: &Value, children: Vec<Retained<NSView>>) {
        let active_name = meta["activeName"].as_str().unwrap_or("Default Powermove");
        let active_sub = meta["activeSubtitle"].as_str().unwrap_or("");
        let accent = meta["accent"].as_str();
        let flat = meta["flatChrome"].as_bool().unwrap_or(false);

        let name_ns = NSString::from_str(active_name);
        if self.title.stringValue() != name_ns {
            self.title.setStringValue(&name_ns);
        }
        let sub_ns = NSString::from_str(active_sub);
        if self.subtitle.stringValue() != sub_ns {
            self.subtitle.setStringValue(&sub_ns);
        }
        self.subtitle.setHidden(active_sub.is_empty());

        let thumb_key = format!("{}|{flat}", accent.unwrap_or(""));
        if self.last_thumb_key != thumb_key {
            self.last_thumb_key = thumb_key;
            let light = banner_svg(Scheme::Light, accent, flat);
            let dark = banner_svg(Scheme::Dark, accent, flat);
            if let Some(img) = adaptive_svg_image(&light, &dark, 48., 32.) {
                self.thumb.setImage(Some(&img));
            }
        }

        let current = self.actions.arrangedSubviews();
        for v in current.iter() {
            self.actions.removeArrangedSubview(&v);
            v.removeFromSuperview();
        }
        for child in children {
            if child.downcast_ref::<NSPopUpButton>().is_some() {
                child
                    .widthAnchor()
                    .constraintLessThanOrEqualToConstant(92.)
                    .setActive(true);
            }
            self.actions.addArrangedSubview(&child);
        }
    }
}

/// 2-column Visual Mods & Extensions Grid (`settingsLayout: "modGrid"`).
pub(super) struct ModGrid {
    pub(super) stack: Retained<NSStackView>,
}

impl ModGrid {
    pub(super) fn new(mtm: MainThreadMarker) -> Self {
        let stack = NSStackView::new(mtm);
        stack.setOrientation(NSUserInterfaceLayoutOrientation::Vertical);
        stack.setAlignment(NSLayoutAttribute::Leading);
        stack.setSpacing(space().md as f64);
        stack.setTranslatesAutoresizingMaskIntoConstraints(false);
        Self { stack }
    }

    pub(super) fn set(&mut self, cards: Vec<Retained<NSView>>) {
        let mtm = self.stack.mtm();
        let existing = self.stack.arrangedSubviews();
        for row in existing.iter() {
            self.stack.removeArrangedSubview(&row);
            row.removeFromSuperview();
        }
        const COLS: usize = 2;
        for chunk in cards.chunks(COLS) {
            let row = NSStackView::new(mtm);
            row.setOrientation(NSUserInterfaceLayoutOrientation::Horizontal);
            row.setDistribution(NSStackViewDistribution::FillEqually);
            row.setAlignment(NSLayoutAttribute::Top);
            row.setSpacing(space().md as f64);
            row.setTranslatesAutoresizingMaskIntoConstraints(false);
            for card in chunk {
                row.addArrangedSubview(card);
            }
            for _ in chunk.len()..COLS {
                let empty = NSView::new(mtm);
                empty.setTranslatesAutoresizingMaskIntoConstraints(false);
                row.addArrangedSubview(&empty);
            }
            self.stack.addArrangedSubview(&row);
            row.widthAnchor()
                .constraintEqualToAnchor(&self.stack.widthAnchor())
                .setActive(true);
        }
    }
}

/// One Visual Mod / Extension Tile (`settingsLayout: "modCard"`).
pub(super) struct ModCard {
    pub(super) box_view: Retained<NSBox>,
    preview_view: Retained<NSImageView>,
    off_overlay: Retained<NSStackView>,
    title: Retained<NSTextField>,
    subtitle: Retained<NSTextField>,
    controls_slot: Retained<NSStackView>,
    open_slot: Retained<NSView>,
    last_preview_key: String,
    inner_radius: f64,
}

impl ModCard {
    pub(super) fn new(mtm: MainThreadMarker) -> Self {
        let outer_r = group_radius();
        let pad = space().md as f64;
        // Strict concentric geometry: Inner R = max(Outer R - Padding, min_radius).
        let inner_radius = pm_shell::scale().radius.nested(outer_r as f32, pad as f32) as f64;
        let box_view = card_box(mtm, outer_r);

        let preview_view = NSImageView::new(mtm);
        preview_view.setTranslatesAutoresizingMaskIntoConstraints(false);
        preview_view.setImageScaling(NSImageScaling::ScaleAxesIndependently);
        constraints(&[preview_view.heightAnchor().constraintEqualToConstant(104.)]);

        let off_title = NSTextField::labelWithString(&NSString::from_str("Off"), mtm);
        off_title.setFont(Some(&font(text_size().xs, st().heading_weight)));
        off_title.setTextColor(Some(&NSColor::secondaryLabelColor()));
        off_title.setAlignment(NSTextAlignment::Center);
        off_title.setTranslatesAutoresizingMaskIntoConstraints(false);

        let off_hint = NSTextField::labelWithString(
            &NSString::from_str("Turn on to preview and apply"),
            mtm,
        );
        off_hint.setFont(Some(&font(text_size().xs - 1.0, regular())));
        off_hint.setTextColor(Some(&NSColor::tertiaryLabelColor()));
        off_hint.setAlignment(NSTextAlignment::Center);
        off_hint.setTranslatesAutoresizingMaskIntoConstraints(false);

        let off_overlay = NSStackView::new(mtm);
        off_overlay.setOrientation(NSUserInterfaceLayoutOrientation::Vertical);
        off_overlay.setAlignment(NSLayoutAttribute::CenterX);
        off_overlay.setSpacing(2.);
        off_overlay.setTranslatesAutoresizingMaskIntoConstraints(false);
        off_overlay.addArrangedSubview(&off_title);
        off_overlay.addArrangedSubview(&off_hint);
        off_overlay.setHidden(true);

        let title = NSTextField::labelWithString(&NSString::from_str(""), mtm);
        title.setFont(Some(&font(text_size().base, st().heading_weight)));
        title.setTextColor(Some(&NSColor::labelColor()));
        title.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        title.setTranslatesAutoresizingMaskIntoConstraints(false);
        title.setContentCompressionResistancePriority_forOrientation(
            250.,
            NSLayoutConstraintOrientation::Horizontal,
        );

        let subtitle = NSTextField::labelWithString(&NSString::from_str(""), mtm);
        subtitle.setFont(Some(&font(text_size().xs, regular())));
        subtitle.setTextColor(Some(&NSColor::secondaryLabelColor()));
        subtitle.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        subtitle.setTranslatesAutoresizingMaskIntoConstraints(false);
        subtitle.setContentCompressionResistancePriority_forOrientation(
            250.,
            NSLayoutConstraintOrientation::Horizontal,
        );

        let copy = NSStackView::new(mtm);
        copy.setOrientation(NSUserInterfaceLayoutOrientation::Vertical);
        copy.setAlignment(NSLayoutAttribute::Leading);
        copy.setSpacing(2.);
        copy.setTranslatesAutoresizingMaskIntoConstraints(false);
        copy.setContentHuggingPriority_forOrientation(
            1.,
            NSLayoutConstraintOrientation::Horizontal,
        );
        copy.addArrangedSubview(&title);
        copy.addArrangedSubview(&subtitle);

        let controls_slot = NSStackView::new(mtm);
        controls_slot.setOrientation(NSUserInterfaceLayoutOrientation::Horizontal);
        controls_slot.setAlignment(NSLayoutAttribute::CenterY);
        controls_slot.setSpacing(4.);
        controls_slot.setTranslatesAutoresizingMaskIntoConstraints(false);
        controls_slot.setContentHuggingPriority_forOrientation(
            750.,
            NSLayoutConstraintOrientation::Horizontal,
        );
        controls_slot.setContentCompressionResistancePriority_forOrientation(
            1000.,
            NSLayoutConstraintOrientation::Horizontal,
        );

        let spacer = NSView::new(mtm);
        spacer.setTranslatesAutoresizingMaskIntoConstraints(false);
        spacer.setContentHuggingPriority_forOrientation(
            1.,
            NSLayoutConstraintOrientation::Horizontal,
        );
        spacer.setContentCompressionResistancePriority_forOrientation(
            1.,
            NSLayoutConstraintOrientation::Horizontal,
        );

        let footer = NSStackView::new(mtm);
        footer.setOrientation(NSUserInterfaceLayoutOrientation::Horizontal);
        footer.setAlignment(NSLayoutAttribute::CenterY);
        footer.setSpacing(space().sm as f64);
        footer.setTranslatesAutoresizingMaskIntoConstraints(false);
        footer.addArrangedSubview(&copy);
        footer.addArrangedSubview(&spacer);
        footer.addArrangedSubview(&controls_slot);

        let open_slot = NSView::new(mtm);
        open_slot.setTranslatesAutoresizingMaskIntoConstraints(false);

        let preview_host = NSView::new(mtm);
        preview_host.setTranslatesAutoresizingMaskIntoConstraints(false);
        preview_host.addSubview(&preview_view);
        preview_host.addSubview(&off_overlay);
        preview_host.addSubview(&open_slot);
        constraints(&[
            preview_view
                .topAnchor()
                .constraintEqualToAnchor(&preview_host.topAnchor()),
            preview_view
                .bottomAnchor()
                .constraintEqualToAnchor(&preview_host.bottomAnchor()),
            preview_view
                .leadingAnchor()
                .constraintEqualToAnchor(&preview_host.leadingAnchor()),
            preview_view
                .trailingAnchor()
                .constraintEqualToAnchor(&preview_host.trailingAnchor()),
            off_overlay
                .centerXAnchor()
                .constraintEqualToAnchor(&preview_host.centerXAnchor()),
            off_overlay
                .centerYAnchor()
                .constraintEqualToAnchor(&preview_host.centerYAnchor()),
            off_overlay
                .leadingAnchor()
                .constraintGreaterThanOrEqualToAnchor_constant(&preview_host.leadingAnchor(), 8.),
            off_overlay
                .trailingAnchor()
                .constraintLessThanOrEqualToAnchor_constant(&preview_host.trailingAnchor(), -8.),
            open_slot
                .topAnchor()
                .constraintEqualToAnchor(&preview_host.topAnchor()),
            open_slot
                .bottomAnchor()
                .constraintEqualToAnchor(&preview_host.bottomAnchor()),
            open_slot
                .leadingAnchor()
                .constraintEqualToAnchor(&preview_host.leadingAnchor()),
            open_slot
                .trailingAnchor()
                .constraintEqualToAnchor(&preview_host.trailingAnchor()),
        ]);

        let body = NSStackView::new(mtm);
        body.setOrientation(NSUserInterfaceLayoutOrientation::Vertical);
        body.setAlignment(NSLayoutAttribute::Leading);
        body.setSpacing(space().sm as f64 + 2.);
        body.setEdgeInsets(NSEdgeInsets {
            top: pad,
            left: pad,
            bottom: pad,
            right: pad,
        });
        body.setTranslatesAutoresizingMaskIntoConstraints(false);
        body.addArrangedSubview(&preview_host);
        body.addArrangedSubview(&footer);
        constraints(&[
            preview_host
                .widthAnchor()
                .constraintEqualToAnchor_constant(&body.widthAnchor(), -2. * pad),
            footer
                .widthAnchor()
                .constraintEqualToAnchor_constant(&body.widthAnchor(), -2. * pad),
        ]);

        pin_box_content(&box_view, &body);

        Self {
            box_view,
            preview_view,
            off_overlay,
            title,
            subtitle,
            controls_slot,
            open_slot,
            last_preview_key: String::new(),
            inner_radius,
        }
    }

    pub(super) fn update(
        &mut self,
        meta: &Value,
        open_btn: Option<Retained<NSView>>,
        switch_views: Vec<Retained<NSView>>,
    ) {
        let title_str = meta["title"].as_str().unwrap_or("");
        let sub_str = meta["subtitle"].as_str().unwrap_or("");
        let kind = meta["kind"].as_str().unwrap_or("panel");
        let enabled = meta["enabled"].as_bool().unwrap_or(false);
        let preview = &meta["preview"];

        let t_ns = NSString::from_str(title_str);
        if self.title.stringValue() != t_ns {
            self.title.setStringValue(&t_ns);
        }
        let s_ns = NSString::from_str(sub_str);
        if self.subtitle.stringValue() != s_ns {
            self.subtitle.setStringValue(&s_ns);
        }
        let title_color = if enabled {
            NSColor::labelColor()
        } else {
            NSColor::secondaryLabelColor()
        };
        self.title.setTextColor(Some(&title_color));
        self.off_overlay.setHidden(enabled);

        let key = format!("{kind}|{enabled}|{}", preview);
        if self.last_preview_key != key {
            self.last_preview_key = key;
            let light = mod_preview_svg(Scheme::Light, kind, enabled, preview, self.inner_radius);
            let dark = mod_preview_svg(Scheme::Dark, kind, enabled, preview, self.inner_radius);
            if let Some(img) = adaptive_svg_image(&light, &dark, 254., 104.) {
                self.preview_view.setImage(Some(&img));
            }
        }

        for existing in self.open_slot.subviews().iter() {
            existing.removeFromSuperview();
        }
        if let Some(btn) = open_btn {
            if let Some(ns_btn) = btn.downcast_ref::<NSButton>() {
                ns_btn.setBordered(false);
                ns_btn.setTransparent(true);
                ns_btn.setTitle(&NSString::from_str(""));
                ns_btn.setToolTip(Some(&NSString::from_str(&format!("Inspect {title_str}"))));
            }
            btn.setTranslatesAutoresizingMaskIntoConstraints(false);
            self.open_slot.addSubview(&btn);
            constraints(&[
                btn.topAnchor()
                    .constraintEqualToAnchor(&self.open_slot.topAnchor()),
                btn.bottomAnchor()
                    .constraintEqualToAnchor(&self.open_slot.bottomAnchor()),
                btn.leadingAnchor()
                    .constraintEqualToAnchor(&self.open_slot.leadingAnchor()),
                btn.trailingAnchor()
                    .constraintEqualToAnchor(&self.open_slot.trailingAnchor()),
            ]);
        }

        for existing in self.controls_slot.arrangedSubviews().iter() {
            self.controls_slot.removeArrangedSubview(&existing);
            existing.removeFromSuperview();
        }
        for sw in switch_views {
            self.controls_slot.addArrangedSubview(&sw);
        }
    }
}
