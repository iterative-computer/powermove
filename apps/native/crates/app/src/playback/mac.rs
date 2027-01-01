//! The transport's Core Animation layers, moved by the display link.
use super::*;
use crate::review::flip;
use gpui::*;
use objc2::{MainThreadMarker, msg_send};
use objc2::{rc::Retained, runtime::AnyObject};
use objc2_foundation::{NSPoint, NSRect, NSSize};
use pm_engine_service::layers::PlaybackLayers;
use std::{cell::RefCell, rc::Rc};

fn timecode_font(size: f32, weight: f32) -> objc2::rc::Retained<objc2_app_kit::NSFont> {
    use objc2_app_kit::*;
    let weight = unsafe { match (weight / 100.).round() as u32 {
        1 => NSFontWeightUltraLight, 2 => NSFontWeightThin, 3 => NSFontWeightLight,
        4 => NSFontWeightRegular, 5 => NSFontWeightMedium, 6 => NSFontWeightSemibold,
        7 => NSFontWeightBold, 8 => NSFontWeightHeavy, _ => NSFontWeightBlack,
    }};
    NSFont::monospacedDigitSystemFontOfSize_weight(size as f64, weight)
}
pub(crate) fn styled_timecode_slot(t: &pm_design::Tokens, size: f32, weight: f32) -> Slot {
    let font = timecode_font(size, weight);
    let sample = objc2_foundation::NSString::from_str("00:00:00:00");
    let key: &objc2_foundation::NSString = unsafe { objc2_app_kit::NSFontAttributeName };
    let attributes = objc2_foundation::NSDictionary::<
        objc2_foundation::NSString,
        objc2::runtime::AnyObject,
    >::from_slices(&[key], &[&*font as &objc2::runtime::AnyObject]);
    let measured: NSSize = unsafe { msg_send![&*sample, sizeWithAttributes: &*attributes] };
    Slot {
        w: measured.width.ceil() as f32 + t.metrics.border,
        h: (size * t.typography.dense_leading).ceil(),
    }
}

/// sRGB token colour as a CGColor (the type lives in objc2-core-graphics).
macro_rules! cg {
    ($color:expr) => {{
        pm_shell::appkit::native_color($color).CGColor()
    }};
}

/// A `width` pt outline just outside the composition frame (the viewer's
/// Metal layer), shown only when the comp cannot be told from the surround.
#[derive(Default)]
pub struct FrameOutline {
    layer: Option<Retained<AnyObject>>,
    last: Option<(usize, bool, u32, u32, [u64; 4])>,
}
impl FrameOutline {
    pub fn show(&mut self, host: &pm_shell::Host, visible: bool, color: u32, width: f32) {
        let metal = host.viewer_layer();
        self.show_on(
            foreign_types::ForeignType::as_ptr(&metal) as *mut AnyObject,
            visible,
            color,
            width,
        );
    }

    fn show_on(&mut self, parent: *mut AnyObject, visible: bool, color: u32, width: f32) {
        if !visible && self.layer.is_none() {
            return;
        }
        unsafe {
            let bounds: NSRect = msg_send![parent, bounds];
            let key = (
                parent as usize,
                visible,
                color,
                width.to_bits(),
                [
                    bounds.origin.x.to_bits(),
                    bounds.origin.y.to_bits(),
                    bounds.size.width.to_bits(),
                    bounds.size.height.to_bits(),
                ],
            );
            if self.last == Some(key) {
                return;
            }
            self.last = Some(key);
            let _: () = msg_send![objc2::class!(CATransaction), begin];
            let _: () = msg_send![objc2::class!(CATransaction), setDisableActions: true];
            let outline = self.layer.get_or_insert_with(|| {
                let l: Retained<AnyObject> =
                    Retained::from_raw(msg_send![objc2::class!(CALayer), new]).unwrap();
                let _: () = msg_send![parent, addSublayer: &*l];
                // kCALayerWidthSizable | kCALayerHeightSizable: tracks the shell's frame changes.
                let _: () = msg_send![&*l, setAutoresizingMask: 2u32 | 16u32];
                l
            });
            let w = width as f64;
            let _: () = msg_send![&**outline, setFrame: NSRect::new(
                NSPoint::new(-w, -w),
                NSSize::new(bounds.size.width + w * 2., bounds.size.height + w * 2.))];
            let _: () = msg_send![&**outline, setBorderWidth: w];
            let _: () = msg_send![&**outline, setBorderColor: &*cg!(color)];
            let _: () = msg_send![&**outline, setHidden: !visible];
            let _: () = msg_send![objc2::class!(CATransaction), commit];
        }
    }
}
impl Drop for FrameOutline {
    fn drop(&mut self) {
        if let Some(layer) = &self.layer {
            unsafe {
                let _: () = msg_send![objc2::class!(CATransaction), begin];
                let _: () = msg_send![objc2::class!(CATransaction), setDisableActions: true];
                let _: () = msg_send![&**layer, removeFromSuperlayer];
                let _: () = msg_send![objc2::class!(CATransaction), commit];
            }
        }
    }
}

