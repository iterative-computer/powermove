//! V8 to WebKit, through the production host and page. Runs on the process main
//! thread with no window, activation or Dock icon, so it never takes focus.
#[cfg(target_os = "macos")]
mod mac {
    use objc2::{MainThreadMarker, MainThreadOnly, runtime::AnyObject};
    use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy, NSEventMask};
    use objc2_foundation::{NSDate, NSDefaultRunLoopMode, NSError, NSString};
    use pm_compat_host::*;
    use pm_compat_runner::{
        PAGE_BUNDLE,
        host::{ExtensionHost, HostConfig},
    };
    use pm_kernel::{KernelActor, KernelConfig, OpenSource};
    use serde_json::{Value, json};
    use std::{
        cell::RefCell,
        fs,
        rc::Rc,
        sync::{Arc, mpsc},
        time::{Duration, Instant},
    };
    struct Page(mpsc::Sender<Value>, RefCell<Vec<HostEvent>>);
    impl SyncHandler for Page {
        fn event(&self, event: HostEvent) {
            self.1.borrow_mut().push(event);
        }
        fn remote_dom(&self, payload: Value) -> Result<()> {
            self.0.send(payload).map_err(|_| Error::StaleGeneration)
        }
    }
    const EXTENSION: &str = "
        export default function(api){
          api.panels.register({id:'synthetic.panel',title:'Synthetic',build(root){
            const input=document.createElement('input');input.id='name';
            const out=document.createElement('output');out.id='echo';out.textContent=api.project.get().name;
            const canvas=document.createElement('canvas');canvas.id='art';canvas.width=4;canvas.height=4;
            const x=canvas.getContext('2d');x.fillStyle='#ff0000';x.fillRect(0,0,4,4);
            input.addEventListener('input',()=>{out.textContent=input.value;if(input.value==='open modal')openModal()});
            // ui.modal: its body is a sheet's own document, its input and actions this realm's.
            const openModal=()=>{const field=document.createElement('input');field.id='modal-name';
              field.addEventListener('input',()=>{out.textContent='modal '+field.value});
              PM.modal({title:'Check',body:field,actions:[{label:'Done',pri:true,run:()=>{out.textContent='action ran'}}],
                onClose:()=>{out.textContent+=' and closed'}})};
            root.append(input,out,canvas);
          }});
        }";
    const STORE_EXTENSION: &str = "
        export default function(api){
          api.panels.register({id:'view',title:'Confined',build(root){
            const input=document.createElement('input');input.id='store-name';
            const out=document.createElement('output');out.id='store-echo';out.textContent='confined '+(typeof PM);
            input.addEventListener('input',()=>{out.textContent=input.value});
            root.append(input,out);
          }});
        }";
    /// PM-378: once an extension makes a viewer stage, the page over the
    /// viewer takes the panels' ground in the panels' bodies only; the stage
    /// shows the viewer through it (filled, a #808080 solid read #383838).
    pub fn stage_ground() -> std::result::Result<(), Box<dyn std::error::Error>> {
        let mtm = MainThreadMarker::new().ok_or("main thread")?;
        NSApplication::sharedApplication(mtm).setActivationPolicy(NSApplicationActivationPolicy::Prohibited);
        let (feedback, _messages) = mpsc::channel();
        let page = Rc::new(Page(feedback, RefCell::new(vec![])));
        let mut web = MacDomHost::new_remote_dom(
            mtm,
            Trust::Trusted,
            page,
            &mut StoreDataStores::default(),
            PAGE_BUNDLE,
        )?;
        let viewport = Rect::new(0., 0., 640., 480.);
        let (panel, stage) = (Rect::new(0., 0., 200., 480.), Rect::new(200., 0., 440., 480.));
        web.set_regions_with_transparent_overlays(vec![panel], vec![stage])?;
        web.set_fill(Some([0.12, 0.12, 0.13, 0.72]));
        web.present(viewport)?;
        assert!(web.ground_covers(100., 240.), "the panel's body has no ground");
        for (x, y) in [(420., 240.), (201., 1.), (639., 479.)] {
            assert!(!web.ground_covers(x, y), "the ground covers the stage at {x},{y}");
        }
        // With no stage the ground still stops at the panels.
        web.set_regions_with_transparent_overlays(vec![panel], vec![])?;
        web.present(viewport)?;
        assert!(web.ground_covers(100., 240.) && !web.ground_covers(420., 240.));
        println!("stage_ground: ok");
        Ok(())
    }
    /// A page already open lays text out in the face it was last given: a
    /// project's new font takes the place of the one before, and one the
    /// project has no more goes.
    pub fn page_fonts() -> std::result::Result<(), Box<dyn std::error::Error>> {
        let mtm = MainThreadMarker::new().ok_or("main thread")?;
        let app = NSApplication::sharedApplication(mtm);
        app.setActivationPolicy(NSApplicationActivationPolicy::Prohibited);
        let (feedback, _messages) = mpsc::channel();
        let page = Rc::new(Page(feedback, RefCell::new(vec![])));
        let mut web = MacDomHost::new_remote_dom(
            mtm,
            Trust::Trusted,
            page.clone(),
            &mut StoreDataStores::default(),
            PAGE_BUNDLE,
        )?;
        web.create(PanelSpec {
            id: 1,
            label: "Extension panels".into(),
        })?;
        let viewport = Rect::new(0., 0., 640., 480.);
        web.attach(
            1,
            PanelSlot {
                bounds: viewport,
                clip: viewport,
            },
        )?;
        web.present(viewport)?;
        let until = |what: &str, done: &mut dyn FnMut() -> bool| {
            let deadline = Instant::now() + Duration::from_secs(20);
            while !done() {
                if Instant::now() > deadline {
                    return Err(format!("never: {what}"));
                }
                let next = NSDate::dateWithTimeIntervalSinceNow(0.01);
                objc2_foundation::NSRunLoop::mainRunLoop().runUntilDate(&next);
            }
            Ok(())
        };
        let mut width = |face: Option<Vec<u8>>| -> std::result::Result<f64, String> {
            let faces = face.map(|bytes| PageFace {
                family: "Recorder Test".into(),
                weight: 400,
                italic: false,
                bytes: bytes.into(),
            });
            let faces = faces.into_iter().map(|f| (f.key(), f)).collect();
            page.1.borrow_mut().clear();
            web.set_fonts(&faces).map_err(|e| e.to_string())?;
            until("the page has the faces", &mut || {
                (page.1.borrow().iter()).any(|e| matches!(e, HostEvent::FontsLoaded(_)))
            })?;
            let script = "(()=>{const s=document.createElement('span');\
                s.style.cssText='position:absolute;white-space:pre;font:100px \"Recorder Test\"';\
                s.textContent='ABBA';document.body.append(s);\
                const width=s.getBoundingClientRect().width;s.remove();return String(width)})()";
            let said = Rc::new(RefCell::new(None));
            let answer = block2::RcBlock::new({
                let said = said.clone();
                move |value: *mut AnyObject, error: *mut NSError| {
                    // SAFETY: WebKit passes each as an object or nil.
                    let text = unsafe { value.as_ref() }.and_then(|v| v.downcast_ref::<NSString>());
                    let error = unsafe { error.as_ref() };
                    let width = text.and_then(|t| t.to_string().parse::<f64>().ok());
                    *said.borrow_mut() = Some(width.ok_or_else(|| format!("{error:?}")));
                }
            });
            let script = NSString::from_str(script);
            unsafe {
                web.web_view()
                    .evaluateJavaScript_completionHandler(&script, Some(&answer));
            }
            until("the text is measured", &mut || said.borrow().is_some())?;
            let width = said.borrow_mut().take().unwrap()?;
            Ok(width)
        };
        let font = include_bytes!("../../recorder/tests/fixtures/recorder-test.ttf").to_vec();
        // The same font with every glyph half the size.
        let mut halved = font.clone();
        let head = (12..)
            .step_by(16)
            .find(|&at| &font[at..at + 4] == b"head")
            .map(|at| u32::from_be_bytes(font[at + 8..at + 12].try_into().unwrap()) as usize)
            .unwrap();
        let em = u16::from_be_bytes([font[head + 18], font[head + 19]]);
        halved[head + 18..head + 20].copy_from_slice(&(em * 2).to_be_bytes());

        let one = width(Some(font))?;
        let two = width(Some(halved))?;
        assert!(two > 0. && (two * 2. - one).abs() < 1., "{one} then {two}");
        let none = width(None)?;
        assert!(none != one && none != two, "{none}, the page's own font");
        println!("page_fonts: ok ({one}, {two}, {none})");
        Ok(())
    }
    /// A Store helper's view: its closures in the confined process, its document
    /// in a WebKit page of its own.
    fn store_view(
        app: &NSApplication,
        mtm: MainThreadMarker,
        host: &ExtensionHost,
    ) -> std::result::Result<(), Box<dyn std::error::Error>> {
        const ID: &str = "synthetic-view";
        const PANEL_ID: &str = "synthetic-view.view";
        let deadline = Instant::now() + Duration::from_secs(30);
        let session = loop {
            if let Some(session) = host.store_session(ID) {
                break session;
            }
            if Instant::now() > deadline {
                return Err(format!("no Store session: {:?}", host.records()).into());
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        let (feedback, messages) = mpsc::channel();
        let page = Rc::new(Page(feedback, RefCell::new(vec![])));
        let mut web = MacDomHost::new_store_remote_dom(
            mtm,
            &session,
            page.clone(),
            &mut StoreDataStores::default(),
            PAGE_BUNDLE,
        )?;
        web.create(PanelSpec {
            id: 1,
            label: "Confined".into(),
        })?;
        let viewport = Rect::new(0., 0., 640., 480.);
        web.attach(
            1,
            PanelSlot {
                bounds: viewport,
                clip: viewport,
            },
        )?;
        web.present(viewport)?;
        // Files dragged over the window are the native panels' (and the
        // window's own drop): the shared page never takes a drag, even when
        // WebKit registers it again (as it does joining a window or loading).
        assert_eq!(
            web.web_view().registeredDraggedTypes().count(),
            0,
            "the page is a drag destination"
        );
        web.web_view()
            .registerForDraggedTypes(&objc2_foundation::NSArray::from_slice(&[unsafe {
                objc2_app_kit::NSPasteboardTypeFileURL
            }]));
        assert_eq!(
            web.web_view().registeredDraggedTypes().count(),
            0,
            "the page registered for file drags"
        );
        // The helper run this page draws, as the app reads it from contributions.
        let view = loop {
            let view = host.contributions().and_then(|c| {
                c["panels"]
                    .as_array()?
                    .iter()
                    .find(|p| p["id"] == PANEL_ID)?["view"]
                    .as_u64()
            });
            if let Some(view) = view {
                break view;
            }
            if Instant::now() > deadline {
                return Err("no Store panel contribution".into());
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        let sink = host.store_page_sink(ID, view);
        let (mut ready, mut opened, mut stage, mut ticket) = (false, false, 0, None);
        while Instant::now() < deadline {
            if let Some(event) = app.nextEventMatchingMask_untilDate_inMode_dequeue(
                NSEventMask::Any,
                Some(&NSDate::dateWithTimeIntervalSinceNow(0.005)),
                unsafe { NSDefaultRunLoopMode },
                true,
            ) {
                app.sendEvent(&event);
            }
            for event in page.1.borrow_mut().drain(..) {
                match event {
                    HostEvent::Ready { .. } => ready = true,
                    HostEvent::Failure(reason) => return Err(reason.into()),
                    _ => (),
                }
            }
            while let Ok(message) = messages.try_recv() {
                sink(message);
            }
            if ready && !opened {
                host.set_panel(PANEL_ID, true);
                host.place_panel(PANEL_ID, Some([10., 20., 300., 200.]));
                opened = true;
            }
            if ready {
                let mut batches = host.take_store_batches(ID, view);
                while let Some(batch) = batches.front() {
                    match batch.present(&mut web) {
                        Ok(()) => {
                            batches.pop_front();
                        }
                        Err(Error::Backpressure) => break,
                        Err(error) => return Err(error.into()),
                    }
                }
                host.return_store_batches(ID, view, batches);
            }
            if let Some(reply) = ticket.as_ref().and_then(CaptureTicket::try_take) {
                ticket = None;
                let text = reply.unwrap_or(Value::Null);
                match stage {
                    0 if text == "confined undefined" => {
                        println!("store_panel_rendered_in_its_own_webkit_page=1");
                        stage = 1;
                        unsafe {
                            web.web_view().evaluateJavaScript_completionHandler(
                                &NSString::from_str("const i=document.querySelector('#store-name');i.value='typed in Store';i.dispatchEvent(new InputEvent('input',{bubbles:true}));0"),
                                None,
                            );
                        }
                    }
                    1 if text == "typed in Store" => {
                        println!("store_event_ran_confined_closure=1");
                        // Still none once the page has loaded and run.
                        assert_eq!(
                            web.web_view().registeredDraggedTypes().count(),
                            0,
                            "the loaded page became a drag destination"
                        );
                        web.destroy(1)?;
                        return Ok(());
                    }
                    _ => (),
                }
            }
            if ready && opened && ticket.is_none() {
                ticket = web.inspect_capture(1, "#store-echo", false).ok();
            }
        }
        Err(format!("Store view timed out at stage {stage}, ready={ready}").into())
    }
    pub fn run() -> std::result::Result<(), Box<dyn std::error::Error>> {
        let mtm = MainThreadMarker::new().ok_or("main thread required")?;
        let app = NSApplication::sharedApplication(mtm);
        app.setActivationPolicy(NSApplicationActivationPolicy::Prohibited);
        app.finishLaunching();
        let root = tempfile::tempdir()?;
        let directory = root.path().join("extensions/synthetic-dom");
        fs::create_dir_all(&directory)?;
        fs::write(
            directory.join("manifest.json"),
            json!({"id":"synthetic-dom","name":"Synthetic","version":"1.0.0","apiVersion":3})
                .to_string(),
        )?;
        fs::write(directory.join("index.js"), EXTENSION)?;
        fs::write(
            directory.join("manifest.json"),
            json!({"id":"synthetic-dom","name":"Synthetic","version":"1.0.0","apiVersion":3,"entry":"index.js"})
                .to_string(),
        )?;
        let store = root.path().join("extensions/synthetic-view");
        fs::create_dir_all(&store)?;
        fs::write(
            store.join("manifest.json"),
            json!({"id":"synthetic-view","name":"Confined","version":"1.0.0","apiVersion":3,"entry":"index.js","contributes":["panels"]})
                .to_string(),
        )?;
        fs::write(store.join("index.js"), STORE_EXTENSION)?;
        fs::write(
            store.join(".powermove-store.json"),
            json!({"repoId":"r","releaseId":"synthetic"}).to_string(),
        )?;
        let actor = KernelActor::spawn(KernelConfig::default());
        let kernel = actor.handle();
        let initial = pm_compat_runner::initial();
        let document = pm_model::json::parse(&initial["document"].to_string())
            .map_err(|_| "synthetic document")?;
        std::thread::scope(|scope| {
            let k = kernel.clone();
            scope
                .spawn(move || k.open("window", OpenSource::Untitled(document)).wait())
                .join()
        })
        .map_err(|_| "open panicked")?
        .ok_or("kernel stopped")?
        .map_err(|e| e.to_string())?;
        let host = ExtensionHost::start(HostConfig {
            kernel: kernel.clone(),
            project: "window".into(),
            roots: vec![root.path().join("extensions")],
            cache: root.path().join("cache"),
            owner: None,
            text: None,
            wake: Arc::new(|| ()),
            frames: None,
            rasters: None,
            clipboard: None,
            vars: None,
        });
        let (feedback, messages) = mpsc::channel();
        let page = Rc::new(Page(feedback, RefCell::new(vec![])));
        let mut web = MacDomHost::new_remote_dom(
            mtm,
            Trust::Trusted,
            page.clone(),
            &mut StoreDataStores::default(),
            PAGE_BUNDLE,
        )?;
        web.create(PanelSpec {
            id: 1,
            label: "Extension panels".into(),
        })?;
        let viewport = Rect::new(0., 0., 640., 480.);
        web.attach(
            1,
            PanelSlot {
                bounds: viewport,
                clip: viewport,
            },
        )?;
        web.present(viewport)?;
        // Files dragged over the window are the native panels' (and the
        // window's own drop): the shared page never takes a drag, even when
        // WebKit registers it again (as it does joining a window or loading).
        assert_eq!(
            web.web_view().registeredDraggedTypes().count(),
            0,
            "the page is a drag destination"
        );
        web.web_view()
            .registerForDraggedTypes(&objc2_foundation::NSArray::from_slice(&[unsafe {
                objc2_app_kit::NSPasteboardTypeFileURL
            }]));
        assert_eq!(
            web.web_view().registeredDraggedTypes().count(),
            0,
            "the page registered for file drags"
        );
        let deadline = Instant::now() + Duration::from_secs(30);
        // The page belongs to one realm generation, as in the app.
        while host.view() == 0 {
            if Instant::now() > deadline {
                return Err("no realm".into());
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let view = host.view();
        let sink = host.page_sink(view);
        let mut ready = false;
        let mut opened = false;
        let mut stage = 0;
        let mut ticket = None;
        // An agent's read and capture of the panel (`get_panel_state`, `capture_panel`).
        let mut read: Option<CaptureTicket<Value>> = None;
        let mut png: Option<CaptureTicket<Vec<u8>>> = None;
        let script_in = |web: &objc2_web_kit::WKWebView, source: &str| unsafe {
            web.evaluateJavaScript_completionHandler(&NSString::from_str(source), None);
        };
        let script = |web: &MacDomHost, source: &str| script_in(web.web_view(), source);
        while Instant::now() < deadline {
            if let Some(event) = app.nextEventMatchingMask_untilDate_inMode_dequeue(
                NSEventMask::Any,
                Some(&NSDate::dateWithTimeIntervalSinceNow(0.005)),
                unsafe { NSDefaultRunLoopMode },
                true,
            ) {
                app.sendEvent(&event);
            }
            for event in page.1.borrow_mut().drain(..) {
                match event {
                    HostEvent::Ready { .. } => ready = true,
                    HostEvent::Failure(reason) => return Err(reason.into()),
                    _ => (),
                }
            }
            while let Ok(message) = messages.try_recv() {
                sink(message);
            }
            if host.is_ready() && !opened {
                host.set_panel("synthetic.panel", true);
                host.place_panel("synthetic.panel", Some([10., 20., 300., 200.]));
                opened = true;
            }
            if ready {
                let mut batches = host.take_batches(view);
                while let Some(batch) = batches.front() {
                    match batch.present(&mut web) {
                        Ok(()) => {
                            batches.pop_front();
                        }
                        Err(Error::Backpressure) => break,
                        Err(error) => return Err(error.into()),
                    }
                }
                host.return_batches(view, batches);
                for frame in host.take_canvases() {
                    web.present_canvas(1, &frame)?;
                }
            }
            if let Some(reply) = ticket.as_ref().and_then(CaptureTicket::try_take) {
                ticket = None;
                // The node appears only once its batch applied: keep polling.
                let text = reply.unwrap_or(Value::Null);
                match stage {
                    0 if text == "Synthetic extension check" => {
                        println!("v8_panel_rendered_in_webkit=1");
                        stage = 1;
                        script(
                            &web,
                            "const i=document.querySelector('#name');i.value='typed in WebKit';i.dispatchEvent(new InputEvent('input',{bubbles:true}));0",
                        );
                    }
                    1 if text == "typed in WebKit" => {
                        println!("webkit_event_ran_v8_closure=1");
                        stage = 6;
                        read = Some(web.read_contribution("synthetic.panel")?);
                    }
                    2 if text == "[255,0,0,255]" => {
                        println!("recorder_canvas_painted_in_webkit=1");
                        stage = 3;
                        script(
                            &web,
                            "{const i=document.querySelector('#name');i.value='open modal';i.dispatchEvent(new InputEvent('input',{bubbles:true}))}0",
                        );
                    }
                    4 if text == "modal typed in sheet" => {
                        println!("modal_sheet_input_ran_v8_closure=1");
                        stage = 5;
                        let sheet = web.child_web_views().pop().ok_or("sheet closed early")?;
                        script_in(
                            &sheet,
                            "document.querySelector('[data-pm-modal-action=\"0\"]').click();0",
                        );
                    }
                    5 if text == "action ran and closed" && web.child_web_views().is_empty() => {
                        println!("modal_action_ran_closed_and_called_on_close=1");
                        // Still none once the page has loaded and run.
                        assert_eq!(
                            web.web_view().registeredDraggedTypes().count(),
                            0,
                            "the loaded page became a drag destination"
                        );
                        // PM-294: a panel leaving its slot while the page
                        // holds the keyboard gives it back to the window's
                        // own view (the input indicator sat at a hidden
                        // panel's caret).
                        let frame = objc2_foundation::NSRect::new(
                            objc2_foundation::NSPoint::ZERO,
                            objc2_foundation::NSSize::new(640., 480.),
                        );
                        let window = unsafe {
                            objc2_app_kit::NSWindow::initWithContentRect_styleMask_backing_defer(
                                objc2_app_kit::NSWindow::alloc(mtm),
                                frame,
                                objc2_app_kit::NSWindowStyleMask::Borderless,
                                objc2_app_kit::NSBackingStoreType::Buffered,
                                false,
                            )
                        };
                        unsafe { window.setReleasedWhenClosed(false) };
                        let content = objc2_app_kit::NSView::initWithFrame(
                            objc2_app_kit::NSView::alloc(mtm),
                            frame,
                        );
                        window.setContentView(Some(&content));
                        content.addSubview(web.web_view());
                        let holds = |w: &objc2_app_kit::NSWindow, v: &objc2_app_kit::NSView| {
                            w.firstResponder().is_some_and(|r| {
                                std::ptr::eq(
                                    &*r as *const _ as *const (),
                                    v as *const _ as *const (),
                                )
                            })
                        };
                        assert!(window.makeFirstResponder(Some(web.web_view())));
                        assert!(holds(&window, web.web_view()), "the page took the keyboard");
                        web.detach(1)?;
                        assert!(
                            holds(&window, &content),
                            "the window's own view has the keyboard back"
                        );
                        // In the app every panel shares one attached page: a
                        // panel hidden or closed is only its region gone. A
                        // press in the panel at the left, then that region
                        // leaves: the window's view has the keyboard back; a
                        // region change that keeps it showing leaves it.
                        let press = unsafe {
                            objc2_app_kit::NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
                                objc2_app_kit::NSEventType::LeftMouseDown,
                                objc2_foundation::NSPoint::new(100., 380.),
                                objc2_app_kit::NSEventModifierFlags::empty(),
                                0.,
                                window.windowNumber(),
                                None,
                                0,
                                1,
                                1.,
                            )
                        }
                        .ok_or("no synthetic press")?;
                        let left = Rect::new(0., 0., 200., 480.);
                        let right = Rect::new(400., 0., 240., 480.);
                        web.set_regions_with_transparent_overlays(vec![left, right], vec![])?;
                        web.present(viewport)?;
                        web.web_view().mouseDown(&press);
                        assert!(window.makeFirstResponder(Some(web.web_view())));
                        web.set_regions_with_transparent_overlays(vec![left], vec![])?;
                        web.present(viewport)?;
                        assert!(holds(&window, web.web_view()), "a panel still showing lost the keyboard");
                        web.set_regions_with_transparent_overlays(vec![right], vec![])?;
                        web.present(viewport)?;
                        assert!(
                            holds(&window, &content),
                            "the hidden panel's page kept the keyboard"
                        );
                        // Two tabs of one group share a body: the page knows
                        // its panels by name, and a press belongs to the one
                        // shown there when it lands.
                        web.set_regions_with_transparent_overlays(vec![left], vec![])?;
                        web.set_bodies(vec![("notes".into(), left)]);
                        web.present(viewport)?;
                        web.web_view().mouseDown(&press);
                        assert!(window.makeFirstResponder(Some(web.web_view())));
                        web.present(viewport)?;
                        web.set_bodies(vec![("notes".into(), left), ("logos".into(), right)]);
                        web.present(viewport)?;
                        assert!(holds(&window, web.web_view()), "a panel still showing lost the keyboard");
                        web.set_bodies(vec![("logos".into(), left)]);
                        web.present(viewport)?;
                        assert!(
                            holds(&window, &content),
                            "the page kept the keyboard for a tab no longer shown"
                        );
                        web.destroy(1)?;
                        store_view(&app, mtm, &host)?;
                        drop(host);
                        std::thread::spawn(move || actor.shutdown());
                        return Ok(());
                    }
                    _ => (),
                }
            }
            if let Some(reply) = read.as_ref().and_then(CaptureTicket::try_take) {
                read = None;
                let reply = reply?;
                let controls = reply["controls"].as_array().ok_or("no controls")?;
                let field = controls
                    .iter()
                    .find(|c| c["role"] == "textbox")
                    .ok_or("no text field")?;
                if field["value"] != "typed in WebKit"
                    || !reply["text"]
                        .as_str()
                        .is_some_and(|t| t.contains("typed in WebKit"))
                    || field["bounds"]["width"].as_f64().unwrap_or(0.) <= 0.
                {
                    return Err(format!("panel read: {reply}").into());
                }
                println!("agent_reads_panel_text_and_controls=1");
                png = Some(web.capture_rect_png(Rect::new(10., 20., 300., 200.))?);
            }
            if let Some(reply) = png.as_ref().and_then(CaptureTicket::try_take) {
                png = None;
                let bytes = reply?;
                if !bytes.starts_with(b"\x89PNG") {
                    return Err("panel capture is not a PNG".into());
                }
                // The snapshot is the panel's rect (300 × 200 points, at 1× or 2×).
                let width = u32::from_be_bytes(bytes[16..20].try_into()?);
                let height = u32::from_be_bytes(bytes[20..24].try_into()?);
                if width * 2 != height * 3 || width < 300 {
                    return Err(format!("panel capture is {width}×{height}").into());
                }
                println!("agent_captures_panel_rect=1");
                stage = 2;
            }
            // The realm opened the sheet: type into its own document.
            if stage == 3
                && let Some(sheet) = web.child_web_views().pop()
            {
                stage = 4;
                script_in(
                    &sheet,
                    "{const i=document.querySelector('#modal-name');if(!i)throw Error('no body');i.value='typed in sheet';i.dispatchEvent(new InputEvent('input',{bubbles:true}))}0",
                );
            }
            if ready && opened && ticket.is_none() && stage != 3 && stage < 6 {
                let selector = match stage {
                    0 | 1 | 4 | 5 => Some(("#echo", false)),
                    _ => None,
                };
                if let Some((selector, value)) = selector {
                    ticket = web.inspect_capture(1, selector, value).ok();
                } else {
                    ticket = web.inspect_capture(1, "#art-pixel", false).ok();
                    script(
                        &web,
                        "{const c=document.querySelector('#art');let o=document.querySelector('#art-pixel');if(!o){o=document.createElement('output');o.id='art-pixel';document.documentElement.append(o)}o.textContent=JSON.stringify([...c.getContext('2d').getImageData(0,0,1,1).data]);0}",
                    );
                }
            }
        }
        Err(format!("timed out at stage {stage}, ready={ready}, opened={opened}").into())
    }
    /// Regression test: with per-panel renderers enabled, the primary stage
    /// WebView hides `[data-pm-contribution]` at `opacity: 0`. `capture_panel_png`
    /// must capture the per-panel renderer (non-blank pixels) and
    /// `read_contribution` must return its text and control bounds.
    pub fn panel_renderer_capture() -> std::result::Result<(), Box<dyn std::error::Error>> {
        use objc2_app_kit::{NSBackingStoreType, NSView, NSWindow, NSWindowStyleMask};
        use objc2_foundation::{NSPoint, NSRect, NSSize};
        let mtm = MainThreadMarker::new().ok_or("main thread")?;
        let app = NSApplication::sharedApplication(mtm);
        app.setActivationPolicy(NSApplicationActivationPolicy::Prohibited);
        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                NSRect::new(NSPoint::new(-12000., -12000.), NSSize::new(640., 480.)),
                NSWindowStyleMask::Borderless,
                NSBackingStoreType::Buffered,
                false,
            )
        };
        unsafe { window.setReleasedWhenClosed(false) };
        let root = window.contentView().ok_or("content view")?;
        let editor = NSView::initWithFrame(
            NSView::alloc(mtm),
            NSRect::new(NSPoint::ZERO, NSSize::new(640., 480.)),
        );
        root.addSubview(&editor);

        let (feedback, _messages) = mpsc::channel();
        let page = Rc::new(Page(feedback, RefCell::new(vec![])));
        let mut web = MacDomHost::new_remote_dom(
            mtm,
            Trust::Trusted,
            page.clone(),
            &mut StoreDataStores::default(),
            PAGE_BUNDLE,
        )?;
        let viewport = Rect::new(0., 0., 640., 480.);
        let body = Rect::new(320., 40., 280., 200.);
        let id = "synthetic.panel";
        web.create(PanelSpec {
            id: 1,
            label: "Extension panels".into(),
        })?;
        web.begin_background_job(false)?;
        web.install_below(&root, &editor);
        web.enable_panel_renderers(&root, &editor, PanelSnapshotCache::default());
        web.attach(
            1,
            PanelSlot {
                bounds: viewport,
                clip: viewport,
            },
        )?;
        web.present(viewport)?;

        let pump = |app: &NSApplication| {
            let until = NSDate::dateWithTimeIntervalSinceNow(0.01);
            while let Some(event) = unsafe {
                app.nextEventMatchingMask_untilDate_inMode_dequeue(
                    NSEventMask::Any,
                    Some(&until),
                    NSDefaultRunLoopMode,
                    true,
                )
            } {
                app.sendEvent(&event);
            }
        };

        let deadline = Instant::now() + Duration::from_secs(15);
        let mut ready = false;
        while Instant::now() < deadline && !ready {
            pump(&app);
            for event in page.1.borrow_mut().drain(..) {
                if matches!(event, HostEvent::Ready { .. }) {
                    ready = true;
                }
            }
        }
        if !ready {
            return Err("stage page did not become ready".into());
        }

        web.apply(
            1,
            1,
            json!({
                "version": 1,
                "session": {"panel": "fixture", "generation": 1},
                "seq": 1,
                "caused_by": null,
                "ops": [
                    {"op":"create","id":10,"kind":"element","name":"section","namespace":null},
                    {"op":"attribute","id":10,"name":"data-pm-contribution","namespace":null,"value":id},
                    {"op":"attribute","id":10,"name":"style","namespace":null,"value":"background:#238662!important;color:#ffffff;padding:16px;min-height:160px;visibility:visible"},
                    {"op":"create","id":11,"kind":"element","name":"button","namespace":null},
                    {"op":"create","id":12,"kind":"text","name":"","namespace":null},
                    {"op":"text","id":12,"value":"Render check"},
                    {"op":"insert","parent":11,"id":12,"before":null},
                    {"op":"insert","parent":10,"id":11,"before":null},
                    {"op":"insert","parent":4,"id":10,"before":null}
                ]
            }),
        )?;

        let placements = vec![(id.to_owned(), body, body)];
        while Instant::now() < deadline {
            pump(&app);
            let _ = page.1.borrow_mut().drain(..);
            web.present_panel_renderers(&placements);
            web.service_panel_renderers();
            web.present_panel_renderers(&placements);
            if web.panel_capture_ready(id, body) {
                break;
            }
        }
        if !web.panel_capture_ready(id, body) {
            return Err("per-panel renderer never became ready for capture".into());
        }

        let ticket = web.capture_panel_png(id, body)?;
        let mut bytes = None;
        while Instant::now() < deadline && bytes.is_none() {
            pump(&app);
            bytes = ticket.try_take();
        }
        let bytes = bytes.ok_or("panel capture timed out")??;
        let mut decoder = png::Decoder::new(std::io::Cursor::new(&bytes));
        decoder.set_transformations(png::Transformations::ALPHA | png::Transformations::STRIP_16);
        let mut reader = decoder.read_info()?;
        let mut rgba = vec![0u8; reader.output_buffer_size().ok_or("png size")?];
        let info = reader.next_frame(&mut rgba)?;
        rgba.truncate(info.buffer_size());
        let green_pixels = rgba
            .chunks_exact(4)
            .filter(|p| p[3] > 200 && p[0] < 80 && p[1] > 100 && p[2] > 60 && p[2] < 140)
            .count();
        if green_pixels < 100 {
            return Err(format!(
                "capture_panel_png came back blank (green_pixels={green_pixels}, {}x{})",
                info.width, info.height
            )
            .into());
        }

        let read_ticket = web.read_contribution(id)?;
        let mut read = None;
        while Instant::now() < deadline && read.is_none() {
            pump(&app);
            read = read_ticket.try_take();
        }
        let read = read.ok_or("read_contribution timed out")??;
        let has_button = read["controls"]
            .as_array()
            .is_some_and(|controls| {
                controls.iter().any(|c| {
                    c["role"] == "button"
                        && c["label"] == "Render check"
                        && c["bounds"]["width"].as_f64().unwrap_or(0.) > 0.
                })
            });
        if !has_button {
            return Err(format!("read_contribution missed button: {read}").into());
        }

        web.present_panel_renderers(&[]);
        web.end_background_job();
        drop(web);
        window.close();
        println!("panel_renderer_capture: ok ({green_pixels} painted pixels)");
        Ok(())
    }
}
fn main() {
    #[cfg(target_os = "macos")]
    if let Err(error) = objc2::rc::autoreleasepool(|_| {
        mac::stage_ground()
            .and_then(|_| mac::page_fonts())
            .and_then(|_| mac::panel_renderer_capture())
            .and_then(|_| mac::run())
    }) {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
