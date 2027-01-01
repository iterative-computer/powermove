//! What runs `Flow` on the Mac: its windows, workers and the way into the app.
use super::*;

/// One window, one flow. With nothing to show, a later launch merges and opens.
pub fn gate(
    plan: Plan,
    kernel: pm_kernel::KernelHandle,
    tools: crate::mcp::Tools,
    server: Server,
) -> pm_shell::Gate {
    Box::new(move |finish, cx| {
        let (tx, rx) = async_channel::unbounded();
        let driver = Driver {
            started: Default::default(),
            starting: Default::default(),
            library: Library {
                plan: plan.clone(),
                kernel,
                tools,
                server,
                attached: Default::default(),
                handing_over: Default::default(),
                agent_wait: pm_mcp::transport::HANDOFF_WAIT,
                opening: Default::default(),
            },
            finish,
            pause: Default::default(),
            activity: Default::default(),
            running: Default::default(),
            flow: Rc::new(RefCell::new(Flow::new(plan))),
            window: Rc::default(),
            tx,
            accounts: Rc::default(),
            connecting: Arc::default(),
        };
        driver.begin(rx, cx);
    })
}
#[derive(Clone)]
pub(super) struct Driver {
    /// The app's first window opened early, for the interface asked for
    /// (`start_interface`): the end of setup opens no other.
    pub(super) started: Rc<std::cell::Cell<bool>>,
    /// The library is being opened for it.
    pub(super) starting: Rc<std::cell::Cell<bool>>,
    pub(super) library: Library,
    pub(super) finish: pm_shell::Finish,
    pub(super) pause: Arc<AtomicBool>,
    /// The worker's live bytes and folder prompt, polled while it runs.
    pub(super) activity: Arc<Activity>,
    pub(super) running: Rc<std::cell::Cell<bool>>,
    pub(super) flow: Rc<RefCell<Flow>>,
    pub(super) window: Rc<RefCell<Option<GateWindow>>>,
    pub(super) tx: async_channel::Sender<Message>,
    /// The prompt box's sign-ins, made when a person first presses Connect
    /// (nothing reads an account before that).
    pub(super) accounts: Rc<RefCell<Option<Arc<pm_agents::account::Accounts>>>>,
    /// Providers the person asked to connect in the prompt box. `Accounts::new`
    /// starts every slot in `State::Checking`, so only requested providers are
    /// published back to the step.
    pub(super) connecting: Arc<std::sync::Mutex<Vec<pm_agents::Provider>>>,
}
/// Where the first run shows: the stage on the launch that onboards (the
/// film, then the steps on its card), else the Welcome window.
#[derive(Clone)]
pub(super) enum GateWindow {
    Welcome(gpui::WindowHandle<pm_shell::welcome_view::WelcomeView>),
    Stage(crate::first_run_stage::StageWindow),
}
impl GateWindow {
    fn activate(&self, cx: &mut gpui::App) {
        let _ = match self {
            Self::Welcome(h) => h.update(cx, |_, window, _| window.activate()),
            Self::Stage(s) => {
                s.activate(cx);
                Ok(())
            }
        };
    }
}
/// A sound the film's cue sheet reached (`stage::OnSound`).
pub fn play_sound(id: &str, _: &mut gpui::App) {
    if id == "chime" {
        play_chime();
    }
}
impl Driver {
    /// Settings › Providers' sign-in for `provider`, from the prompt box.
    fn connect(&self, provider: pm_agents::Provider) {
        {
            let mut connecting = self.connecting.lock().unwrap();
            if !connecting.contains(&provider) {
                connecting.push(provider);
            }
        }
        let mut slot = self.accounts.borrow_mut();
        let accounts = slot.get_or_insert_with(|| {
            let mut environment = pm_agents::launch::Environment::current(
                self.library.plan.profile.clone(),
                pm_mcp::catalog::names(),
                pm_mcp::catalog::composition_names(),
            );
            environment.runtime_updates = Arc::new(crate::updates::runtime_updates_switch(true));
            let tx = self.tx.clone();
            let connecting = self.connecting.clone();
            let accounts = Arc::new(std::sync::OnceLock::<std::sync::Weak<pm_agents::account::Accounts>>::new());
            let reader = accounts.clone();
            let made = pm_agents::account::Accounts::new(
                environment,
                Arc::new(pm_agents::account::open_in_browser),
                Arc::new(move || {
                    let Some(accounts) = reader.get().and_then(std::sync::Weak::upgrade) else {
                        return;
                    };
                    let active = connecting.lock().unwrap().clone();
                    for (provider, line) in account_updates(&accounts, &active) {
                        // First: a request that waited goes with its model.
                        let _ = tx.try_send(Message::Models(provider, accounts.models(provider)));
                        let _ = tx.try_send(Message::Account(provider, line));
                    }
                }),
            );
            let _ = accounts.set(Arc::downgrade(&made));
            made
        });
        accounts.connect(provider);
    }
    fn open_sign_in(&self, provider: pm_agents::Provider) {
        if let Some(accounts) = self.accounts.borrow().clone()
            && let Err(error) = accounts.open_sign_in(provider)
        {
            eprintln!("The sign-in page could not be opened: {error}");
        }
    }
    /// The code Claude's page showed, over the steps.
    fn enter_code(&self, cx: &mut gpui::App) {
        let Some(accounts) = self.accounts.borrow().clone() else {
            return;
        };
        let gate = self.window.borrow().clone();
        let window = match gate {
            Some(GateWindow::Welcome(h)) => h
                .update(cx, |_, window, _| pm_shell::os_window(window))
                .ok()
                .flatten(),
            Some(GateWindow::Stage(stage)) => stage.ns_window(cx),
            None => None,
        };
        if let Some(window) = window {
            crate::provider_keys::open_code(window, accounts, cx);
        }
    }
    fn begin(self, rx: async_channel::Receiver<Message>, cx: &mut gpui::App) {
        let effects = self.flow.borrow_mut().start();
        // The account step shows who is signed in to Powermove: the stored
        // session, read off the main thread, and every change after it.
        if self.library.plan.onboard {
            crate::cloud::init(self.library.plan.profile.clone(), cx);
            let tx = self.tx.clone();
            let _ = tx.try_send(Message::Powermove(crate::cloud::identity(cx)));
            crate::cloud::on_change(cx, move |identity, cx| {
                let _ = tx.try_send(Message::Powermove(identity));
                let billing = crate::cloud::fact(cx)["billing"].clone();
                let _ = tx.try_send(Message::AeroPlan(AeroPlan::from_fact(&billing)));
            });
        }
        self.show(cx);
        cx.spawn({
            let driver = self.clone();
            async move |cx| {
                while let Ok(message) = rx.recv().await {
                    cx.update(|cx| {
                        if let Message::Finished(_) = &message {
                            driver.running.set(false);
                        }
                        if let Message::Finished(Finished::Failed(_, details)) = &message {
                            crate::error_log::shared(cx)
                                .borrow_mut()
                                .push("Library", details);
                        }
                        driver.step(|flow| flow.message(message), cx);
                    });
                }
            }
        })
        .detach();
        self.apply(effects, cx);
    }
    fn step(&self, change: impl FnOnce(&mut Flow) -> Vec<Effect>, cx: &mut gpui::App) {
        let effects = change(&mut self.flow.borrow_mut());
        self.show(cx);
        self.apply(effects, cx);
    }
    /// Puts the flow's frame on screen. The first frame that needs a window opens it.
    fn show(&self, cx: &mut gpui::App) {
        let (frame, visible) = {
            let flow = self.flow.borrow();
            (flow.frame(), flow.visible())
        };
        // The intro's chime plays to its end (7 s) whichever step the
        // person moves on to: it is never cut off mid-phrase.
        let handle = self.window.borrow().clone();
        let animating = frame.animate;
        let began = match handle {
            Some(GateWindow::Stage(stage)) => {
                stage.set_frame(frame, cx);
                false
            }
            Some(GateWindow::Welcome(handle)) => handle
                .update(cx, |view, _, cx| {
                    let began = animating && !view.frame.animate;
                    view.set_frame(frame, cx);
                    began
                })
                .unwrap_or(false),
            None if visible => {
                // Waiting for an agent is no part of a first run.
                if !self.flow.borrow().agent_busy {
                    crate::telemetry::welcome_shown();
                }
                let on_action: pm_shell::welcome_view::OnAction = Rc::new({
                    let driver = self.clone();
                    move |id, cx| driver.step(|flow| flow.action(id), cx)
                });
                // The launch that onboards plays on the stage; its cue
                // sheet plays the chime. A launch that copies the original
                // app's library opens on the intro too, its wave drawing the
                // window the copy runs in; the steps follow the copy.
                let (staged, intro) = {
                    let flow = self.flow.borrow();
                    (
                        flow.plan.onboard,
                        frame.animate || flow.plan.launch == Launch::Migrate,
                    )
                };
                #[cfg(not(target_os = "macos"))]
                let staged = {
                    let _ = (staged, intro);
                    false
                };
                #[cfg(target_os = "macos")]
                let staged = staged
                    && crate::first_run_stage::open(
                        frame.clone(),
                        on_action.clone(),
                        intro,
                        true,
                        Rc::new(play_sound),
                        cx,
                    )
                    .map(|stage| *self.window.borrow_mut() = Some(GateWindow::Stage(stage)))
                    .inspect_err(|e| eprintln!("The first-run stage could not open: {e:#}"))
                    .is_ok();
                let opened = if staged {
                    Err(anyhow::anyhow!("staged"))
                } else {
                    let busy = self.flow.borrow().agent_busy;
                    let (tokens, action) = (pm_shell::tokens(), on_action.clone());
                    if busy {
                        pm_shell::welcome_view::open_welcome_window(
                            tokens, frame, action, "Opening Powermove", true, cx,
                        )
                    } else {
                        pm_shell::welcome_view::open_welcome(tokens, frame, action, cx)
                    }
                };
                match opened {
                    Err(_) if staged => false,
                    Ok(handle) => {
                        *self.window.borrow_mut() = Some(GateWindow::Welcome(handle));
                        if self.flow.borrow().extensions.is_some() {
                            crate::extension_transfer::review(on_action.clone(), cx);
                        }
                        // A development review walks to a step: the steps it
                        // names (`--review-onboarding begin,continue`), never
                        // the last one, which finishes and writes.
                        #[cfg(debug_assertions)]
                        if let Ok(steps) = std::env::var("PM_NATIVE_REVIEW_ONBOARDING") {
                            let ids: Vec<String> = steps
                                .split(',')
                                .filter(|s| {
                                    matches!(*s, "keep" | "continue" | "not_now" | "back")
                                        || s.starts_with("choose:")
                                        || s.starts_with("segment:")
                                })
                                .map(str::to_owned)
                                .collect();
                            let driver = self.clone();
                            cx.spawn(async move |cx| {
                                cx.background_executor()
                                    .timer(std::time::Duration::from_secs(1))
                                    .await;
                                let _ = cx.update(|cx| {
                                    for id in ids {
                                        driver.step(|flow| flow.action(&id), cx);
                                    }
                                });
                            })
                            .detach();
                        }
                        animating
                    }
                    Err(error) => {
                        eprintln!("Could not open Welcome: {error:#}");
                        false
                    }
                }
            }
            None => false,
        };
        if began {
            play_chime();
        }
    }
    fn apply(&self, effects: Vec<Effect>, cx: &mut gpui::App) {
        for effect in effects {
            match effect {
                Effect::StopAgent => {
                    let profile = self.library.plan.profile.clone();
                    std::thread::spawn(move || {
                        pm_mcp::transport::stop_headless_host(
                            &profile,
                            pm_mcp::transport::STOP_WAIT,
                        );
                    });
                }
                Effect::Connect(provider) => self.connect(provider),
                Effect::EnterCode => self.enter_code(cx),
                Effect::SignInPage(provider) => self.open_sign_in(provider),
                Effect::Subscribe(plan) => crate::cloud::subscribe(plan, cx),
                Effect::SendCode(email) => {
                    let tx = self.tx.clone();
                    crate::cloud::send_code(email, cx, move |result, _| {
                        let _ = tx.try_send(Message::CodeSent(result));
                    });
                }
                Effect::VerifyCode { email, code } => {
                    let tx = self.tx.clone();
                    crate::cloud::verify_code(email, code, cx, move |result, _| {
                        let _ = tx.try_send(Message::Verified(result));
                    });
                }
                Effect::Google => {
                    let tx = self.tx.clone();
                    let started = crate::cloud::sign_in_with_google(cx, move |result, _| {
                        let _ = tx.try_send(Message::Google(result));
                    });
                    // The browser could not open: the step says so.
                    if let Err(message) = started {
                        let _ = self.tx.try_send(Message::Google(Err(message)));
                    }
                }
                Effect::CancelGoogle => crate::cloud::cancel_google(cx),
                Effect::After(wait, id) => {
                    let driver = self.clone();
                    cx.spawn(async move |cx| {
                        cx.background_executor().timer(wait).await;
                        let _ = cx.update(|cx| driver.step(|flow| flow.action(id), cx));
                    })
                    .detach();
                }
                Effect::Run(run) => {
                    self.pause.store(false, Ordering::Release);
                    if let Some(config) = self.library.plan.config.clone() {
                        if run == Run::WithConsent {
                            let (request, requested) = async_channel::bounded(1);
                            let (reply, response) = std::sync::mpsc::sync_channel(1);
                            let window = self.window.borrow().clone();
                            // The worker asks only after validation and the durable
                            // AccessStarted checkpoint. This task runs on main.
                            cx.spawn(async move |cx| {
                                if requested.recv().await.is_ok() {
                                    let result = cx.update(|cx| {
                                        cx.activate(true);
                                        if let Some(window) = window {
                                            window.activate(cx);
                                        }
                                        MacKeychain::read_on_main_thread()
                                    });
                                    let _ = reply.send(result);
                                }
                            })
                            .detach();
                            let access = MacKeychain::with_legacy_reader(move || {
                                request.send_blocking(())?;
                                response.recv()?
                            });
                            spawn_run_with_keychain(
                                config,
                                run,
                                self.pause.clone(),
                                self.activity.clone(),
                                self.tx.clone(),
                                Some(access),
                            );
                        } else {
                            spawn_run(
                                config,
                                run,
                                self.pause.clone(),
                                self.activity.clone(),
                                self.tx.clone(),
                            );
                        }
                        self.poll(cx);
                    }
                }
                Effect::SkipFolder => self.activity.skip_waiting(),
                Effect::Pause => self.pause.store(true, Ordering::Release),
                Effect::Watch => {
                    if let Some(config) = &self.library.plan.config {
                        spawn_watch(config.electron_profile.clone(), self.tx.clone());
                    }
                }
                Effect::Quit => cx.quit(),
                Effect::ShowReport => {
                    crate::migration_report::open(self.library.plan.profile.clone(), cx)
                }
                Effect::Enter(choices) => self.enter(choices, cx),
                Effect::ScanExtensions => self.extensions(false),
                Effect::RunExtensions => self.extensions(true),
                // One small file, written before the library opens.
                Effect::DeclineExtensions => {
                    crate::extension_transfer::decline(&self.library.plan.profile)
                }
                Effect::Interface(request) => self.start_interface(request, cx),
                Effect::StopInterface(number) => {
                    // Not taken by an editor yet: there is nothing to stop.
                    if request::take_request().is_none() {
                        request::with_editor(cx, |c, _, cx| c.stop_interface_request(number, cx));
                    }
                }
                Effect::UndoInterface => {
                    request::with_editor(cx, |c, _, cx| c.use_standard_interface(cx));
                }
                Effect::BringIn => {
                    if let Some(config) = self.library.plan.config.clone() {
                        spawn_bring_in(config, self.tx.clone());
                    }
                }
                Effect::WithdrawRequest => {
                    later::cancel_request(&self.library.plan.profile)
                }
            }
        }
    }
    /// The extension scan or transfer on its own thread, reporting to the flow.
    fn extensions(&self, run: bool) {
        let Some(config) = crate::extension_transfer::eligible(self.library.plan.original.as_ref())
        else {
            // The original app went away meanwhile: nothing to offer, so open.
            let update = if run {
                Update::Finished(Err("The original app’s folder is no longer there.".into()))
            } else {
                Update::Scanned(Ok(Default::default()))
            };
            let _ = self.tx.try_send(Message::Extensions(update));
            return;
        };
        let (tx, rx) = async_channel::unbounded();
        if run {
            crate::extension_transfer::spawn_run(config, tx);
        } else {
            crate::extension_transfer::spawn_scan(config, tx);
        }
        let forward = self.tx.clone();
        std::thread::spawn(move || {
            while let Ok(update) = rx.recv_blocking() {
                if forward.send_blocking(Message::Extensions(update)).is_err() {
                    return;
                }
            }
        });
    }
    /// Four times a second while the worker runs: its bytes and any folder prompt.
    fn poll(&self, cx: &mut gpui::App) {
        if self.running.replace(true) {
            return;
        }
        let driver = self.clone();
        cx.spawn(async move |cx| {
            while driver.running.get() {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(250))
                    .await;
                let (bytes, waiting) = (driver.activity.bytes(), driver.activity.waiting());
                cx.update(|cx| {
                    let changed = driver.flow.borrow_mut().activity(bytes, waiting);
                    if changed {
                        driver.show(cx);
                    }
                });
            }
        })
        .detach();
    }
    /// The interface asked for: the library opens and the app's first window
    /// with it, unseen behind setup, whose Agent takes the request at once
    /// (`firstRunInterface`). Setup keeps the keys and shows how it goes
    /// until it ends (`opened`). A later request goes straight there.
    pub(super) fn start_interface(&self, asked: pm_builtins::InterfaceRequest, cx: &mut gpui::App) {
        if self.started.get() {
            let sent = asked.clone();
            if !request::with_editor(cx, |c, window, cx| c.send_interface_request(sent, window, cx)) {
                request::note_request(asked);
            }
            return;
        }
        request::note_request(asked);
        // Sent again before the library had opened: that open takes it.
        if self.starting.replace(true) {
            return;
        }
        let library = self.library.during_setup();
        let work = cx
            .background_executor()
            .spawn(async move { library.open(None) });
        // Making the editor's window takes the main thread for a moment: it
        // waits until the words sent have become the editor in dots.
        let shown = cx
            .background_executor()
            .timer(std::time::Duration::from_secs_f64(pm_shell::welcome_view::SENT_SECONDS));
        let driver = self.clone();
        cx.spawn(async move |cx| {
            let result = work.await;
            shown.await;
            driver.starting.set(false);
            cx.update(|cx| match result {
                Ok(_) if driver.started.replace(true) => {}
                Ok(_) => {
                    request::set_onboarding_up(true);
                    // The app's windows open unseen: off every display,
                    // drawing, never taking the keys, until setup ends.
                    crate::gpui_system::hold_windows();
                    (driver.finish)(cx);
                    driver.watch_interface(cx);
                }
                Err(error) => {
                    // An agent at work is no failure of the library.
                    if !error.is::<AgentWorking>() {
                        crate::error_log::shared(cx)
                            .borrow_mut()
                            .push("Library", &format!("{error:#}"));
                    }
                    // Setup goes on; its end tries the library again, and the
                    // editor that opens then takes the request.
                    if let Some(number) = request::waiting_request() {
                        driver.step(|flow| flow.message(Message::InterfaceLater(number)), cx);
                    }
                }
            });
        })
        .detach();
    }
    /// How the agent's thread stands, read into the steps until setup ends;
    /// and, once the editor is made and in sight, its window as it draws.
    fn watch_interface(&self, cx: &mut gpui::App) {
        let driver = self.clone();
        cx.spawn(async move |cx| {
            let mut last = None;
            let mut shown: Option<Arc<gpui::RenderImage>> = None;
            while request::onboarding_up() {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(300))
                    .await;
                let feed = cx
                    .background_executor()
                    .spawn(async { pm_builtins::interface_feed() })
                    .await;
                if feed.is_some() && feed != last {
                    last = feed;
                    if let Some(feed) = feed {
                        cx.update(|cx| {
                            driver.step(|flow| flow.message(Message::Interface(feed)), cx)
                        });
                    }
                }
                let window = cx.update(|cx| {
                    let shows = driver.flow.borrow().shows_live();
                    shows.then(|| request::editor_window(cx)).flatten()
                });
                let Some((number, scale)) = window else {
                    continue;
                };
                let before = shown.clone();
                let image = cx
                    .background_executor()
                    .spawn(async move {
                        // The same picture again changes nothing.
                        live_picture(number)
                            .filter(|now| before.is_none_or(|b| b.as_bytes(0) != now.as_bytes(0)))
                    })
                    .await;
                if let Some(image) = image {
                    shown = Some(image.clone());
                    let live = pm_shell::welcome::LiveImage(image, scale);
                    cx.update(|cx| driver.step(|flow| flow.message(Message::Live(live)), cx));
                }
            }
        })
        .detach();
    }
    /// Library first, then the MCP server, then windows. Off main until the last.
    fn enter(&self, choices: Option<serde_json::Value>, cx: &mut gpui::App) {
        let library = self.library.clone();
        let work = cx
            .background_executor()
            .spawn(async move { library.open(choices) });
        // Most launches never wait, and show nothing before the editor. The
        // wait can also begin later, for a helper that starts meanwhile.
        let done = Rc::new(std::cell::Cell::new(false));
        cx.spawn({
            let (driver, done) = (self.clone(), done.clone());
            async move |cx| {
                let mut said = false;
                loop {
                    cx.background_executor()
                        .timer(std::time::Duration::from_secs(1))
                        .await;
                    if done.get() {
                        return;
                    }
                    let waiting = driver.library.handing_over.load(Ordering::Acquire);
                    if waiting != said {
                        said = waiting;
                        let change = if waiting {
                            Flow::waiting_for_agent
                        } else {
                            Flow::agent_let_go
                        };
                        cx.update(|cx| driver.step(change, cx));
                    }
                }
            }
        })
        .detach();
        let driver = self.clone();
        cx.spawn(async move |cx| {
            let result = work.await;
            done.set(true);
            cx.update(|cx| match result {
                Ok(opened) => driver.opened(opened, cx),
                Err(error) => {
                    // From here on the person decides how long it takes.
                    crate::telemetry::welcome_shown();
                    if error.is::<AgentWorking>() {
                        driver.step(Flow::agent_still_working, cx);
                        return;
                    }
                    let details = format!("{error:#}");
                    crate::error_log::shared(cx)
                        .borrow_mut()
                        .push("Library", &details);
                    driver.step(|flow| flow.enter_failed(details), cx);
                }
            });
        })
        .detach();
    }
    fn opened(&self, opened: Opened, cx: &mut gpui::App) {
        let log = crate::error_log::shared(cx);
        if opened.later_failed {
            log.borrow_mut().tell("Library", LATER_FAILED);
        }
        // The editor that opens next starts the transfer (`firstRunWorkspace`).
        note_workspace_request(opened.bring_workspace);
        // Before anything else can call `show`: the first run never opens a
        // window again (the stage came back on a billing change).
        self.flow.borrow_mut().entered();
        crate::telemetry::welcome_finished();
        request::set_onboarding_up(false);
        if self.started.replace(true) {
            // The app's first window, at work behind the steps: it comes
            // forward as they leave.
            crate::gpui_system::release_held_windows();
        } else {
            (self.finish)(cx);
        }
        match self.window.borrow_mut().take() {
            Some(GateWindow::Welcome(handle)) => {
                let _ = handle.update(cx, |_, window, _| window.remove_window());
            }
            // The wave carries the card away; the lights come up on the app.
            Some(GateWindow::Stage(stage)) => stage.hand_off(cx),
            None => {}
        }
        if opened.media {
            self.library.finish_media(log, cx);
        }
        // Newer work in the original app: a quiet line on Home, never a wait.
        if self.library.plan.launch == Launch::Later
            && let Some(config) = self.library.plan.config.clone()
        {
            crate::recent_work::check(config, cx);
        }
    }
}
/// The window `number` as it shows, for the steps (BGRA, as GPUI's sprites
/// are). Off the main thread.
fn live_picture(number: u32) -> Option<Arc<gpui::RenderImage>> {
    let mut rgba = pm_shell::window_capture::capture(number, None, true)?;
    for p in rgba.pixels_mut() {
        p.0.swap(0, 2);
    }
    Some(Arc::new(gpui::RenderImage::new([image::Frame::new(rgba)])))
}