/// The picture a project's viewer shows from when its viewer is bound until
/// its first real frame (PM-384): the frame the viewer last showed for it
/// (`crate::poster::last_frame_files`), drawn over the viewer's layer, as
/// the viewer fits its picture. Gone with the first frame of the project.
pub(crate) struct Placeholder {
    layer: Retained<AnyObject>,
    doc_id: u64,
}
impl Placeholder {
    /// `part` of the picture stands over the viewer: where it begins, and its
    /// size, 0 to 1 from the top left corner.
    pub(crate) fn over(viewer: &metal::MetalLayer, poster: &std::path::Path, doc_id: u64, part: [f64; 4]) -> Option<Self> {
        let path = objc2_foundation::NSString::from_str(&poster.to_string_lossy());
        let image = objc2_app_kit::NSImage::initWithContentsOfFile(
            <objc2_app_kit::NSImage as objc2::AnyThread>::alloc(),
            &path,
        )?;
        unsafe {
            let layer: Retained<AnyObject> =
                Retained::from_raw(msg_send![objc2::class!(CALayer), new])?;
            let parent = foreign_types::ForeignType::as_ptr(viewer) as *mut AnyObject;
            let bounds: NSRect = msg_send![parent, bounds];
            let _: () = msg_send![objc2::class!(CATransaction), begin];
            let _: () = msg_send![objc2::class!(CATransaction), setDisableActions: true];
            // A layer on macOS takes an NSImage as its contents.
            let _: () = msg_send![&*layer, setContents: &*image];
            let _: () = msg_send![&*layer, setContentsGravity: objc2_quartz_core::kCAGravityResizeAspect];
            let _: () = msg_send![&*layer, setFrame: bounds];
            let [x, y, w, h] = part;
            // A layer's unit square stands on the picture's lower left corner.
            let part = NSRect::new(NSPoint::new(x, 1. - y - h), NSSize::new(w, h));
            let _: () = msg_send![&*layer, setContentsRect: part];
            // Width and height follow the viewer (kCALayerWidthSizable | kCALayerHeightSizable).
            let _: () = msg_send![&*layer, setAutoresizingMask: 0x2u32 | 0x10u32];
            let _: () = msg_send![parent, addSublayer: &*layer];
            let _: () = msg_send![objc2::class!(CATransaction), commit];
            Some(Self { layer, doc_id })
        }
    }
    /// An empty frame over the viewer that says why there is no picture.
    pub(crate) fn empty(viewer: &metal::MetalLayer, why: &str, t: &pm_design::Tokens) -> Option<Self> {
        unsafe {
            let layer: Retained<AnyObject> = Retained::from_raw(msg_send![objc2::class!(CALayer), new])?;
            let words: Retained<AnyObject> = Retained::from_raw(msg_send![objc2::class!(CATextLayer), new])?;
            let parent = foreign_types::ForeignType::as_ptr(viewer) as *mut AnyObject;
            let bounds: NSRect = msg_send![parent, bounds];
            let scale: f64 = msg_send![parent, contentsScale];
            let font = objc2_app_kit::NSFont::systemFontOfSize(t.typography.body as f64);
            let font_ref = Retained::as_ptr(&font) as *const std::ffi::c_void;
            let line = f64::from(t.metrics.hit);
            let _: () = msg_send![objc2::class!(CATransaction), begin];
            let _: () = msg_send![objc2::class!(CATransaction), setDisableActions: true];
            let _: () = msg_send![&*layer, setBackgroundColor: &*crate::playhead::colour(t.colors.fill_strong, 1.)];
            let _: () = msg_send![&*layer, setFrame: bounds];
            let _: () = msg_send![&*layer, setAutoresizingMask: 0x2u32 | 0x10u32];
            let _: () = msg_send![&*words, setFont: font_ref];
            let _: () = msg_send![&*words, setFontSize: t.typography.body as f64];
            let _: () = msg_send![&*words, setForegroundColor: &*crate::playhead::colour(t.colors.secondary, 1.)];
            let _: () = msg_send![&*words, setAlignmentMode: objc2_quartz_core::kCAAlignmentCenter];
            let _: () = msg_send![&*words, setContentsScale: scale];
            let _: () = msg_send![&*words, setString: &*objc2_foundation::NSString::from_str(why)];
            let _: () = msg_send![&*words, setFrame: NSRect::new(NSPoint::new(0., (bounds.size.height - line) / 2.), NSSize::new(bounds.size.width, line))];
            // As wide as the frame, and in its middle (kCALayerMinYMargin | kCALayerMaxYMargin).
            let _: () = msg_send![&*words, setAutoresizingMask: 0x2u32 | 0x8u32 | 0x20u32];
            let _: () = msg_send![&*layer, addSublayer: &*words];
            let _: () = msg_send![parent, addSublayer: &*layer];
            let _: () = msg_send![objc2::class!(CATransaction), commit];
            Some(Self { layer, doc_id: 0 })
        }
    }
}
impl Placeholder {
    fn show(&self, on: bool) {
        unsafe {
            let hidden: bool = msg_send![&*self.layer, isHidden];
            if hidden == on {
                let _: () = msg_send![objc2::class!(CATransaction), begin];
                let _: () = msg_send![objc2::class!(CATransaction), setDisableActions: true];
                let _: () = msg_send![&*self.layer, setHidden: !on];
                let _: () = msg_send![objc2::class!(CATransaction), commit];
            }
        }
    }
}
impl Drop for Placeholder {
    fn drop(&mut self) {
        unsafe {
            let _: () = msg_send![objc2::class!(CATransaction), begin];
            let _: () = msg_send![objc2::class!(CATransaction), setDisableActions: true];
            let _: () = msg_send![&*self.layer, removeFromSuperlayer];
            let _: () = msg_send![objc2::class!(CATransaction), commit];
        }
    }
}

pub fn install(entity: &Entity<Controller>, cx: &mut App) {
    let layers = PlaybackLayers::new(MainThreadMarker::new().unwrap());
    // The viewer bar's time while playing: the timeline's timecode, again.
    let viewer_time: Retained<AnyObject> =
        unsafe { Retained::from_raw(msg_send![objc2::class!(CATextLayer), new]).unwrap() };
    let host = entity.read(cx).host.clone();
    let mut playhead = None;
    let mut skimmer = None;
    let mut easing_skim = None;
    let mut audio_meter = None;
    let mut overlay = None;
    if let Some(parent) = host.borrow().gpui.layer() {
        let over = crate::playhead::Overlay::new(&parent);
        let parent = over.layer();
        unsafe {
            let _: () = msg_send![parent,addSublayer:&*layers.timecode];
            let _: () =
                msg_send![&*layers.timecode,setAlignmentMode:objc2_quartz_core::kCAAlignmentLeft];
            let t = host.borrow().tokens.clone();
            let font = objc2_app_kit::NSFont::monospacedDigitSystemFontOfSize_weight(
                t.typography.timecode as f64,
                objc2_app_kit::NSFontWeightMedium,
            );
            // CATextLayer.font is a CFTypeRef (`^v`); NSFont is toll-free bridged to CTFont.
            let font_ref = objc2::rc::Retained::as_ptr(&font) as *const std::ffi::c_void;
            let _: () = msg_send![&*layers.timecode,setFont:font_ref];
            let _: () = msg_send![&*layers.timecode,setHidden:true];
            let _: () = msg_send![parent,addSublayer:&*viewer_time];
            let _: () =
                msg_send![&*viewer_time,setAlignmentMode:objc2_quartz_core::kCAAlignmentLeft];
            let _: () = msg_send![&*viewer_time,setFont:font_ref];
            let _: () = msg_send![&*viewer_time,setHidden:true];
            skimmer = Some(crate::playhead::Skimmer::new(parent, &t));
            playhead = Some(crate::playhead::Playhead::new(
                parent,
                layers.playhead.clone(),
            ));
            audio_meter = Some(crate::playhead::AudioMeter::new(parent));
        }
        overlay = Some(over);
    }
    let (tx, rx) = async_channel::bounded(1);
    // Home placing or lifting its cover moves the playhead without a tick.
    let wake = tx.clone();
    entity.update(cx, |v, _| v.playback_wake = Some(wake));
    let ticks = Rc::new(RefCell::new(None));
    let pending = ticks.clone();
    let tick_tx = tx.clone();
    let hz = std::env::var("PM_NATIVE_VERIFY_HZ")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(120.);
    let link = pm_engine_service::layers::DisplayLink::new(
        &host.borrow().gpui,
        hz,
        Rc::new(move |target, interval| {
            *pending.borrow_mut() = Some((target, interval));
            let _ = tick_tx.try_send(());
        }),
    );
    let notifications = entity.read(cx).engine.notifications();
    cx.spawn(async move |_| {
        while notifications.recv().await.is_ok() {
            if tx.send(()).await.is_err() {
                break;
            }
        }
    })
    .detach();
    let current = Rc::new(RefCell::new(None::<pm_engine_service::Viewer>));
    let placed = current.clone();
    let main_output = entity.read(cx).main_output.clone();
    let crop = host.borrow().viewer_crop.clone();
    let publish_output: Rc<dyn Fn(pm_engine_service::Output)> = Rc::new(move |output| {
        // Zoomed past its pane, the drawable is a window onto the canvas.
        let output = pm_engine_service::Output {
            crop: crop.get().map(
                |[x, y, canvas_width, canvas_height]| pm_engine_service::Crop {
                    x,
                    y,
                    canvas_width,
                    canvas_height,
                },
            ),
            ..output
        };
        main_output.set(Some(output));
        if let Some(v) = &*placed.borrow() {
            let _ = v.configure(output);
        }
    });
    // A project owns this binding and its layer. Home must not keep the
    // old layer's drawable pool alive through the window-lifetime feed.
    let mut binding = None::<pm_engine_service::layers::OutputBinding>;
    let mut bound_layer = None;
    let weak = entity.downgrade();
    // The viewer's last status line shown (an error, or what a frame leaves
    // out): set when it changes, cleared only while no other message
    // replaced it.
    let mut shown = None::<String>;
    let mut extension_notice = ExtensionNotice::default();
    let mut studio_status = None;
    let mut measured = None::<((f32, f32), Slot)>;
    let mut last_playhead_style = None::<(pm_design::Playhead, u32, u64)>;
    // Where the open edit's timeline has its time, from the panel's corner.
    let mut time_slot = None::<gpui::Bounds<gpui::Pixels>>;
    let mut last_timecode_style = None::<(u64, u32, u32, u32, Option<u32>)>;
    let mut last_playing_event = None::<bool>;
    // The playhead as extensions last heard it (`time`), and when.
    let mut last_time_event = None::<(f64, std::time::Instant)>;
    let mut last_activity_gen = 0u64;
    let activity_gen = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
    let mut last_activity_time = None::<i64>;
    // The display link's next vsync (host seconds): where a playing playhead
    // and timecode will be seen, rather than where the last sample stood.
    let mut vsync = None::<f64>;
    let mut placeholder = None::<Placeholder>;
    cx.spawn(async move|cx| {
        let mut retry = false;
        loop {
            if retry {
                // Yield to input even when the render worker is busy. A
                // paused viewer may have no more display ticks to wake us.
                cx.background_executor().timer(std::time::Duration::from_millis(1)).await;
                retry = false;
                let _ = rx.try_recv();
            } else if rx.recv().await.is_err() {
                break;
            }
            if weak.update(cx, |v,cx| {
                v.sync_easing_preview(cx);
                // A watcher's video, or the editor's own picture.
                let film = flip::shows_film(v);
                let Some(viewer)=&flip::viewer(v).cloned() else{
                    link.set_paused(true); *current.borrow_mut()=None; binding=None; placeholder=None;
                    // A closed project (Home stays in the window) leaves no playhead.
                    if let Some(p)=&mut playhead { p.hide(); p.place_easing(None, NSRect::default()); }
                    unsafe {let _:()=msg_send![&*layers.timecode,setHidden:true];let _:()=msg_send![&*layers.playhead,setHidden:true];let _:()=msg_send![&*viewer_time,setHidden:true];}
                    if let Some(s)=&mut skimmer { s.hide(); }
                    if let Some(m)=&mut audio_meter { m.hide(); }
                    return
                };
                let new_viewer = current.borrow().as_ref().map(|v|v.identity()) != Some(viewer.identity());
                if new_viewer { easing_skim = None; }
                let layer = if film { host.borrow().viewer_layer() } else { host.borrow().own_viewer_layer() };
                let layer_id = foreign_types::ForeignType::as_ptr(&layer) as usize;
                if new_viewer || bound_layer != Some(layer_id) {
                    bound_layer = Some(layer_id);
                    *current.borrow_mut() = Some(viewer.clone());
                    binding = Some(pm_engine_service::layers::OutputBinding::new(
                        &host.borrow().window,
                        layer,
                        publish_output.clone(),
                    ));
                    binding.as_ref().unwrap().sync();
                    // The opening project's last picture stands in until its
                    // first frame, also across a viewer bound again for the
                    // same document before that frame (PM-384).
                    let doc = v.published.as_ref().map(|p| p.snapshot.doc_id);
                    let poster = if film { None } else { v.viewer_poster.take() };
                    // The layer it sits on is the window's, kept across viewers.
                    if !film && !placeholder_kept(placeholder.as_ref().map(|p| p.doc_id), poster.is_some(), doc) {
                        placeholder = poster.zip(doc)
                            .and_then(|(poster, doc)| Placeholder::over(&host.borrow().own_viewer_layer(), &poster, doc, [0., 0., 1., 1.]));
                    }
                    crate::diag::line(serde_json::json!({"placeholder": placeholder.is_some()}));
                    if !film && std::env::var_os("PM_ENGINE_TRACE").is_some() {
                        let _ = viewer.command(pm_protocol::clock::TransportCommand::SetLoop { range: Some(pm_protocol::common::TickRange {
                            start: pm_protocol::common::Ticks::ZERO,
                            end: pm_protocol::common::Ticks::new((v.duration() * pm_protocol::common::TICKS_PER_SECOND as f64) as i64).unwrap_or(pm_protocol::common::Ticks::from_whole_seconds(1))
                        }) });
                    }
                }
                // Only consume the phase after acquiring the snapshot. A
                // newer display tick replaces it while a retry is pending.
                let Some(sample) = viewer.try_playback_tick(*ticks.borrow()) else {
                    retry = true;
                    return;
                };
                if let Some((target, _)) = ticks.borrow_mut().take() {
                    vsync = Some(target);
                }
                let viewer_stamp = sample.stamp;
                let status = &sample.status;
                if !film && status.frame.as_ref().is_some_and(|f| v.published.as_ref().is_some_and(|p| f.stamp.doc_id == p.snapshot.doc_id) && f.gpu_ok && f.completion_host_seconds.is_some()) { v.pro_media.first_frame_ready(); }
                if film == flip::is_on(v) && status.frame.as_ref().is_some_and(|frame| frame.gpu_ok && !frame.stand_ins && viewer_stamp.is_some_and(|stamp| frame.stamp.generation == stamp.generation && frame.stamp.revision == stamp.revision && frame.stamp.doc_id == stamp.doc_id)) {
                    host.borrow_mut().reveal_viewer_raster();
                    if host.borrow_mut().viewer_picture_ready() {
                        let host = host.clone();
                        cx.spawn(async move |_, cx| {
                            // Complete, not yet shown: a few refreshes later it is.
                            cx.background_executor().timer(std::time::Duration::from_millis(120)).await;
                            host.borrow_mut().settle_viewer_picture();
                        }).detach();
                    }
                }
                // Shown only once the viewer's ghost is gone: while the panel
                // shows its ghost (with the same picture, at its own size),
                // both would show, or neither when the ghost's went early.
                if let Some(p) = &placeholder {
                    p.show(!crate::panels::ghost_shows(v, "viewer"));
                }
                if !film {
                    let next_studio_status = (
                        status.studio_render, status.refine_progress, status.export_estimate.clone(),
                        status.effective_quality.to_bits(),
                    );
                    if studio_status.as_ref()!=Some(&next_studio_status) {
                        studio_status=Some(next_studio_status);
                        v.update_builtins(cx);
                    }
                    v.tell_presented(status.frame.as_ref());
                    v.settle_gizmos(status.frame.as_ref());
                    v.watch_still(status.frame.as_ref(), cx);
                    // The front window's restored project is on screen: the
                    // other restored windows open theirs now.
                    if status.frame.as_ref().is_some_and(|f| v.published.as_ref().is_some_and(|p| p.snapshot.doc_id == f.stamp.doc_id)) {
                        v.release_front();
                    }
                    if placeholder.as_ref().is_some_and(|p| status.frame.as_ref().is_some_and(|f| f.stamp.doc_id == p.doc_id)) {
                        placeholder = None;
                        crate::diag::line(serde_json::json!({"placeholder": "first frame"}));
                    }
                    if !status.layer_failures.is_empty() {
                        let contributions = v.extensions.host.as_ref().and_then(|host| host.contributions());
                        record_layer_failures(&mut v.errors.borrow_mut(), &status.layer_failures, |failure| {
                            layer_failure_source(failure, v.published.as_deref(), contributions.as_deref())
                        });
                    }
                }
                // Run through the audio-start wait too: its vsync phase places the start.
                link.set_paused(!status.wants_display);
                if !film {
                    // One readable line; a longer report goes to Window ▸ Error Log.
                    let line=status.error.as_ref().map(|e|{
                        let (first,rest)=e.split_once('\n').unwrap_or((e,""));
                        if rest.trim().is_empty() { format!("Viewer: {first}") } else {
                            crate::error_log::shared(cx).borrow_mut().push("Viewer",e);
                            format!("Viewer: {first} Details are in Window ▸ Error Log.")
                        }
                    }).or_else(|| extension_notice.line(status))
                        .or_else(|| failures_line(status, v.published.as_deref()))
                        .or_else(|| status.notice());
                    if line!=shown {
                        // Layers newly left out (or back): Properties marks them.
                        v.update_builtins(cx);
                        match &line {
                            Some(text)=>{v.message=text.clone();cx.notify();}
                            None if shown.as_ref()==Some(&v.message)=>{v.message.clear();cx.notify();}
                            None=>{}
                        }
                        shown=line;
                    }
                    let time = status.clock.map_or(0., |clock| {
                        clock.media_time.get() as f64 / pm_protocol::common::TICKS_PER_SECOND as f64
                    });
                    v.tick_builtins_at(sample.playing, time, cx);
                }
                let scale=v.host.borrow().window.backingScaleFactor();
                let mut playing_now = sample.playing;
                if !film {
                    if let Some(clock) = status.clock {
                        playing_now = v.watch_run(&clock, &sample);
                        v.flush_change_cards(cx);
                        v.sync_popout(&clock);
                        v.sync_studio_pane_clock(&clock);
                    }
                    v.sync_studio_panes(cx);
                }
                let clock = if flip::is_on(v) {
                    flip::tick(v, &sample, status.clock, cx)
                } else {
                    flip::own_drew(v, &sample);
                    status.clock
                };
                let (length, rate) = flip::measures(v);
                if let Some(clock)=clock {
                    // Shuttling is a run too: the live timecode shows at every speed.
                    let playing=status.wants_display && clock.state!=pm_protocol::clock::TransportState::Stopped;
                    if !film { v.sync_easing_skim(&mut easing_skim, playing || playing_now, cx); }
                    let cur_ticks = clock.media_time.get();
                    if playing_now || last_activity_time != Some(cur_ticks) {
                        last_activity_time = Some(cur_ticks);
                        last_activity_gen = last_activity_gen.wrapping_add(1);
                        activity_gen.store(last_activity_gen, std::sync::atomic::Ordering::Release);
                        if !playing_now {
                            let expected = last_activity_gen;
                            let gen_ref = activity_gen.clone();
                            cx.spawn(async move |this, cx| {
                                cx.background_executor()
                                    .timer(std::time::Duration::from_secs(3))
                                    .await;
                                if gen_ref.load(std::sync::atomic::Ordering::Acquire) != expected {
                                    return;
                                }
                                let _ = this.update(cx, |v, _| {
                                    if v.playing() {
                                        return;
                                    }
                                    if let Some(runtime) = &v.builtins.runtime {
                                        runtime.memory_pressure();
                                    }
                                    if let Some(host) = &v.extensions.host {
                                        host.memory_pressure();
                                    }
                                    pm_engine_service::memory::pressure_relief();
                                });
                            })
                            .detach();
                        }
                    }
                    if !film && last_playing_event != Some(playing_now) {
                        last_playing_event = Some(playing_now);
                        if let Some(runtime) = &v.builtins.runtime {
                            let seconds = clock.media_time.get() as f64
                                / pm_protocol::common::TICKS_PER_SECOND as f64;
                            runtime.emit_event(
                                "playback",
                                &serde_json::json!({
                                    "playing": playing_now,
                                    "time": seconds,
                                    "rate": clock.rate.num as f64 / clock.rate.den.max(1) as f64,
                                }),
                            );
                        }
                        if !playing_now {
                            let expected = last_activity_gen;
                            let gen_ref = activity_gen.clone();
                            cx.spawn(async move |this, cx| {
                                cx.background_executor()
                                    .timer(std::time::Duration::from_secs(3))
                                    .await;
                                if gen_ref.load(std::sync::atomic::Ordering::Acquire) != expected {
                                    return;
                                }
                                let _ = this.update(cx, |v, _| {
                                    if v.playing() {
                                        return;
                                    }
                                    if let Some(runtime) = &v.builtins.runtime {
                                        runtime.memory_pressure();
                                    }
                                    if let Some(host) = &v.extensions.host {
                                        host.memory_pressure();
                                    }
                                    pm_engine_service::memory::pressure_relief();
                                });
                            })
                            .detach();
                        }
                    }
                    // The playhead for extensions (`events.on("time")`): about
                    // thirty times a second while it moves, and wherever it
                    // lands when stopped, so a panel never polls for it.
                    let seconds = clock.media_time.get() as f64
                        / pm_protocol::common::TICKS_PER_SECOND as f64;
                    let due = match last_time_event {
                        None => true,
                        Some((at, when)) => {
                            (seconds - at).abs() > 1e-6
                                && (!playing_now || when.elapsed() >= std::time::Duration::from_millis(33))
                        }
                    };
                    if due && !film && let Some(runtime) = &v.builtins.runtime {
                        last_time_event = Some((seconds, std::time::Instant::now()));
                        runtime.emit_event("time", &serde_json::json!({ "time": seconds, "playing": playing_now }));
                    }
                    // Playing, the head and timecode show the time at the vsync this
                    // tick lands on. A sample's own time only moves when a new one
                    // arrives, so a late sample held the head a frame, then jumped two.
                    // Never before the sample itself (a run's pre-roll is ahead).
                    // Scrubbing the ruler, the head and timecode stand where the
                    // pointer asked, each refresh: the viewer's clock lands with
                    // its picture, which may come later (PM-310).
                    let clock=scrub_shown(clock,playing,(v.builtins.scrubbing && !flip::is_on(v)).then_some(v.builtins.scrub_time).flatten());
                    let at=shown_at(&clock,vsync,playing);
                    let head_time=clock.media_time_at(at);
                    let fraction=(head_time.get()as f64/pm_protocol::common::TICKS_PER_SECOND as f64/length).clamp(0.,1.);
                    // One transaction for the engine's layer feed and this placement.
                    // The feed sets the playhead layer to a 1×1 progress frame; committed
                    // apart, a vsync between the two showed the head as that dot (gone).
                    unsafe {
                        let _:()=msg_send![objc2::class!(CATransaction),begin];
                        let _:()=msg_send![objc2::class!(CATransaction),setDisableActions:true];
                    }
                    let _=layers.update(MainThreadMarker::new().unwrap(),&clock,at,rate,fraction,std::array::from_fn(|i|status.levels.as_ref().and_then(|l|l.master.peak.get(i)).copied().unwrap_or(0.) as f64));
                    let timeline=flip::timeline(v).cloned();
                    let host=v.host.borrow();
                    let height=host.gpui.bounds().size.height;
                    let metrics=host.tokens.metrics;
                    unsafe {
                        let colors=&host.tokens.colors;
                        let style = if v.published.as_ref().is_some_and(|p|
                            v.builtins.timeline_style_scope.as_ref().is_some_and(|(doc, _)| *doc == p.snapshot.doc_id)) {
                            v.builtins.timecode_style
                        } else { Default::default() };
                        let size = style.size.unwrap_or_else(|| v.builtins.timeline_chrome.timecode_size
                            .map(|n| n as f32).unwrap_or(host.tokens.typography.timecode));
                        let weight = style.weight.unwrap_or(500.);
                        let foreground = style.color.unwrap_or(colors.text);
                        let timecode_style_key = (scale.to_bits(), size.to_bits(), weight.to_bits(),
                            foreground, style.background);
                        if last_timecode_style != Some(timecode_style_key) {
                            last_timecode_style = Some(timecode_style_key);
                            let fg = cg!(foreground);
                            let bg = crate::playhead::colour(style.background.unwrap_or(colors.panel),
                                if style.background.is_some() { 1. } else { 0. });
                            let font_size = size as f64;
                            let font = timecode_font(size, weight);
                            let font_ref = objc2::rc::Retained::as_ptr(&font) as *const std::ffi::c_void;
                            let _:()=msg_send![&*layers.timecode,setFont:font_ref];
                            let _:()=msg_send![&*viewer_time,setFont:font_ref];
                            let _:()=msg_send![&*layers.timecode,setContentsScale:scale];
                            let _:()=msg_send![&*layers.timecode,setFontSize:font_size];
                            // The text ink, as the paused readout (the accent marks the playhead alone).
                            let _:()=msg_send![&*layers.timecode,setForegroundColor:&*fg];
                            // A clear ground over the translucent header. The time is this
                            // layer's paused too: the panel hears play start and stop only
                            // later, so trading the readout back and forth showed both times
                            // at once, or neither. Only the open time field takes its place.
                            let _:()=msg_send![&*layers.timecode,setBackgroundColor:&*bg];
                            let _:()=msg_send![&*viewer_time,setContentsScale:scale];
                            let _:()=msg_send![&*viewer_time,setFontSize:font_size];
                            let _:()=msg_send![&*viewer_time,setForegroundColor:&*fg];
                            let _:()=msg_send![&*viewer_time,setBackgroundColor:&*bg];
                        }
                        // The head draws in the timeline's own tokens (its scopes, a
                        // look's playhead and the timeline chrome), as paused.
                        let scoped;
                        let timeline_tokens = match &v.builtins.timeline_tokens {
                            Some(t) => t,
                            None => { scoped = host.tokens.panel("timeline"); &scoped }
                        };
                        let style_key = (
                            timeline_tokens.playhead(),
                            timeline_tokens.metrics.border.to_bits(),
                            scale.to_bits(),
                        );
                        if last_playhead_style != Some(style_key) {
                            last_playhead_style = Some(style_key);
                            if let Some(p)=&playhead { p.style(timeline_tokens, scale); }
                        }
                        let geometry=v.builtins.timeline_place;
                        let seconds=head_time.get()as f64/pm_protocol::common::TICKS_PER_SECOND as f64;
                        // Both indicators sample the same presentation time, including
                        // reverse playback, looping and the display link's lookahead.
                        let easing = timeline.as_ref().and_then(|t| {
                            t.update(cx, |t, cx| {
                                if playing { t.follow_playhead(seconds, cx); }
                                t.easing_playback(seconds, playing, cx)
                            })
                        });
                        let bounds = NSRect::new(NSPoint::new(0., 0.), NSSize::new(host.gpui.bounds().size.width, height));
                        if let Some(p) = &mut playhead {
                            p.place_easing(geometry.and(easing), bounds);
                        }
                        if let Some(over) = &mut overlay {
                            let picker = v.builtins.natives.cover().map(|at| (at, metrics.popover_radius));
                            let timeline = timeline.as_ref().map(|t| t.read(cx).covers());
                            let covers: Vec<_> = timeline.into_iter().flatten().chain(picker).collect();
                            over.uncover(&covers, bounds);
                        }
                        let (pps,scroll_time,column)=timeline.as_ref().map_or((100.,0.,0.),|t|t.read(cx).time_mapping());
                        // The playhead ends where the tracks do, above the bottom bar.
                        let bar=timeline.as_ref().map_or(0.,|t|t.read(cx).bar_height()) as f32;
                        // Through an open ghost's room, as the tracks draw.
                        let offset=timeline.as_ref().map_or(column+(seconds-scroll_time)*pps,|t|t.read(cx).shown_x(seconds));
                        let viewer_header_hidden = v.builtins.hidden_panel_headers.contains("viewer")
                            || pm_shell::view::panel_header_hidden(&v.extensions.v4_header_mods, "viewer");
                        let viewer_bar=v.builtins.viewer_place.filter(|_| !viewer_header_hidden);
                        let text:*mut AnyObject=msg_send![&*layers.timecode,string];
                        let _:()=msg_send![&*viewer_time,setString:text];
                        // With a timeline on screen its head shows the time: the viewer shows none.
                        let _:()=msg_send![&*viewer_time,setHidden:!viewer_readout_shown(viewer_bar.is_some(),viewer_header_hidden,playing,geometry.is_some()||v.timeline_shown==Some(true))];
                        let head_shown=geometry.is_some_and(|(r,_)|offset>=column&&offset<=r.w as f64);
                        let _:()=msg_send![&*layers.playhead,setHidden:!head_shown];
                        // Measured once per timecode size, never per tick.
                        if measured.as_ref().is_none_or(|(key,_)|*key!=(size,weight)) {
                            measured=Some(((size,weight),styled_timecode_slot(&host.tokens, size, weight)));
                        }
                        let slot=&measured.as_ref().unwrap().1;
                        let timecode = if column <= 0.5 {
                            None
                        } else {
                            geometry.and_then(|(r, _)| {
                                let head = gpui::point(gpui::px(r.x), gpui::px(r.y));
                                // A watcher's timeline has no slot of its own: the time stays where the
                                // open edit's shows it, as far as the outline is wide enough.
                                if crate::review::flip::is_on(v) {
                                    let slot_at = time_slot? + head;
                                    return (f32::from(slot_at.left()) + slot.w <= r.x + column as f32).then_some(slot_at);
                                }
                                let at = v.builtins.views.get("timeline")?.read(cx)
                                    .timeline_timecode_bounds(gpui::px(r.x + r.w), gpui::px(slot.w));
                                time_slot = at.map(|at| at - head);
                                at
                            })
                        };
                        let _:()=msg_send![&*layers.timecode,setHidden:timecode.is_none()];
                        if let Some(bounds) = timecode {
                            let left = (f32::from(bounds.center().x) - slot.w / 2.)
                                .max(f32::from(bounds.left()));
                            let top = f32::from(bounds.center().y) - slot.h / 2.;
                            let _:()=msg_send![&*layers.timecode,setFrame:NSRect::new(
                                NSPoint::new(left as f64,height-(top+slot.h) as f64),
                                NSSize::new(slot.w as f64,slot.h as f64))];
                        }
                        if let Some(b)=viewer_bar {
                            let top=b.y+(metrics.header-slot.h)/2.;
                            let _:()=msg_send![&*viewer_time,setFrame:NSRect::new(NSPoint::new((b.x+metrics.inset) as f64,height-(top+slot.h) as f64),NSSize::new(slot.w as f64,slot.h as f64))];
                        }
                        if geometry.is_none() && let Some(p)=&mut playhead { p.hide(); }
                        if let Some((r,y))=geometry {
                            // It runs to the panel's foot, short of it only where
                            // the panel's own corner curves in.
                            let corner=offset>(r.w-metrics.inset)as f64;
                            let foot=bar.max(if corner { metrics.inset } else { metrics.border });
                            let tall=(r.h-y-foot).max(0.) as f64;
                            if let Some(p)=&mut playhead {
                                if head_shown {
                                    p.place(r.x as f64+offset,height-(r.y+r.h-foot)as f64,tall,timeline_tokens.metrics.ruler as f64,timeline_tokens);
                                    // The Value Graph's readouts ride on the head (v1).
                                    let marks=timeline.as_ref().map(|t|t.read(cx).graph_marks(seconds)).unwrap_or_default();
                                    p.marks(&marks,height,scale,&host.tokens);
                                }
                                else { p.hide(); }
                            }
                        }
                        // The skimmer, as the head: outside GPUI, so a scroll under a
                        // resting pointer moves the time under it with no panel draw.
                        let skim=timeline.as_ref().and_then(|t|t.read(cx).skimmer_mark());
                        if let Some(s)=&mut skimmer {
                            match (geometry,skim) {
                                (Some((r,y)),Some((x,code)))=>s.place(r.x as f64+x,(r.y+y) as f64,(r.y+r.h) as f64,&code,height,scale,&host.tokens),
                                _=>s.hide(),
                            }
                        }
                        if let Some(m)=&mut audio_meter {
                            if let Some(t)=&timeline {
                                let covered = geometry.zip(t.read(cx).audio_meter_place()).is_some_and(|((r, y), place)| {
                                    let area = gpui::Bounds::new(
                                        gpui::point(gpui::px(r.x + place.x as f32), gpui::px(r.y + y + place.y as f32)),
                                        gpui::size(gpui::px(place.width as f32), gpui::px(place.height as f32)),
                                    );
                                    v.builtins.views.get("timeline").is_some_and(|view| view.read(cx).head_control_over(area))
                                });
                                t.update(cx, |t, cx| {
                                    t.set_native_audio_meter(true);
                                    t.set_audio_meter_covered(covered, cx);
                                });
                                let (meter_rect, reset_gen) = {
                                    let t = t.read(cx);
                                    (t.audio_meter_rect(), t.audio_meter_reset_gen())
                                };
                                let place = geometry.zip(meter_rect).map(|((r, y), rect)| {
                                    (r.x as f64 + rect.x, (r.y + y) as f64 + rect.y)
                                });
                                let peaks = status.levels.as_ref().map(|l| {
                                    std::array::from_fn(|i| {
                                        l.master.peak.get(i).or(l.master.peak.first()).copied().unwrap_or(0.) as f64
                                    })
                                });
                                m.update(place, height, peaks, playing, reset_gen);
                            } else {
                                m.hide();
                            }
                        }
                        let _:()=msg_send![objc2::class!(CATransaction),commit];
                    }
                } else {
                    if let Some(p)=&mut playhead { p.place_easing(None, NSRect::default()); }
                    if v.builtins.timeline_place.is_some() { return; }
                    // No clock yet (or none any more): still nothing of a
                    // timeline that is not on screen.
                    unsafe {let _:()=msg_send![&*layers.timecode,setHidden:true];}
                    if let Some(p)=&mut playhead { p.hide(); }
                    if let Some(s)=&mut skimmer { s.hide(); }
                    if let Some(m)=&mut audio_meter { m.hide(); }
                }
            }).is_err(){break;}
        }
        drop(playhead);
        drop(skimmer);
        drop(audio_meter);
        drop(overlay);
        unsafe {let _:()=msg_send![&*layers.timecode,removeFromSuperlayer];let _:()=msg_send![&*layers.playhead,removeFromSuperlayer];let _:()=msg_send![&*viewer_time,removeFromSuperlayer];}
    }).detach();
}

#[cfg(test)]
mod outline_tests {
    #[test]
    fn frame_outline_never_triggers_implicit_transition_on_viewer_layer() {
        use objc2::{msg_send, rc::Retained, runtime::AnyObject};
        let parent: Retained<AnyObject> =
            unsafe { Retained::from_raw(msg_send![objc2::class!(CALayer), new]).unwrap() };
        let parent_ptr = Retained::as_ptr(&parent) as *mut AnyObject;
        let mut outline = super::FrameOutline::default();

        // Hidden outline before creation must not touch the viewer layer's sublayers.
        outline.show_on(parent_ptr, false, 0x333333, 1.);
        assert!(outline.layer.is_none());
        let keys: *mut AnyObject = unsafe { msg_send![&*parent, animationKeys] };
        assert!(keys.is_null(), "hidden FrameOutline triggered animations");

        // Showing and dropping the outline must not attach a CoreAnimation
        // `transition` fade to the viewer Metal layer.
        outline.show_on(parent_ptr, true, 0x333333, 1.);
        assert!(outline.layer.is_some());
        let keys: *mut AnyObject = unsafe { msg_send![&*parent, animationKeys] };
        assert!(keys.is_null(), "FrameOutline::show triggered implicit transition");

        drop(outline);
        let keys: *mut AnyObject = unsafe { msg_send![&*parent, animationKeys] };
        assert!(keys.is_null(), "FrameOutline::drop triggered implicit transition");
    }
}
