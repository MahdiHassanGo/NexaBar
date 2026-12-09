use crate::audio::{
    self, AppAudioItem, AudioDeviceItem, AudioObjectID, PerAppAudioEngine,
};
use crate::cleaner::{self, CleanCategory, CleanOutcome};
use crate::clipboard::{ClipboardItem, ClipboardManager, ClipboardType};
use crate::fmt;
use crate::hotkey::{
    self, HotKeyManager, HOTKEY_CAPTURE_SELECTION, HOTKEY_TOGGLE_CLIPBOARD,
};
use crate::prefs;
use crate::screenshot::{self, ScreenshotWatcher};
use crate::sys_monitor::{SystemMonitor, SystemSnapshot};
use crate::theme::{ns_color, Palette, PANEL_HEIGHT, PANEL_WIDTH};
use crate::ui::{
    apply_appearance, build_notes_window, make_button, make_card, make_divider, make_image_view,
    make_label, make_multiline_label, make_pill_button, make_scroll_view, make_section_heading,
    make_segmented, make_slider, make_switch, resolve_is_dark, sf_symbol, style_layer,
    FlippedView, RingGaugeView,
};
use crate::updater::{self, UpdateInfo, UpdateStatus};
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{define_class, msg_send, sel, AnyThread, MainThreadMarker, MainThreadOnly, Message};
use objc2_app_kit::{
    NSAlert, NSAlertStyle, NSApplication, NSApplicationActivationPolicy,
    NSApplicationDelegate, NSControlTextEditingDelegate, NSEvent, NSEventMask, NSFont, NSImage,
    NSMenu, NSMenuItem, NSPopover, NSPopoverBehavior, NSRunningApplication, NSSegmentedControl,
    NSStatusBar, NSStatusItem, NSSwitch, NSTextAlignment, NSTextField, NSTextFieldDelegate,
    NSView, NSViewController, NSWindow, NSWorkspace,
};
use objc2_foundation::{
    NSAttributedString, NSBundle, NSDictionary, NSNotification, NSObject, NSObjectProtocol,
    NSPoint, NSRect, NSRectEdge, NSSize, NSString, NSTimer, NSURL,
};
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Overview,
    Sound,
    Clipboard,
    Clean,
    Settings,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ClipFilter {
    All,
    Text,
    Images,
}

#[derive(Clone)]
pub enum Action {
    SelectTab(Tab),
    CaptureSelection,
    ToggleClipboardPopover,
    OpenActivityMonitor,
    QuitApp,
    SelectAudioDevice(AudioObjectID),
    ToggleDeviceMute(AudioObjectID, bool),
    SetDeviceVolume(AudioObjectID),
    ToggleAppMute(String),
    SetAppVolume(String),
    SetClipFilter(ClipFilter),
    ClearClipSearch,
    ClearClipHistory,
    CopyClipItem(String, bool),
    DeleteClipItem(String),
    SetAppearance,
    SetMenuBarMode,
    ToggleLaunchAtLogin,
    ToggleAutoSyncScreenshots,
    ToggleCaptureHotKey,
    ToggleAutoInstallUpdates,
    ShowWhatsNew,
    CheckForUpdates,
    ShowUpdateWindow,
    CloseClipboardPopover,
    ScanClean,
    RunClean,
    ToggleCleanCategory(String),
}

enum BgMessage {
    SysSnapshot(SystemSnapshot),
    AudioRefreshed(Vec<AudioDeviceItem>, Vec<AppAudioItem>),
    CaptureFinished(bool),
    UpdateCheckResult(bool, Result<Option<UpdateInfo>, String>),
    UpdateInstallResult(Result<bool, String>),
    AppAudioError(String),
    FetchedWhatsNew(String, String),
    CleanScanned(Vec<CleanCategory>),
    CleanCompleted(CleanOutcome),
}

thread_local! {
    static APP_STATE: RefCell<Option<Rc<RefCell<AppController>>>> = const { RefCell::new(None) };
}

fn with_app<F: FnOnce(&mut AppController)>(f: F) {
    APP_STATE.with(|cell| {
        let rc_opt = cell.borrow().clone();
        if let Some(rc) = rc_opt {
            if let Ok(mut guard) = rc.try_borrow_mut() {
                f(&mut guard);
            }
        }
    });
}

// --- Objective-C Target & Delegate ---

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "NexaActionTarget"]
    pub struct NexaActionTarget;

    unsafe impl NSObjectProtocol for NexaActionTarget {}
    unsafe impl NSControlTextEditingDelegate for NexaActionTarget {}
    unsafe impl NSTextFieldDelegate for NexaActionTarget {}
    unsafe impl NSApplicationDelegate for NexaActionTarget {
        #[unsafe(method(applicationDidFinishLaunching:))]
        fn app_did_finish_launching(&self, _notif: &NSNotification) {
            with_app(|app| app.on_launch());
        }

        #[unsafe(method(applicationWillTerminate:))]
        fn app_will_terminate(&self, _notif: &NSNotification) {
            with_app(|app| app.on_terminate());
        }

        #[unsafe(method(applicationShouldHandleReopen:hasVisibleWindows:))]
        fn app_should_handle_reopen(&self, _sender: &NSApplication, _flag: bool) -> bool {
            with_app(|app| app.open_main_popover());
            true
        }
    }

    impl NexaActionTarget {
        #[unsafe(method(onStatusButton:))]
        fn on_status_button(&self, _sender: Option<&AnyObject>) {
            with_app(|app| app.handle_status_click());
        }

        #[unsafe(method(onAction:))]
        fn on_action(&self, sender: Option<&AnyObject>) {
            let Some(s) = sender else { return };
            let tag: isize = unsafe { msg_send![s, tag] };
            with_app(|app| app.handle_action_tag(tag, s));
        }

        #[unsafe(method(onClipAction:))]
        fn on_clip_action(&self, sender: Option<&AnyObject>) {
            let Some(s) = sender else { return };
            let tag: isize = unsafe { msg_send![s, tag] };
            with_app(|app| app.handle_clip_action_tag(tag, s));
        }

        #[unsafe(method(onWindowAction:))]
        fn on_window_action(&self, sender: Option<&AnyObject>) {
            let Some(s) = sender else { return };
            let tag: isize = unsafe { msg_send![s, tag] };
            with_app(|app| app.handle_window_tag(tag));
        }

        #[unsafe(method(controlTextDidChange:))]
        fn control_text_did_change(&self, notif: &NSNotification) {
            unsafe {
                let obj: Option<Retained<AnyObject>> = msg_send![notif, object];
                if let Some(tf) = obj {
                    let tag: isize = msg_send![&*tf, tag];
                    let s: Retained<NSString> = msg_send![&*tf, stringValue];
                    let text = s.to_string();
                    with_app(|app| {
                        if tag == 100 {
                            app.clip_search = text;
                            app.rebuild_main_list_only();
                        } else if tag == 200 {
                            app.clip_search = text;
                            app.rebuild_clip_list_only();
                        }
                    });
                }
            }
        }

        #[unsafe(method(onSearchSubmit:))]
        fn on_search_submit(&self, sender: Option<&AnyObject>) {
            let Some(s) = sender else { return };
            let tag: isize = unsafe { msg_send![s, tag] };
            with_app(|app| app.copy_first_filtered(tag == 200));
        }

        #[unsafe(method(onFastTick:))]
        fn on_fast_tick(&self, _timer: &NSTimer) {
            with_app(|app| app.on_fast_tick());
        }

        #[unsafe(method(onMonitorTick:))]
        fn on_monitor_tick(&self, _timer: &NSTimer) {
            with_app(|app| app.refresh_monitor());
        }

        #[unsafe(method(onAudioTick:))]
        fn on_audio_tick(&self, _timer: &NSTimer) {
            with_app(|app| app.refresh_audio());
        }

        #[unsafe(method(onUpdateTick:))]
        fn on_update_tick(&self, _timer: &NSTimer) {
            with_app(|app| {
                if prefs::get_bool("autoCheckUpdates", true) {
                    app.check_updates(false);
                }
            });
        }

        #[unsafe(method(onMenuAction:))]
        fn on_menu_action(&self, sender: Option<&AnyObject>) {
            let Some(s) = sender else { return };
            let tag: isize = unsafe { msg_send![s, tag] };
            with_app(|app| match tag {
                1 => app.open_main_popover(),
                2 => app.toggle_clipboard_popover(),
                3 => app.capture_selection(),
                4 => app.open_activity_monitor(),
                5 => {
                    app.check_updates(true);
                    app.open_main_popover();
                }
                6 => app.show_latest_patch_notes(),
                7 => app.quit_app(),
                _ => {}
            });
        }
    }
);

impl NexaActionTarget {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        unsafe { msg_send![mtm.alloc::<Self>(), init] }
    }
}

pub struct AppController {
    mtm: MainThreadMarker,
    target: Retained<NexaActionTarget>,
    status_item: Retained<NSStatusItem>,
    popover: Retained<NSPopover>,
    clipboard_popover: Retained<NSPopover>,
    main_root: Retained<FlippedView>,
    clip_root: Retained<FlippedView>,
    whats_new_win: Option<Retained<NSWindow>>,
    update_win: Option<Retained<NSWindow>>,

    app_icon: Option<Retained<NSImage>>,
    last_status_summary: String,

    monitor: Arc<std::sync::Mutex<SystemMonitor>>,
    snapshot: SystemSnapshot,
    audio_devices: Vec<AudioDeviceItem>,
    app_audio_items: Vec<AppAudioItem>,
    audio_engine: Arc<PerAppAudioEngine>,

    clipboard: ClipboardManager,
    screenshot_watcher: ScreenshotWatcher,
    hotkeys: HotKeyManager,

    selected_tab: Tab,
    clip_filter: ClipFilter,
    clip_search: String,

    main_actions: Vec<Action>,
    clip_actions: Vec<Action>,
    slider_labels: HashMap<isize, Retained<NSTextField>>,
    main_clip_doc: Option<Retained<FlippedView>>,
    main_clip_start_y: f64,
    main_clip_list_container: Option<Retained<FlippedView>>,
    main_clip_count_label: Option<Retained<NSTextField>>,
    clip_list_container: Option<Retained<FlippedView>>,
    clip_count_label: Option<Retained<NSTextField>>,
    toast_view: Option<Retained<FlippedView>>,

    toast_message: Option<String>,
    toast_until: Option<Instant>,

    update_status: UpdateStatus,
    available_release: Option<UpdateInfo>,

    clean_categories: Vec<CleanCategory>,
    clean_selected: HashMap<String, bool>,
    clean_scanning: bool,
    clean_running: bool,
    clean_scanned: bool,
    clean_last_result: Option<CleanOutcome>,

    bg_tx: mpsc::Sender<BgMessage>,
    bg_rx: Receiver<BgMessage>,

    timers: Vec<Retained<NSTimer>>,
    local_monitor: Option<Retained<AnyObject>>,
}

impl AppController {
    fn new(mtm: MainThreadMarker) -> Self {
        prefs::register_defaults();
        let target = NexaActionTarget::new(mtm);
        let status_item = NSStatusBar::systemStatusBar().statusItemWithLength(-1.0 /* NSVariableStatusItemLength */);

        let popover = NSPopover::new(mtm);
        popover.setBehavior(NSPopoverBehavior::Transient);
        popover.setAnimates(true);
        popover.setContentSize(NSSize::new(PANEL_WIDTH, PANEL_HEIGHT));

        let main_vc = NSViewController::new(mtm);
        let main_root = FlippedView::new(mtm, NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(PANEL_WIDTH, PANEL_HEIGHT)));
        main_vc.setView(&main_root);
        popover.setContentViewController(Some(&main_vc));

        let clipboard_popover = NSPopover::new(mtm);
        clipboard_popover.setBehavior(NSPopoverBehavior::Transient);
        clipboard_popover.setAnimates(true);
        clipboard_popover.setContentSize(NSSize::new(380.0, 490.0));

        let clip_vc = NSViewController::new(mtm);
        let clip_root = FlippedView::new(mtm, NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(380.0, 490.0)));
        clip_vc.setView(&clip_root);
        clipboard_popover.setContentViewController(Some(&clip_vc));

        let (bg_tx, bg_rx) = mpsc::channel();
        let app_icon = load_app_icon();

        Self {
            mtm,
            target,
            status_item,
            popover,
            clipboard_popover,
            main_root,
            clip_root,
            whats_new_win: None,
            update_win: None,
            app_icon,
            last_status_summary: String::new(),
            monitor: Arc::new(std::sync::Mutex::new(SystemMonitor::new())),
            snapshot: SystemSnapshot::default(),
            audio_devices: Vec::new(),
            app_audio_items: Vec::new(),
            audio_engine: Arc::new(PerAppAudioEngine::new()),
            clipboard: ClipboardManager::new(),
            screenshot_watcher: ScreenshotWatcher::new(),
            hotkeys: HotKeyManager::new(),
            selected_tab: Tab::Overview,
            clip_filter: ClipFilter::All,
            clip_search: String::new(),
            main_actions: Vec::new(),
            clip_actions: Vec::new(),
            slider_labels: HashMap::new(),
            main_clip_doc: None,
            main_clip_start_y: 0.0,
            main_clip_list_container: None,
            main_clip_count_label: None,
            clip_list_container: None,
            clip_count_label: None,
            toast_view: None,
            toast_message: None,
            toast_until: None,
            update_status: UpdateStatus::Idle,
            available_release: None,
            clean_categories: Vec::new(),
            clean_selected: HashMap::new(),
            clean_scanning: false,
            clean_running: false,
            clean_scanned: false,
            clean_last_result: None,
            bg_tx,
            bg_rx,
            timers: Vec::new(),
            local_monitor: None,
        }
    }

    fn on_launch(&mut self) {
        if let Some(ref icon) = self.app_icon {
            let app = NSApplication::sharedApplication(self.mtm);
            unsafe { app.setApplicationIconImage(Some(icon)) };
        }

        if let Some(btn) = self.status_item.button(self.mtm) {
            unsafe {
                btn.setTarget(Some(&self.target));
                btn.setAction(Some(sel!(onStatusButton:)));
                btn.sendActionOn(NSEventMask::LeftMouseUp | NSEventMask::RightMouseUp);
            }
        }
        self.refresh_status_item();

        // Register global hotkeys
        self.hotkeys.register_clipboard_shortcut();
        if prefs::get_bool("enableCaptureHotKey", true) {
            self.hotkeys.register_capture_shortcut();
        }

        audio::install_audio_listeners();

        // Escape local event monitor
        unsafe {
            let block = block2::RcBlock::new(|ev: std::ptr::NonNull<NSEvent>| -> *mut NSEvent {
                let event = ev.as_ref();
                if event.keyCode() == 53 {
                    let mut consumed = false;
                    with_app(|app| {
                        if app.clipboard_popover.isShown() {
                            app.clipboard_popover.performClose(None);
                            consumed = true;
                        } else if app.popover.isShown() {
                            app.popover.performClose(None);
                            consumed = true;
                        }
                    });
                    if consumed {
                        return std::ptr::null_mut();
                    }
                }
                ev.as_ptr()
            });
            self.local_monitor = NSEvent::addLocalMonitorForEventsMatchingMask_handler(
                NSEventMask::KeyDown,
                &block,
            );
        }

        self.refresh_monitor();
        self.refresh_audio();

        // Check post-update What's New
        if let Some((ver, body)) = updater::check_whats_new_pending() {
            if !body.trim().is_empty() {
                self.show_whats_new_window(&ver, &body);
            } else {
                let tx = self.bg_tx.clone();
                std::thread::spawn(move || {
                    let fetched = updater::fetch_release_notes(&ver).unwrap_or_default();
                    let _ = tx.send(BgMessage::FetchedWhatsNew(ver, fetched));
                });
            }
        }

        // Timers
        unsafe {
            let t_fast = NSTimer::scheduledTimerWithTimeInterval_target_selector_userInfo_repeats(
                0.25,
                &self.target,
                sel!(onFastTick:),
                None,
                true,
            );
            let t_mon = NSTimer::scheduledTimerWithTimeInterval_target_selector_userInfo_repeats(
                2.0,
                &self.target,
                sel!(onMonitorTick:),
                None,
                true,
            );
            let t_aud = NSTimer::scheduledTimerWithTimeInterval_target_selector_userInfo_repeats(
                10.0,
                &self.target,
                sel!(onAudioTick:),
                None,
                true,
            );
            let t_upd = NSTimer::scheduledTimerWithTimeInterval_target_selector_userInfo_repeats(
                14400.0,
                &self.target,
                sel!(onUpdateTick:),
                None,
                true,
            );
            self.timers.extend([t_fast, t_mon, t_aud, t_upd]);

            // Initial update check 4s after launch
            if prefs::get_bool("autoCheckUpdates", true) {
                let _t_init = NSTimer::scheduledTimerWithTimeInterval_target_selector_userInfo_repeats(
                    4.0,
                    &self.target,
                    sel!(onUpdateTick:),
                    None,
                    false,
                );
            }
        }

        self.rebuild_main_ui();
    }

    fn on_terminate(&mut self) {
        for t in self.timers.drain(..) {
            t.invalidate();
        }
        audio::remove_audio_listeners();
        self.hotkeys.unregister_all();
        self.audio_engine.stop_all();
    }

    fn on_fast_tick(&mut self) {
        // 1. Hotkeys
        if let Some(hk_id) = hotkey::take_triggered_hotkey() {
            if hk_id == HOTKEY_TOGGLE_CLIPBOARD {
                self.toggle_clipboard_popover();
            } else if hk_id == HOTKEY_CAPTURE_SELECTION {
                self.capture_selection();
            }
        }

        // 2. Audio listener flag
        if audio::take_audio_dirty() {
            self.refresh_audio();
        }

        // 3. Screenshot watcher & pasteboard poll (throttled ~every 4 ticks = 1s via static counter)
        static mut TICK_COUNTER: u32 = 0;
        let run_1s = unsafe {
            TICK_COUNTER = TICK_COUNTER.wrapping_add(1);
            TICK_COUNTER % 4 == 0
        };
        if run_1s {
            let mut clip_changed = false;
            if prefs::get_bool("autoSyncScreenshots", true) {
                let new_shots = self.screenshot_watcher.poll_new_screenshots();
                for path in new_shots {
                    if self.clipboard.import_image(&path, true, true).is_some() {
                        clip_changed = true;
                        self.show_toast("Screenshot copied to clipboard");
                    }
                }
            } else {
                // Advance watcher timestamp without importing
                let _ = self.screenshot_watcher.poll_new_screenshots();
            }

            if self.clipboard.poll(false) {
                clip_changed = true;
            }
            if clip_changed {
                if self.popover.isShown() {
                    if self.selected_tab == Tab::Overview {
                        self.rebuild_main_ui();
                    } else if self.selected_tab == Tab::Clipboard {
                        self.rebuild_main_list_only();
                    }
                }
                if self.clipboard_popover.isShown() {
                    self.rebuild_clip_list_only();
                }
            }
        }

        // 4. Toast expiration (update overlay directly without rebuilding UI)
        if let Some(until) = self.toast_until {
            if Instant::now() >= until {
                self.toast_message = None;
                self.toast_until = None;
                self.render_toast_overlay();
            }
        }

        // 5. Drain background messages
        while let Ok(msg) = self.bg_rx.try_recv() {
            match msg {
                BgMessage::SysSnapshot(snap) => {
                    self.snapshot = snap;
                    self.refresh_status_item();
                    if self.popover.isShown() && self.selected_tab == Tab::Overview {
                        self.rebuild_main_ui();
                    }
                }
                BgMessage::AudioRefreshed(devs, mut apps) => {
                    self.audio_devices = devs;
                    for a in &mut apps {
                        if let Some(cur) = self.app_audio_items.iter().find(|c| c.bundle_id == a.bundle_id) {
                            a.volume = cur.volume;
                            a.is_muted = cur.is_muted;
                        }
                    }
                    self.app_audio_items = apps;
                    if self.popover.isShown()
                        && matches!(self.selected_tab, Tab::Overview | Tab::Sound)
                    {
                        self.rebuild_main_ui();
                    }
                }
                BgMessage::CaptureFinished(ok) => {
                    if self.clipboard.poll(true) || ok {
                        if self.popover.isShown() {
                            self.rebuild_main_ui();
                        }
                        if self.clipboard_popover.isShown() {
                            self.rebuild_clip_list_only();
                        }
                    }
                    self.show_toast(if ok {
                        "Screenshot copied to clipboard"
                    } else {
                        "Capture cancelled"
                    });
                }
                BgMessage::UpdateCheckResult(user_initiated, res) => {
                    match res {
                        Ok(Some(rel)) => {
                            self.available_release = Some(rel.clone());
                            self.update_status = UpdateStatus::Available;
                            if prefs::get_bool("autoInstallUpdates", true) && !user_initiated {
                                self.start_install_update(rel);
                            } else if user_initiated {
                                self.show_update_window();
                            }
                        }
                        Ok(None) => {
                            self.available_release = None;
                            self.update_status = UpdateStatus::UpToDate;
                        }
                        Err(err) => {
                            self.update_status = UpdateStatus::Failed(err.clone());
                            if user_initiated {
                                self.show_toast(&err);
                            }
                        }
                    }
                    if self.popover.isShown() {
                        self.rebuild_main_ui();
                    }
                }
                BgMessage::UpdateInstallResult(res) => match res {
                    Ok(true) => {
                        self.update_status = UpdateStatus::Installing;
                        let app = NSApplication::sharedApplication(self.mtm);
                        for w in app.windows().iter() {
                            w.orderOut(None);
                        }
                        std::process::exit(0);
                    }
                    Ok(false) => {
                        self.update_status = UpdateStatus::Idle;
                        if let Some(w) = &self.update_win {
                            w.close();
                        }
                    }
                    Err(e) => {
                        self.update_status = UpdateStatus::Failed(e.clone());
                        self.show_toast(&e);
                    }
                },
                BgMessage::AppAudioError(err) => {
                    self.show_toast(&err);
                }
                BgMessage::FetchedWhatsNew(ver, body) => {
                    if !body.is_empty() {
                        prefs::set_string("pendingWhatsNewBody", &body);
                    }
                    self.show_whats_new_window(&ver, &body);
                }
                BgMessage::CleanScanned(cats) => {
                    self.clean_scanning = false;
                    self.clean_scanned = true;
                    for c in &cats {
                        self.clean_selected
                            .entry(c.id.to_string())
                            .or_insert(c.default_enabled);
                    }
                    self.clean_categories = cats;
                    if self.popover.isShown() && self.selected_tab == Tab::Clean {
                        self.rebuild_main_ui();
                    }
                }
                BgMessage::CleanCompleted(outcome) => {
                    self.clean_running = false;
                    let freed_str = fmt::format_bytes(outcome.freed_bytes);
                    let mut parts = vec![format!("Cleaned {freed_str} ({} items)", outcome.removed_count)];
                    if outcome.failed_count > 0 {
                        parts.push(format!("{} skipped", outcome.failed_count));
                    }
                    if let Some(ref note) = outcome.admin_note {
                        parts.push(note.clone());
                    }
                    self.clean_last_result = Some(outcome);
                    self.refresh_monitor();
                    self.start_clean_scan();
                    self.show_toast(&parts.join(" · "));
                }
            }
        }
    }

    fn start_clean_scan(&mut self) {
        if self.clean_scanning || self.clean_running {
            return;
        }
        self.clean_scanning = true;
        if self.popover.isShown() && self.selected_tab == Tab::Clean {
            self.rebuild_main_ui();
        }
        let tx = self.bg_tx.clone();
        std::thread::spawn(move || {
            let cats = cleaner::scan_all();
            let _ = tx.send(BgMessage::CleanScanned(cats));
        });
    }

    fn start_clean_run(&mut self) {
        if self.clean_running || self.clean_scanning || self.clean_categories.is_empty() {
            return;
        }
        self.clean_running = true;
        self.clean_last_result = None;
        if self.popover.isShown() && self.selected_tab == Tab::Clean {
            self.rebuild_main_ui();
        }
        let cats = self.clean_categories.clone();
        let sel = self.clean_selected.clone();
        let tx = self.bg_tx.clone();
        std::thread::spawn(move || {
            let outcome = cleaner::clean_selected(&cats, &sel);
            let _ = tx.send(BgMessage::CleanCompleted(outcome));
        });
    }

    fn refresh_monitor(&self) {
        let mon = Arc::clone(&self.monitor);
        let tx = self.bg_tx.clone();
        std::thread::spawn(move || {
            if let Ok(mut guard) = mon.lock() {
                let snap = guard.snapshot();
                let _ = tx.send(BgMessage::SysSnapshot(snap));
            }
        });
    }

    fn refresh_audio(&self) {
        let engine = Arc::clone(&self.audio_engine);
        let tx = self.bg_tx.clone();
        let existing = self.app_audio_items.clone();
        std::thread::spawn(move || {
            let devs = audio::get_output_devices();
            let apps = audio::get_running_audio_apps(&existing);
            engine.synchronize(&apps);
            let _ = tx.send(BgMessage::AudioRefreshed(devs, apps));
        });
    }

    fn check_updates(&mut self, user_initiated: bool) {
        if self.update_status == UpdateStatus::Checking {
            return;
        }
        self.update_status = UpdateStatus::Checking;
        if self.popover.isShown() && self.selected_tab == Tab::Settings {
            self.rebuild_main_ui();
        }
        let tx = self.bg_tx.clone();
        std::thread::spawn(move || {
            let res = updater::check_latest_release();
            let _ = tx.send(BgMessage::UpdateCheckResult(user_initiated, res));
        });
    }

    fn start_install_update(&mut self, release: UpdateInfo) {
        self.update_status = UpdateStatus::Downloading;
        let tx = self.bg_tx.clone();
        std::thread::spawn(move || {
            let res = updater::download_and_install_sync(&release);
            let _ = tx.send(BgMessage::UpdateInstallResult(res));
        });
    }

    fn show_toast(&mut self, msg: &str) {
        self.toast_message = Some(msg.to_string());
        self.toast_until = Some(Instant::now() + Duration::from_millis(1800));
        if self.popover.isShown() {
            self.render_toast_overlay();
        }
    }

    fn render_toast_overlay(&mut self) {
        if let Some(old) = self.toast_view.take() {
            old.removeFromSuperview();
        }
        let Some(ref msg) = self.toast_message else {
            return;
        };
        let pal = self.palette();
        let toast_w = (msg.len() as f64 * 6.5 + 36.0).clamp(130.0, PANEL_WIDTH - 40.0);
        let pill = FlippedView::new(
            self.mtm,
            NSRect::new(
                NSPoint::new((PANEL_WIDTH - toast_w) * 0.5, 12.0),
                NSSize::new(toast_w, 30.0),
            ),
        );
        style_layer(
            &pill,
            Some((pal.card, 0.98)),
            15.0,
            Some((pal.accent, 0.45, 1.0)),
        );
        let lbl = make_label(
            self.mtm,
            NSRect::new(NSPoint::new(10.0, 7.0), NSSize::new(toast_w - 20.0, 16.0)),
            msg,
            11.0,
            true,
            false,
            ns_color(pal.ink, 1.0),
            NSTextAlignment::Center,
        );
        pill.addSubview(&lbl);
        self.main_root.addSubview(&pill);
        self.toast_view = Some(pill);
    }

    fn refresh_status_item(&mut self) {
        let Some(btn) = self.status_item.button(self.mtm) else {
            return;
        };
        let mode = prefs::get_string("menuBarMode", "compact");
        let cpu = self.snapshot.cpu_percent.round() as i32;
        let mem = self.snapshot.memory_percent.round() as i32;
        let disk = self.snapshot.disk_percent.round() as i32;
        let down = fmt::format_rate(self.snapshot.download_bps);
        let up = fmt::format_rate(self.snapshot.upload_bps);
        let temp_str = self
            .snapshot
            .cpu_temperature
            .map(|t| format!("{}°C", t.round() as i32))
            .unwrap_or_else(|| "N/A".to_string());

        let summary = if mode == "compact" {
            format!("CPU {cpu:2}% RAM {mem:2}%")
        } else {
            format!("CPU {cpu:2}% RAM {mem:2}% SSD {disk:2}% NET {down}")
        };
        if summary == self.last_status_summary {
            return;
        }
        self.last_status_summary = summary;

        let tooltip = format!(
            "NexaBar (⌘⇧V for Clipboard)\nCPU: {cpu}% ({temp_str}) | RAM: {mem}% | SSD: {disk}%\nNetwork: ↓{down} ↑{up}"
        );
        btn.setToolTip(Some(&NSString::from_str(&tooltip)));

        unsafe {
            let attr_cls = objc2::class!(NSMutableAttributedString);
            let res: Retained<AnyObject> = msg_send![msg_send![attr_cls, alloc], init];
            let font = NSFont::monospacedDigitSystemFontOfSize_weight(12.0, 0.0);
            let color = objc2_app_kit::NSColor::labelColor();
            let k_font = NSString::from_str("NSFont");
            let k_color = NSString::from_str("NSColor");
            let attrs = NSDictionary::from_slices(
                &[&*k_font, &*k_color],
                &[
                    (&*font as *const NSFont as *const AnyObject).as_ref().unwrap(),
                    (&*color as *const objc2_app_kit::NSColor as *const AnyObject)
                        .as_ref()
                        .unwrap(),
                ],
            );

            let append_sym = |res: &AnyObject, name: &str| {
                if let Some(img) = sf_symbol(name, 13.0, true) {
                    let att: Retained<AnyObject> = msg_send![
                        msg_send![objc2::class!(NSTextAttachment), alloc],
                        init
                    ];
                    let _: () = msg_send![&*att, setImage: &*img];
                    let bounds = NSRect::new(NSPoint::new(0.0, -2.2), NSSize::new(14.5, 13.5));
                    let _: () = msg_send![&*att, setBounds: bounds];
                    let sym_attr: Retained<NSAttributedString> = msg_send![
                        objc2::class!(NSAttributedString),
                        attributedStringWithAttachment: &*att
                    ];
                    let _: () = msg_send![res, appendAttributedString: &*sym_attr];
                }
            };
            let append_str = |res: &AnyObject, s: &str| {
                let ns = NSString::from_str(s);
                let part: Retained<NSAttributedString> = msg_send![
                    msg_send![objc2::class!(NSAttributedString), alloc],
                    initWithString: &*ns,
                    attributes: &*attrs
                ];
                let _: () = msg_send![res, appendAttributedString: &*part];
            };

            append_sym(&res, "cpu");
            if mode == "compact" {
                append_str(&res, &format!(" {cpu:2}%  "));
                append_sym(&res, "memorychip");
                append_str(&res, &format!(" {mem:2}%"));
            } else {
                append_str(&res, &format!(" {cpu:2}%  "));
                append_sym(&res, "memorychip");
                append_str(&res, &format!(" {mem:2}%  "));
                append_sym(&res, "internaldrive");
                append_str(&res, &format!(" {disk:2}%  "));
                append_sym(&res, "network");
                append_str(&res, &format!(" {down}"));
            }

            let attr_ref: &NSAttributedString = &*(&*res as *const AnyObject as *const NSAttributedString);
            btn.setAttributedTitle(attr_ref);
        }
    }

    fn handle_status_click(&mut self) {
        let app = NSApplication::sharedApplication(self.mtm);
        let is_right = app
            .currentEvent()
            .map(|e| e.r#type() == objc2_app_kit::NSEventType::RightMouseUp)
            .unwrap_or(false);
        if is_right {
            self.show_quick_menu();
        } else {
            self.toggle_main_popover();
        }
    }

    fn show_quick_menu(&self) {
        let Some(btn) = self.status_item.button(self.mtm) else {
            return;
        };
        let menu = NSMenu::new(self.mtm);
        let add = |title: &str, tag: isize| {
            let item = unsafe {
                NSMenuItem::initWithTitle_action_keyEquivalent(
                    self.mtm.alloc(),
                    &NSString::from_str(title),
                    Some(sel!(onMenuAction:)),
                    &NSString::from_str(""),
                )
            };
            unsafe { item.setTarget(Some(&self.target)) };
            item.setTag(tag);
            menu.addItem(&item);
        };
        add("Open NexaBar", 1);
        add("Clipboard History (⌘⇧V)", 2);
        menu.addItem(&NSMenuItem::separatorItem(self.mtm));
        add("Capture Selection → Clipboard (⌥⌘4)", 3);
        add("Open Activity Monitor", 4);
        add("Check for Updates...", 5);
        add("What’s New in NexaBar...", 6);
        menu.addItem(&NSMenuItem::separatorItem(self.mtm));
        add("Quit NexaBar", 7);

        let pt = NSPoint::new(0.0, btn.bounds().size.height + 2.0);
        menu.popUpMenuPositioningItem_atLocation_inView(None, pt, Some(&btn));
    }

    fn toggle_main_popover(&mut self) {
        if self.clipboard_popover.isShown() {
            unsafe { self.clipboard_popover.performClose(None) };
        }
        if self.popover.isShown() {
            unsafe { self.popover.performClose(None) };
        } else {
            self.open_main_popover();
        }
    }

    fn open_main_popover(&mut self) {
        let Some(btn) = self.status_item.button(self.mtm) else {
            return;
        };
        if self.clipboard_popover.isShown() {
            unsafe { self.clipboard_popover.performClose(None) };
        }
        self.rebuild_main_ui();
        self.popover
            .showRelativeToRect_ofView_preferredEdge(btn.bounds(), &btn, NSRectEdge::MinY);
        if let Some(win) = self.popover.contentViewController().and_then(|vc| vc.view().window()) {
            win.makeKeyWindow();
        }
        let app = NSApplication::sharedApplication(self.mtm);
        #[allow(deprecated)]
        app.activateIgnoringOtherApps(true);
    }

    fn toggle_clipboard_popover(&mut self) {
        let Some(btn) = self.status_item.button(self.mtm) else {
            return;
        };
        if self.popover.isShown() {
            unsafe { self.popover.performClose(None) };
        }
        if self.clipboard_popover.isShown() {
            unsafe { self.clipboard_popover.performClose(None) };
        } else {
            self.clipboard.poll(true);
            self.rebuild_clip_ui();
            self.clipboard_popover.showRelativeToRect_ofView_preferredEdge(
                btn.bounds(),
                &btn,
                NSRectEdge::MinY,
            );
            if let Some(win) = self
                .clipboard_popover
                .contentViewController()
                .and_then(|vc| vc.view().window())
            {
                win.makeKeyWindow();
            }
            let app = NSApplication::sharedApplication(self.mtm);
            #[allow(deprecated)]
            app.activateIgnoringOtherApps(true);
        }
    }

    fn capture_selection(&mut self) {
        if self.popover.isShown() {
            unsafe { self.popover.performClose(None) };
        }
        if self.clipboard_popover.isShown() {
            unsafe { self.clipboard_popover.performClose(None) };
        }
        let tx = self.bg_tx.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(250));
            let ok = screenshot::capture_selection_to_clipboard();
            std::thread::sleep(Duration::from_millis(150));
            let _ = tx.send(BgMessage::CaptureFinished(ok));
        });
    }

    fn open_activity_monitor(&self) {
        let url = NSURL::fileURLWithPath(&NSString::from_str(
            "/System/Applications/Utilities/Activity Monitor.app",
        ));
        NSWorkspace::sharedWorkspace().openURL(&url);
    }

    fn quit_app(&self) {
        let app = NSApplication::sharedApplication(self.mtm);
        app.terminate(None);
    }

    fn show_latest_patch_notes(&mut self) {
        let ver = updater::current_version();
        let saved = prefs::get_string("pendingWhatsNewBody", "");
        if !saved.is_empty() {
            self.show_whats_new_window(&ver, &saved);
        } else {
            let tx = self.bg_tx.clone();
            std::thread::spawn(move || {
                let fetched = updater::fetch_release_notes(&ver).unwrap_or_default();
                let _ = tx.send(BgMessage::FetchedWhatsNew(ver, fetched));
            });
        }
    }

    fn show_whats_new_window(&mut self, ver: &str, body: &str) {
        if let Some(old) = self.whats_new_win.take() {
            old.close();
        }
        let pal = self.palette();
        let win = build_notes_window(
            self.mtm,
            "What’s New in NexaBar",
            &format!("v{ver} • Updated automatically"),
            body,
            "sparkles",
            "Got it!",
            9002,
            None,
            0,
            &pal,
            &self.target,
            sel!(onWindowAction:),
        );
        apply_appearance(
            &win.contentView().unwrap(),
            &prefs::get_string("nexaAppearance", "system"),
        );
        win.makeKeyAndOrderFront(None);
        let app = NSApplication::sharedApplication(self.mtm);
        #[allow(deprecated)]
        app.activateIgnoringOtherApps(true);
        self.whats_new_win = Some(win);
    }

    fn show_update_window(&mut self) {
        if let Some(old) = self.update_win.take() {
            old.close();
        }
        let Some(ref rel) = self.available_release else {
            return;
        };
        let pal = self.palette();
        let size_note = if rel.dmg_size > 0 {
            format!(" • {}", fmt::format_bytes(rel.dmg_size))
        } else {
            String::new()
        };
        let subtitle = format!("v{}{} • Current: v{}", rel.version, size_note, updater::current_version());
        let win = build_notes_window(
            self.mtm,
            &rel.title,
            &subtitle,
            &rel.body,
            "arrow.up.circle.fill",
            "Install",
            9003,
            Some("Later"),
            9004,
            &pal,
            &self.target,
            sel!(onWindowAction:),
        );
        apply_appearance(
            &win.contentView().unwrap(),
            &prefs::get_string("nexaAppearance", "system"),
        );
        win.makeKeyAndOrderFront(None);
        let app = NSApplication::sharedApplication(self.mtm);
        #[allow(deprecated)]
        app.activateIgnoringOtherApps(true);
        self.update_win = Some(win);
    }

    fn handle_window_tag(&mut self, tag: isize) {
        match tag {
            9001 => {
                let ver = self
                    .available_release
                    .as_ref()
                    .map(|r| r.version.clone())
                    .unwrap_or_else(updater::current_version);
                let tag_name = if ver.starts_with('v') { ver } else { format!("v{ver}") };
                let url = NSURL::URLWithString(&NSString::from_str(&format!(
                    "https://github.com/{}/{}/releases/tag/{}",
                    updater::REPO_OWNER,
                    updater::REPO_NAME,
                    tag_name
                )));
                if let Some(u) = url {
                    NSWorkspace::sharedWorkspace().openURL(&u);
                }
            }
            9002 => {
                if let Some(w) = self.whats_new_win.take() {
                    w.close();
                }
            }
            9003 => {
                if let Some(rel) = self.available_release.clone() {
                    self.start_install_update(rel);
                    self.show_toast("Downloading update…");
                }
                if let Some(w) = self.update_win.take() {
                    w.close();
                }
            }
            9004 => {
                if let Some(w) = self.update_win.take() {
                    w.close();
                }
            }
            _ => {}
        }
    }

    fn palette(&self) -> Palette {
        let app_pref = prefs::get_string("nexaAppearance", "system");
        Palette::for_dark(resolve_is_dark(&app_pref))
    }

    fn push_main_action(&mut self, act: Action) -> isize {
        let idx = self.main_actions.len();
        self.main_actions.push(act);
        idx as isize
    }

    fn push_clip_action(&mut self, act: Action) -> isize {
        let idx = self.clip_actions.len();
        self.clip_actions.push(act);
        idx as isize
    }

    fn handle_action_tag(&mut self, tag: isize, sender: &AnyObject) {
        let Some(act) = self.main_actions.get(tag as usize).cloned() else {
            return;
        };
        self.execute_action(act, sender);
    }

    fn handle_clip_action_tag(&mut self, tag: isize, sender: &AnyObject) {
        let Some(act) = self.clip_actions.get(tag as usize).cloned() else {
            return;
        };
        self.execute_action(act, sender);
    }

    fn execute_action(&mut self, act: Action, sender: &AnyObject) {
        match act {
            Action::SelectTab(tab) => {
                self.selected_tab = tab;
                if tab == Tab::Clean && !self.clean_scanned && !self.clean_scanning {
                    self.start_clean_scan();
                } else {
                    self.rebuild_main_ui();
                }
            }
            Action::CaptureSelection => self.capture_selection(),
            Action::ToggleClipboardPopover => self.toggle_clipboard_popover(),
            Action::OpenActivityMonitor => self.open_activity_monitor(),
            Action::QuitApp => self.quit_app(),
            Action::SelectAudioDevice(id) => {
                for d in &mut self.audio_devices {
                    d.is_default_output = d.id == id;
                }
                if let Some(name) = self.audio_devices.iter().find(|d| d.id == id).map(|d| d.name.clone()) {
                    self.show_toast(&format!("Audio output: {name}"));
                }
                std::thread::spawn(move || {
                    audio::set_default_output_device(id);
                });
                self.rebuild_main_ui();
            }
            Action::ToggleDeviceMute(id, next_mute) => {
                if let Some(d) = self.audio_devices.iter_mut().find(|d| d.id == id) {
                    d.is_muted = next_mute;
                }
                std::thread::spawn(move || {
                    audio::set_device_mute(id, next_mute);
                });
                self.rebuild_main_ui();
            }
            Action::SetDeviceVolume(id) => {
                let val: f64 = unsafe { msg_send![sender, doubleValue] };
                let tag: isize = unsafe { msg_send![sender, tag] };
                if let Some(lbl) = self.slider_labels.get(&tag) {
                    lbl.setStringValue(&NSString::from_str(&format!("{}%", (val * 100.0).round() as i32)));
                }
                if let Some(d) = self.audio_devices.iter_mut().find(|d| d.id == id) {
                    d.volume = val;
                }
                audio::set_device_volume(id, val);
            }
            Action::ToggleAppMute(bid) => {
                if let Some(app) = self.app_audio_items.iter_mut().find(|a| a.bundle_id == bid) {
                    app.is_muted = !app.is_muted;
                    let muted = app.is_muted;
                    let vol = app.volume;
                    let name = app.name.clone();
                    let ids = app.process_object_ids.clone();
                    audio::save_app_mute(&bid, muted);
                    let eng = Arc::clone(&self.audio_engine);
                    let tx = self.bg_tx.clone();
                    std::thread::spawn(move || {
                        if let Err(e) = eng.apply(&bid, &name, &ids, vol, muted) {
                            let _ = tx.send(BgMessage::AppAudioError(e));
                        }
                    });
                }
                self.rebuild_main_ui();
            }
            Action::SetAppVolume(bid) => {
                let val: f64 = unsafe { msg_send![sender, doubleValue] };
                let tag: isize = unsafe { msg_send![sender, tag] };
                if let Some(lbl) = self.slider_labels.get(&tag) {
                    lbl.setStringValue(&NSString::from_str(&format!("{}%", (val * 100.0).round() as i32)));
                }
                if let Some(app) = self.app_audio_items.iter_mut().find(|a| a.bundle_id == bid) {
                    app.volume = val;
                    let muted = app.is_muted;
                    let name = app.name.clone();
                    let ids = app.process_object_ids.clone();
                    audio::save_app_volume(&bid, val);
                    if !self.audio_engine.try_update_active(&bid, val, muted) {
                        let eng = Arc::clone(&self.audio_engine);
                        let tx = self.bg_tx.clone();
                        std::thread::spawn(move || {
                            if let Err(e) = eng.apply(&bid, &name, &ids, val, muted) {
                                let _ = tx.send(BgMessage::AppAudioError(e));
                            }
                        });
                    }
                }
            }
            Action::SetClipFilter(f) => {
                self.clip_filter = f;
                if self.popover.isShown() && self.selected_tab == Tab::Clipboard {
                    self.rebuild_main_ui();
                }
                if self.clipboard_popover.isShown() {
                    self.rebuild_clip_ui();
                }
            }
            Action::ClearClipSearch => {
                self.clip_search.clear();
                if self.popover.isShown() && self.selected_tab == Tab::Clipboard {
                    self.rebuild_main_ui();
                }
                if self.clipboard_popover.isShown() {
                    self.rebuild_clip_ui();
                }
            }
            Action::ClearClipHistory => {
                let alert = NSAlert::new(self.mtm);
                alert.setMessageText(&NSString::from_str("Clear clipboard history?"));
                alert.setInformativeText(&NSString::from_str(
                    "Saved text and images will be removed from NexaBar.",
                ));
                alert.setAlertStyle(NSAlertStyle::Warning);
                alert.addButtonWithTitle(&NSString::from_str("Clear history"));
                alert.addButtonWithTitle(&NSString::from_str("Cancel"));
                if alert.runModal() == 1000 {
                    self.clipboard.clear();
                    self.show_toast("Clipboard history cleared");
                    if self.popover.isShown() {
                        self.rebuild_main_ui();
                    }
                    if self.clipboard_popover.isShown() {
                        self.rebuild_clip_ui();
                    }
                }
            }
            Action::CopyClipItem(id, close_standalone) => {
                if let Some(item) = self.clipboard.items.iter().find(|i| i.id == id).cloned() {
                    self.clipboard.copy_item(&item);
                    self.show_toast(if item.kind == ClipboardType::Image {
                        "Image Copied"
                    } else {
                        "Copied"
                    });
                }
                if close_standalone && self.clipboard_popover.isShown() {
                    unsafe { self.clipboard_popover.performClose(None) };
                }
            }
            Action::DeleteClipItem(id) => {
                self.clipboard.delete_item(&id);
                if self.popover.isShown() && self.selected_tab == Tab::Clipboard {
                    self.rebuild_main_list_only();
                }
                if self.clipboard_popover.isShown() {
                    self.rebuild_clip_list_only();
                }
            }
            Action::SetAppearance => {
                let seg: &NSSegmentedControl = unsafe { &*(sender as *const AnyObject as *const NSSegmentedControl) };
                let val = match seg.selectedSegment() {
                    1 => "light",
                    2 => "dark",
                    _ => "system",
                };
                prefs::set_string("nexaAppearance", val);
                self.rebuild_main_ui();
            }
            Action::SetMenuBarMode => {
                let seg: &NSSegmentedControl = unsafe { &*(sender as *const AnyObject as *const NSSegmentedControl) };
                let val = if seg.selectedSegment() == 1 { "balanced" } else { "compact" };
                prefs::set_string("menuBarMode", val);
                self.last_status_summary.clear();
                self.refresh_status_item();
                self.rebuild_main_ui();
            }
            Action::ToggleLaunchAtLogin => {
                let sw: &NSSwitch = unsafe { &*(sender as *const AnyObject as *const NSSwitch) };
                let on = sw.state() == 1;
                match prefs::set_launch_at_login(on) {
                    Ok(()) => self.show_toast(if on {
                        "Launch at login enabled"
                    } else {
                        "Launch at login disabled"
                    }),
                    Err(msg) => {
                        self.show_toast(&msg);
                        self.rebuild_main_ui();
                    }
                }
            }
            Action::ToggleAutoSyncScreenshots => {
                let sw: &NSSwitch = unsafe { &*(sender as *const AnyObject as *const NSSwitch) };
                prefs::set_bool("autoSyncScreenshots", sw.state() == 1);
            }
            Action::ToggleCaptureHotKey => {
                let sw: &NSSwitch = unsafe { &*(sender as *const AnyObject as *const NSSwitch) };
                let on = sw.state() == 1;
                prefs::set_bool("enableCaptureHotKey", on);
                if on {
                    self.hotkeys.register_capture_shortcut();
                    self.show_toast("Capture shortcut (⌥⌘4) enabled");
                } else {
                    self.hotkeys.unregister_capture_shortcut();
                    self.show_toast("Capture shortcut disabled");
                }
            }
            Action::ToggleAutoInstallUpdates => {
                let sw: &NSSwitch = unsafe { &*(sender as *const AnyObject as *const NSSwitch) };
                prefs::set_bool("autoInstallUpdates", sw.state() == 1);
            }
            Action::ShowWhatsNew => self.show_latest_patch_notes(),
            Action::CheckForUpdates => self.check_updates(true),
            Action::ShowUpdateWindow => self.show_update_window(),
            Action::CloseClipboardPopover => {
                if self.clipboard_popover.isShown() {
                    unsafe { self.clipboard_popover.performClose(None) };
                }
            }
            Action::ScanClean => self.start_clean_scan(),
            Action::RunClean => self.start_clean_run(),
            Action::ToggleCleanCategory(id) => {
                let sw: &NSSwitch = unsafe { &*(sender as *const AnyObject as *const NSSwitch) };
                self.clean_selected.insert(id, sw.state() == 1);
                self.rebuild_main_ui();
            }
        }
    }

    fn filtered_clipboard_items(&self) -> Vec<ClipboardItem> {
        let q = self.clip_search.trim().to_lowercase();
        self.clipboard
            .items
            .iter()
            .filter(|item| {
                let type_ok = match self.clip_filter {
                    ClipFilter::All => true,
                    ClipFilter::Text => item.kind == ClipboardType::Text,
                    ClipFilter::Images => item.kind == ClipboardType::Image,
                };
                if !type_ok {
                    return false;
                }
                if q.is_empty() {
                    return true;
                }
                if item.kind == ClipboardType::Text {
                    item.text
                        .as_deref()
                        .map(|t| t.to_lowercase().contains(&q))
                        .unwrap_or(false)
                } else {
                    "image media screenshot photo".contains(&q)
                }
            })
            .cloned()
            .collect()
    }

    fn copy_first_filtered(&mut self, close_standalone: bool) {
        if let Some(first) = self.filtered_clipboard_items().into_iter().next() {
            self.clipboard.copy_item(&first);
            self.show_toast(if first.kind == ClipboardType::Image {
                "Image Copied"
            } else {
                "Copied"
            });
            if close_standalone && self.clipboard_popover.isShown() {
                unsafe { self.clipboard_popover.performClose(None) };
            }
        }
    }

    // --- UI Construction ---

    fn rebuild_main_ui(&mut self) {
        let app_pref = prefs::get_string("nexaAppearance", "system");
        apply_appearance(&self.main_root, &app_pref);
        let pal = self.palette();

        clear_subviews(&self.main_root);
        self.main_actions.clear();
        self.slider_labels.clear();
        self.main_clip_doc = None;
        self.main_clip_list_container = None;
        self.main_clip_count_label = None;
        self.toast_view = None;
        style_layer(&self.main_root, Some((pal.bg, 1.0)), 0.0, None);

        // 1. Header (0..72)
        self.build_header(&pal);

        // 2. Segmented Tab Bar (72..120)
        self.build_nav(&pal);

        // 3. Scrollable Content (120..568)
        let content_h = PANEL_HEIGHT - 120.0 - 44.0;
        let doc_w = PANEL_WIDTH - 32.0;
        let doc = FlippedView::new(self.mtm, NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(doc_w, content_h)));
        let y_end = match self.selected_tab {
            Tab::Overview => self.build_overview(&doc, doc_w, &pal),
            Tab::Sound => self.build_sound(&doc, doc_w, &pal),
            Tab::Clipboard => self.build_clipboard_tab(&doc, doc_w, &pal),
            Tab::Clean => self.build_clean(&doc, doc_w, &pal),
            Tab::Settings => self.build_settings(&doc, doc_w, &pal),
        };
        doc.setFrame(NSRect::new(
            NSPoint::new(0.0, 0.0),
            NSSize::new(doc_w, y_end.max(content_h)),
        ));
        let sv = make_scroll_view(
            self.mtm,
            NSRect::new(NSPoint::new(16.0, 120.0), NSSize::new(doc_w, content_h)),
            &doc,
        );
        self.main_root.addSubview(&sv);

        // 4. Footer (568..612)
        self.build_footer(&pal);

        // 5. Floating Toast Overlay
        self.render_toast_overlay();
    }

    fn build_header(&self, pal: &Palette) {
        if let Some(ref icon) = self.app_icon {
            let iv = make_image_view(
                self.mtm,
                NSRect::new(NSPoint::new(20.0, 18.0), NSSize::new(38.0, 38.0)),
                icon,
                None,
            );
            style_layer(&iv, None, 10.0, None);
            unsafe {
                let layer: *mut AnyObject = msg_send![&*iv, layer];
                if !layer.is_null() {
                    let _: () = msg_send![layer, setMasksToBounds: true];
                }
            }
            self.main_root.addSubview(&iv);
        }

        let title = make_label(
            self.mtm,
            NSRect::new(NSPoint::new(68.0, 18.0), NSSize::new(180.0, 22.0)),
            "NexaBar",
            17.0,
            true,
            false,
            ns_color(pal.ink, 1.0),
            NSTextAlignment::Left,
        );
        self.main_root.addSubview(&title);

        let sub = make_label(
            self.mtm,
            NSRect::new(NSPoint::new(68.0, 41.0), NSSize::new(210.0, 14.0)),
            "A little space. A clearer day.",
            10.5,
            false,
            false,
            ns_color(pal.secondary, 1.0),
            NSTextAlignment::Left,
        );
        self.main_root.addSubview(&sub);

        // Live badge pill using Soft Sage (#B2BD7E)
        let live = FlippedView::new(
            self.mtm,
            NSRect::new(NSPoint::new(PANEL_WIDTH - 76.0, 26.0), NSSize::new(56.0, 22.0)),
        );
        style_layer(&live, Some((pal.sage, 0.14)), 11.0, Some((pal.sage, 0.25, 0.7)));
        let dot = FlippedView::new(self.mtm, NSRect::new(NSPoint::new(9.0, 8.0), NSSize::new(6.0, 6.0)));
        style_layer(&dot, Some((pal.sage, 1.0)), 3.0, None);
        live.addSubview(&dot);
        let live_lbl = make_label(
            self.mtm,
            NSRect::new(NSPoint::new(18.0, 4.0), NSSize::new(32.0, 14.0)),
            "Live",
            10.0,
            true,
            false,
            ns_color(pal.ink, 0.9),
            NSTextAlignment::Left,
        );
        live.addSubview(&live_lbl);
        self.main_root.addSubview(&live);
    }

    fn build_nav(&mut self, pal: &Palette) {
        let track_w = PANEL_WIDTH - 32.0;
        let track = FlippedView::new(
            self.mtm,
            NSRect::new(NSPoint::new(16.0, 72.0), NSSize::new(track_w, 36.0)),
        );
        style_layer(&track, Some((pal.soft, pal.soft_alpha)), 12.0, None);

        let tabs = [
            (Tab::Overview, "Overview", "square.grid.2x2"),
            (Tab::Sound, "Sound", "speaker.wave.2"),
            (Tab::Clipboard, "Clips", "doc.on.clipboard"),
            (Tab::Clean, "Clean", "leaf"),
            (Tab::Settings, "Settings", "slider.horizontal.3"),
        ];
        let btn_w = (track_w - 8.0) / 5.0;
        for (i, (tab, label, sym)) in tabs.iter().enumerate() {
            let active = self.selected_tab == *tab;
            let x = 4.0 + i as f64 * btn_w;
            let box_v = FlippedView::new(
                self.mtm,
                NSRect::new(NSPoint::new(x, 4.0), NSSize::new(btn_w, 28.0)),
            );
            if active {
                style_layer(
                    &box_v,
                    Some((pal.card, 1.0)),
                    9.0,
                    Some((pal.hairline, pal.hairline_alpha, 0.7)),
                );
            }

            let fg = if active { pal.accent } else { pal.secondary };
            if let Some(icon) = sf_symbol(sym, 10.0, active) {
                let iv = make_image_view(
                    self.mtm,
                    NSRect::new(NSPoint::new(7.0, 8.5), NSSize::new(11.0, 11.0)),
                    &icon,
                    Some(ns_color(fg, 1.0)),
                );
                box_v.addSubview(&iv);
            }
            let lbl = make_label(
                self.mtm,
                NSRect::new(NSPoint::new(20.0, 7.0), NSSize::new(btn_w - 22.0, 14.0)),
                label,
                10.0,
                active,
                false,
                ns_color(fg, 1.0),
                NSTextAlignment::Left,
            );
            box_v.addSubview(&lbl);

            let tag = self.push_main_action(Action::SelectTab(*tab));
            let btn = make_button(
                self.mtm,
                NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(btn_w, 28.0)),
                "",
                &self.target,
                sel!(onAction:),
                tag,
                None,
            );
            box_v.addSubview(&btn);
            track.addSubview(&box_v);
        }
        self.main_root.addSubview(&track);
    }

    fn build_overview(&mut self, doc: &FlippedView, w: f64, pal: &Palette) -> f64 {
        let mut y = 4.0;

        // Optional update banner if user turned off auto-install
        if let Some(ref rel) = self.available_release {
            let banner = FlippedView::new(doc.mtm(), NSRect::new(NSPoint::new(0.0, y), NSSize::new(w, 38.0)));
            style_layer(&banner, Some((pal.accent, 0.12)), 12.0, Some((pal.accent, 0.25, 0.7)));
            let lbl = make_label(
                doc.mtm(),
                NSRect::new(NSPoint::new(14.0, 11.0), NSSize::new(w - 50.0, 16.0)),
                &format!("NexaBar {} is ready", rel.version),
                11.0,
                true,
                false,
                ns_color(pal.ink, 1.0),
                NSTextAlignment::Left,
            );
            banner.addSubview(&lbl);
            let tag = self.push_main_action(Action::ShowUpdateWindow);
            let btn = make_button(
                doc.mtm(),
                NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(w, 38.0)),
                "",
                &self.target,
                sel!(onAction:),
                tag,
                None,
            );
            banner.addSubview(&btn);
            doc.addSubview(&banner);
            y += 48.0;
        }

        doc.addSubview(&make_section_heading(
            doc.mtm(),
            y,
            w,
            "Your Mac, at a glance",
            "Updates every 2s",
            pal,
        ));
        y += 24.0;

        // 3 Ring Gauges Card (CPU -> Moss/Accent, Memory -> Sage, Storage -> Sand)
        let gauges_card = make_card(doc.mtm(), NSRect::new(NSPoint::new(0.0, y), NSSize::new(w, 128.0)), pal, 16.0);
        let col_w = (w - 20.0) / 3.0;
        let mem_detail = format!(
            "{} / {}",
            fmt::format_gigabytes(self.snapshot.memory_used_gb),
            fmt::format_gigabytes(self.snapshot.memory_total_gb)
        );
        let disk_detail = format!(
            "{} / {}",
            fmt::format_gigabytes(self.snapshot.disk_used_gb),
            fmt::format_gigabytes(self.snapshot.disk_total_gb)
        );

        let g1 = RingGaugeView::new(
            doc.mtm(),
            NSRect::new(NSPoint::new(10.0, 12.0), NSSize::new(col_w, 108.0)),
            "CPU",
            "cpu",
            self.snapshot.cpu_percent,
            "Live usage",
            pal.accent,
            pal,
        );
        let g2 = RingGaugeView::new(
            doc.mtm(),
            NSRect::new(NSPoint::new(10.0 + col_w, 12.0), NSSize::new(col_w, 108.0)),
            "Memory",
            "memorychip",
            self.snapshot.memory_percent,
            &mem_detail,
            pal.sage,
            pal,
        );
        let g3 = RingGaugeView::new(
            doc.mtm(),
            NSRect::new(NSPoint::new(10.0 + col_w * 2.0, 12.0), NSSize::new(col_w, 108.0)),
            "Storage",
            "internaldrive",
            self.snapshot.disk_percent,
            &disk_detail,
            pal.sand,
            pal,
        );
        gauges_card.addSubview(&g1);
        gauges_card.addSubview(&g2);
        gauges_card.addSubview(&g3);
        doc.addSubview(&gauges_card);
        y += 136.0;

        // 3 Metric Cards (Temperature -> Sand, Download -> Sage, Upload -> Olive)
        let tile_w = (w - 16.0) / 3.0;
        let temp_val = self
            .snapshot
            .cpu_temperature
            .map(|t| format!("{} °C", t.round() as i32))
            .unwrap_or_else(|| "Unavailable".to_string());
        let metrics = [
            ("Temperature", "thermometer.medium", temp_val, pal.sand),
            ("Download", "arrow.down", fmt::format_rate(self.snapshot.download_bps), pal.sage),
            ("Upload", "arrow.up", fmt::format_rate(self.snapshot.upload_bps), pal.olive),
        ];
        for (i, (title, sym, val, tint)) in metrics.iter().enumerate() {
            let x = i as f64 * (tile_w + 8.0);
            let card = make_card(doc.mtm(), NSRect::new(NSPoint::new(x, y), NSSize::new(tile_w, 72.0)), pal, 16.0);
            if let Some(icon) = sf_symbol(sym, 12.0, true) {
                let iv = make_image_view(
                    doc.mtm(),
                    NSRect::new(NSPoint::new(12.0, 11.0), NSSize::new(14.0, 14.0)),
                    &icon,
                    Some(ns_color(*tint, 1.0)),
                );
                card.addSubview(&iv);
            }
            let val_lbl = make_label(
                doc.mtm(),
                NSRect::new(NSPoint::new(12.0, 30.0), NSSize::new(tile_w - 24.0, 17.0)),
                val,
                12.5,
                true,
                true,
                ns_color(pal.ink, 1.0),
                NSTextAlignment::Left,
            );
            card.addSubview(&val_lbl);
            let t_lbl = make_label(
                doc.mtm(),
                NSRect::new(NSPoint::new(12.0, 49.0), NSSize::new(tile_w - 24.0, 13.0)),
                title,
                9.5,
                false,
                false,
                ns_color(pal.secondary, 1.0),
                NSTextAlignment::Left,
            );
            card.addSubview(&t_lbl);
            doc.addSubview(&card);
        }
        y += 88.0;

        doc.addSubview(&make_section_heading(
            doc.mtm(),
            y,
            w,
            "Make room for your next idea",
            "",
            pal,
        ));
        y += 24.0;

        // 2 Quick Actions: Capture & Clipboard
        let qa_w = (w - 8.0) / 2.0;
        let clip_count = format!("{} saved items", self.clipboard.items.len());
        let qas = [
            ("Capture", "Select & copy", "viewfinder", Action::CaptureSelection),
            ("Clipboard", clip_count.as_str(), "doc.on.clipboard", Action::SelectTab(Tab::Clipboard)),
        ];
        for (i, (title, detail, sym, act)) in qas.into_iter().enumerate() {
            let x = i as f64 * (qa_w + 8.0);
            let card = make_card(doc.mtm(), NSRect::new(NSPoint::new(x, y), NSSize::new(qa_w, 60.0)), pal, 16.0);
            let ibox = FlippedView::new(doc.mtm(), NSRect::new(NSPoint::new(12.0, 13.0), NSSize::new(34.0, 34.0)));
            style_layer(&ibox, Some((pal.accent, 0.12)), 10.0, None);
            if let Some(icon) = sf_symbol(sym, 15.0, false) {
                let iv = make_image_view(
                    doc.mtm(),
                    NSRect::new(NSPoint::new(8.0, 8.0), NSSize::new(18.0, 18.0)),
                    &icon,
                    Some(ns_color(pal.accent, 1.0)),
                );
                ibox.addSubview(&iv);
            }
            card.addSubview(&ibox);
            card.addSubview(&make_label(
                doc.mtm(),
                NSRect::new(NSPoint::new(54.0, 14.0), NSSize::new(qa_w - 64.0, 16.0)),
                title,
                12.0,
                true,
                false,
                ns_color(pal.ink, 1.0),
                NSTextAlignment::Left,
            ));
            card.addSubview(&make_label(
                doc.mtm(),
                NSRect::new(NSPoint::new(54.0, 32.0), NSSize::new(qa_w - 64.0, 13.0)),
                detail,
                9.5,
                false,
                false,
                ns_color(pal.secondary, 1.0),
                NSTextAlignment::Left,
            ));
            let tag = self.push_main_action(act);
            card.addSubview(&make_button(
                doc.mtm(),
                NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(qa_w, 60.0)),
                "",
                &self.target,
                sel!(onAction:),
                tag,
                None,
            ));
            doc.addSubview(&card);
        }
        y += 68.0;

        // Sound summary card
        let snd_card = make_card(doc.mtm(), NSRect::new(NSPoint::new(0.0, y), NSSize::new(w, 60.0)), pal, 16.0);
        if let Some(icon) = sf_symbol("speaker.wave.2", 14.0, true) {
            let iv = make_image_view(
                doc.mtm(),
                NSRect::new(NSPoint::new(14.0, 21.0), NSSize::new(18.0, 18.0)),
                &icon,
                Some(ns_color(pal.accent, 1.0)),
            );
            snd_card.addSubview(&iv);
        }
        snd_card.addSubview(&make_label(
            doc.mtm(),
            NSRect::new(NSPoint::new(42.0, 13.0), NSSize::new(w - 92.0, 16.0)),
            "Sound, in your control",
            12.0,
            true,
            false,
            ns_color(pal.ink, 1.0),
            NSTextAlignment::Left,
        ));
        let dev_name = self
            .audio_devices
            .iter()
            .find(|d| d.is_default_output)
            .map(|d| d.name.as_str())
            .unwrap_or("Choose an output in Sound");
        snd_card.addSubview(&make_label(
            doc.mtm(),
            NSRect::new(NSPoint::new(42.0, 31.0), NSSize::new(w - 92.0, 14.0)),
            dev_name,
            10.5,
            false,
            false,
            ns_color(pal.secondary, 1.0),
            NSTextAlignment::Left,
        ));
        let arrow_box = FlippedView::new(doc.mtm(), NSRect::new(NSPoint::new(w - 42.0, 15.0), NSSize::new(28.0, 28.0)));
        style_layer(&arrow_box, Some((pal.soft, pal.soft_alpha)), 8.0, None);
        if let Some(icon) = sf_symbol("arrow.up.right", 11.0, true) {
            arrow_box.addSubview(&make_image_view(
                doc.mtm(),
                NSRect::new(NSPoint::new(8.0, 8.0), NSSize::new(12.0, 12.0)),
                &icon,
                Some(ns_color(pal.ink, 1.0)),
            ));
        }
        snd_card.addSubview(&arrow_box);
        let tag = self.push_main_action(Action::SelectTab(Tab::Sound));
        snd_card.addSubview(&make_button(
            doc.mtm(),
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(w, 60.0)),
            "",
            &self.target,
            sel!(onAction:),
            tag,
            Some("Open sound controls"),
        ));
        doc.addSubview(&snd_card);

        y + 72.0
    }

    fn build_sound(&mut self, doc: &FlippedView, w: f64, pal: &Palette) -> f64 {
        let mut y = 4.0;
        doc.addSubview(&make_section_heading(doc.mtm(), y, w, "Output devices", "Select to switch", pal));
        y += 24.0;

        let devs = self.audio_devices.clone();
        if devs.is_empty() {
            let empty = make_card(doc.mtm(), NSRect::new(NSPoint::new(0.0, y), NSSize::new(w, 96.0)), pal, 16.0);
            empty.addSubview(&make_label(
                doc.mtm(),
                NSRect::new(NSPoint::new(16.0, 28.0), NSSize::new(w - 32.0, 18.0)),
                "Finding your audio devices",
                13.0,
                true,
                false,
                ns_color(pal.ink, 1.0),
                NSTextAlignment::Center,
            ));
            empty.addSubview(&make_label(
                doc.mtm(),
                NSRect::new(NSPoint::new(16.0, 50.0), NSSize::new(w - 32.0, 16.0)),
                "Connected outputs will appear here.",
                11.0,
                false,
                false,
                ns_color(pal.secondary, 1.0),
                NSTextAlignment::Center,
            ));
            doc.addSubview(&empty);
            y += 108.0;
        } else {
            let row_h = 68.0;
            let card_h = 12.0 + devs.len() as f64 * row_h;
            let card = make_card(doc.mtm(), NSRect::new(NSPoint::new(0.0, y), NSSize::new(w, card_h)), pal, 16.0);
            for (idx, d) in devs.iter().enumerate() {
                let ry = 12.0 + idx as f64 * row_h;
                let ibox = FlippedView::new(doc.mtm(), NSRect::new(NSPoint::new(12.0, ry), NSSize::new(26.0, 26.0)));
                style_layer(&ibox, Some((pal.soft, pal.soft_alpha)), 8.0, None);
                if let Some(icon) = sf_symbol(d.icon_symbol(), 12.0, false) {
                    ibox.addSubview(&make_image_view(
                        doc.mtm(),
                        NSRect::new(NSPoint::new(6.0, 6.0), NSSize::new(14.0, 14.0)),
                        &icon,
                        Some(ns_color(if d.is_default_output { pal.accent } else { pal.secondary }, 1.0)),
                    ));
                }
                card.addSubview(&ibox);
                card.addSubview(&make_label(
                    doc.mtm(),
                    NSRect::new(NSPoint::new(46.0, ry + 5.0), NSSize::new(w - 130.0, 16.0)),
                    &d.name,
                    12.0,
                    true,
                    false,
                    ns_color(pal.ink, 1.0),
                    NSTextAlignment::Left,
                ));
                if d.is_default_output {
                    let sel_pill = FlippedView::new(
                        doc.mtm(),
                        NSRect::new(NSPoint::new(w - 76.0, ry + 3.0), NSSize::new(62.0, 20.0)),
                    );
                    style_layer(&sel_pill, Some((pal.accent, 0.14)), 10.0, None);
                    sel_pill.addSubview(&make_label(
                        doc.mtm(),
                        NSRect::new(NSPoint::new(4.0, 4.0), NSSize::new(54.0, 12.0)),
                        "Selected",
                        9.0,
                        true,
                        false,
                        ns_color(pal.accent, 1.0),
                        NSTextAlignment::Center,
                    ));
                    card.addSubview(&sel_pill);
                }
                let sel_tag = self.push_main_action(Action::SelectAudioDevice(d.id));
                card.addSubview(&make_button(
                    doc.mtm(),
                    NSRect::new(NSPoint::new(12.0, ry), NSSize::new(w - 24.0, 28.0)),
                    "",
                    &self.target,
                    sel!(onAction:),
                    sel_tag,
                    Some("Select output device"),
                ));

                // Mute + Slider + %
                let mute_tag = self.push_main_action(Action::ToggleDeviceMute(d.id, !d.is_muted));
                let mute_btn = make_button(
                    doc.mtm(),
                    NSRect::new(NSPoint::new(12.0, ry + 32.0), NSSize::new(26.0, 26.0)),
                    "",
                    &self.target,
                    sel!(onAction:),
                    mute_tag,
                    Some(if d.is_muted { "Unmute" } else { "Mute" }),
                );
                style_layer(&mute_btn, Some((pal.soft, pal.soft_alpha)), 8.0, None);
                if let Some(icon) = sf_symbol(if d.is_muted { "speaker.slash" } else { "speaker.wave.2" }, 11.0, false) {
                    mute_btn.setImage(Some(&icon));
                    unsafe {
                        let c = ns_color(if d.is_muted { pal.accent } else { pal.secondary }, 1.0);
                        let _: () = msg_send![&*mute_btn, setContentTintColor: &*c];
                    }
                }
                card.addSubview(&mute_btn);

                let sl_tag = self.push_main_action(Action::SetDeviceVolume(d.id));
                card.addSubview(&make_slider(
                    doc.mtm(),
                    NSRect::new(NSPoint::new(46.0, ry + 35.0), NSSize::new(w - 98.0, 20.0)),
                    d.volume,
                    pal,
                    &self.target,
                    sel!(onAction:),
                    sl_tag,
                ));
                let pct_lbl = make_label(
                    doc.mtm(),
                    NSRect::new(NSPoint::new(w - 46.0, ry + 38.0), NSSize::new(34.0, 14.0)),
                    &format!("{}%", (d.volume * 100.0).round() as i32),
                    10.0,
                    false,
                    true,
                    ns_color(pal.secondary, 1.0),
                    NSTextAlignment::Right,
                );
                card.addSubview(&pct_lbl);
                self.slider_labels.insert(sl_tag, pct_lbl);
            }
            doc.addSubview(&card);
            y += card_h + 16.0;
        }

        let apps = self.app_audio_items.clone();
        doc.addSubview(&make_section_heading(
            doc.mtm(),
            y,
            w,
            "App volume",
            &format!("{} active", apps.len()),
            pal,
        ));
        y += 24.0;

        if apps.is_empty() {
            let empty = make_card(doc.mtm(), NSRect::new(NSPoint::new(0.0, y), NSSize::new(w, 96.0)), pal, 16.0);
            empty.addSubview(&make_label(
                doc.mtm(),
                NSRect::new(NSPoint::new(16.0, 28.0), NSSize::new(w - 32.0, 18.0)),
                "A quiet moment",
                13.0,
                true,
                false,
                ns_color(pal.ink, 1.0),
                NSTextAlignment::Center,
            ));
            empty.addSubview(&make_label(
                doc.mtm(),
                NSRect::new(NSPoint::new(16.0, 50.0), NSSize::new(w - 32.0, 16.0)),
                "Play audio in an app to adjust its volume here.",
                11.0,
                false,
                false,
                ns_color(pal.secondary, 1.0),
                NSTextAlignment::Center,
            ));
            doc.addSubview(&empty);
            y += 108.0;
        } else {
            let row_h = 68.0;
            let card_h = 12.0 + apps.len() as f64 * row_h;
            let card = make_card(doc.mtm(), NSRect::new(NSPoint::new(0.0, y), NSSize::new(w, card_h)), pal, 16.0);
            for (idx, a) in apps.iter().enumerate() {
                let ry = 12.0 + idx as f64 * row_h;
                let app_icon = NSRunningApplication::runningApplicationWithProcessIdentifier(a.pid)
                    .and_then(|ra| ra.icon())
                    .or_else(|| sf_symbol("app.fill", 16.0, false));
                if let Some(ref icon) = app_icon {
                    let iv = make_image_view(
                        doc.mtm(),
                        NSRect::new(NSPoint::new(12.0, ry), NSSize::new(24.0, 24.0)),
                        icon,
                        None,
                    );
                    card.addSubview(&iv);
                }
                card.addSubview(&make_label(
                    doc.mtm(),
                    NSRect::new(NSPoint::new(44.0, ry + 4.0), NSSize::new(w - 110.0, 16.0)),
                    &a.name,
                    12.0,
                    true,
                    false,
                    ns_color(pal.ink, 1.0),
                    NSTextAlignment::Left,
                ));
                if a.is_muted {
                    card.addSubview(&make_label(
                        doc.mtm(),
                        NSRect::new(NSPoint::new(w - 60.0, ry + 5.0), NSSize::new(46.0, 14.0)),
                        "Muted",
                        9.5,
                        false,
                        false,
                        ns_color(pal.secondary, 1.0),
                        NSTextAlignment::Right,
                    ));
                }

                let mute_tag = self.push_main_action(Action::ToggleAppMute(a.bundle_id.clone()));
                let mute_btn = make_button(
                    doc.mtm(),
                    NSRect::new(NSPoint::new(12.0, ry + 32.0), NSSize::new(26.0, 26.0)),
                    "",
                    &self.target,
                    sel!(onAction:),
                    mute_tag,
                    Some(if a.is_muted { "Unmute" } else { "Mute" }),
                );
                style_layer(&mute_btn, Some((pal.soft, pal.soft_alpha)), 8.0, None);
                if let Some(icon) = sf_symbol(if a.is_muted { "speaker.slash" } else { "speaker.wave.2" }, 11.0, false) {
                    mute_btn.setImage(Some(&icon));
                    unsafe {
                        let c = ns_color(if a.is_muted { pal.accent } else { pal.secondary }, 1.0);
                        let _: () = msg_send![&*mute_btn, setContentTintColor: &*c];
                    }
                }
                card.addSubview(&mute_btn);

                let sl_tag = self.push_main_action(Action::SetAppVolume(a.bundle_id.clone()));
                card.addSubview(&make_slider(
                    doc.mtm(),
                    NSRect::new(NSPoint::new(46.0, ry + 35.0), NSSize::new(w - 98.0, 20.0)),
                    a.volume,
                    pal,
                    &self.target,
                    sel!(onAction:),
                    sl_tag,
                ));
                let pct_lbl = make_label(
                    doc.mtm(),
                    NSRect::new(NSPoint::new(w - 46.0, ry + 38.0), NSSize::new(34.0, 14.0)),
                    &format!("{}%", (a.volume * 100.0).round() as i32),
                    10.0,
                    false,
                    true,
                    ns_color(pal.secondary, 1.0),
                    NSTextAlignment::Right,
                );
                card.addSubview(&pct_lbl);
                self.slider_labels.insert(sl_tag, pct_lbl);
            }
            doc.addSubview(&card);
            y += card_h + 12.0;
        }
        y
    }

    fn build_clipboard_tab(&mut self, doc: &FlippedView, w: f64, pal: &Palette) -> f64 {
        let mut y = self.build_clipboard_controls(doc, 4.0, w, pal, false);
        self.main_clip_start_y = y;
        let list_container = FlippedView::new(doc.mtm(), NSRect::new(NSPoint::new(0.0, y), NSSize::new(w, 200.0)));
        let list_h = self.populate_clipboard_rows(&list_container, w, pal, false);
        list_container.setFrame(NSRect::new(NSPoint::new(0.0, y), NSSize::new(w, list_h)));
        doc.addSubview(&list_container);
        self.main_clip_doc = Some(doc.retain());
        self.main_clip_list_container = Some(list_container);
        y += list_h + 12.0;
        y
    }

    fn build_clipboard_controls(
        &mut self,
        parent: &FlippedView,
        start_y: f64,
        w: f64,
        pal: &Palette,
        is_standalone: bool,
    ) -> f64 {
        let mut y = start_y;
        parent.addSubview(&make_label(
            parent.mtm(),
            NSRect::new(NSPoint::new(2.0, y), NSSize::new(150.0, 16.0)),
            "Your recent copies",
            12.0,
            true,
            false,
            ns_color(pal.ink, 1.0),
            NSTextAlignment::Left,
        ));

        let cap_x = if self.clipboard.items.is_empty() { w - 72.0 } else { w - 134.0 };
        let cap_tag = if is_standalone {
            self.push_clip_action(Action::CaptureSelection)
        } else {
            self.push_main_action(Action::CaptureSelection)
        };
        let cap_sel = if is_standalone { sel!(onClipAction:) } else { sel!(onAction:) };
        let cap_btn = make_button(
            parent.mtm(),
            NSRect::new(NSPoint::new(cap_x, y - 2.0), NSSize::new(72.0, 20.0)),
            "Capture",
            &self.target,
            cap_sel,
            cap_tag,
            Some("Capture screen area to clipboard (⌥⌘4)"),
        );
        if let Some(icon) = sf_symbol("viewfinder", 10.5, true) {
            cap_btn.setImage(Some(&icon));
            cap_btn.setImagePosition(objc2_app_kit::NSCellImagePosition::ImageLeft);
            unsafe {
                let c = ns_color(pal.accent, 1.0);
                let _: () = msg_send![&*cap_btn, setContentTintColor: &*c];
            }
        }
        parent.addSubview(&cap_btn);

        if !self.clipboard.items.is_empty() {
            let clr_tag = if is_standalone {
                self.push_clip_action(Action::ClearClipHistory)
            } else {
                self.push_main_action(Action::ClearClipHistory)
            };
            let clr_btn = make_button(
                parent.mtm(),
                NSRect::new(NSPoint::new(w - 56.0, y - 2.0), NSSize::new(56.0, 20.0)),
                "Clear all",
                &self.target,
                cap_sel,
                clr_tag,
                None,
            );
            clr_btn.setFont(Some(&NSFont::systemFontOfSize(10.5)));
            unsafe {
                let c = ns_color(pal.secondary, 1.0);
                let _: () = msg_send![&*clr_btn, setContentTintColor: &*c];
            }
            parent.addSubview(&clr_btn);
        }
        y += 26.0;

        // Search box
        let sbox = FlippedView::new(parent.mtm(), NSRect::new(NSPoint::new(0.0, y), NSSize::new(w, 36.0)));
        style_layer(&sbox, Some((pal.soft, pal.soft_alpha)), 10.0, None);
        if let Some(icon) = sf_symbol("magnifyingglass", 12.0, false) {
            sbox.addSubview(&make_image_view(
                parent.mtm(),
                NSRect::new(NSPoint::new(10.0, 11.0), NSSize::new(14.0, 14.0)),
                &icon,
                Some(ns_color(pal.secondary, 1.0)),
            ));
        }
        let tf = NSTextField::textFieldWithString(&NSString::from_str(&self.clip_search), parent.mtm());
        tf.setFrame(NSRect::new(NSPoint::new(30.0, 8.0), NSSize::new(w - 60.0, 20.0)));
        tf.setBordered(false);
        tf.setDrawsBackground(false);
        tf.setPlaceholderString(Some(&NSString::from_str("Find something you copied…")));
        tf.setFont(Some(&NSFont::systemFontOfSize(12.0)));
        tf.setTextColor(Some(&ns_color(pal.ink, 1.0)));
        tf.setTag(if is_standalone { 200 } else { 100 });
        unsafe {
            let del: &objc2::runtime::ProtocolObject<dyn objc2_app_kit::NSTextFieldDelegate> =
                objc2::runtime::ProtocolObject::from_ref(&*self.target);
            tf.setDelegate(Some(del));
            tf.setTarget(Some(&self.target));
            tf.setAction(Some(sel!(onSearchSubmit:)));
        }
        sbox.addSubview(&tf);
        if !self.clip_search.is_empty() {
            let x_tag = if is_standalone {
                self.push_clip_action(Action::ClearClipSearch)
            } else {
                self.push_main_action(Action::ClearClipSearch)
            };
            let x_btn = make_button(
                parent.mtm(),
                NSRect::new(NSPoint::new(w - 26.0, 9.0), NSSize::new(18.0, 18.0)),
                "",
                &self.target,
                cap_sel,
                x_tag,
                Some("Clear search"),
            );
            if let Some(ic) = sf_symbol("xmark.circle.fill", 12.0, false) {
                x_btn.setImage(Some(&ic));
            }
            sbox.addSubview(&x_btn);
        }
        parent.addSubview(&sbox);
        y += 44.0;

        // Filter pills
        let filters = [
            (ClipFilter::All, "All", 42.0),
            (ClipFilter::Text, "Text", 48.0),
            (ClipFilter::Images, "Images", 60.0),
        ];
        let mut fx = 0.0;
        for (f, label, fw) in filters {
            let active = self.clip_filter == f;
            let pill = FlippedView::new(parent.mtm(), NSRect::new(NSPoint::new(fx, y), NSSize::new(fw, 24.0)));
            if active {
                style_layer(&pill, Some((pal.accent, 0.14)), 12.0, None);
            }
            pill.addSubview(&make_label(
                parent.mtm(),
                NSRect::new(NSPoint::new(0.0, 5.0), NSSize::new(fw, 14.0)),
                label,
                10.5,
                true,
                false,
                ns_color(if active { pal.accent } else { pal.secondary }, 1.0),
                NSTextAlignment::Center,
            ));
            let f_tag = if is_standalone {
                self.push_clip_action(Action::SetClipFilter(f))
            } else {
                self.push_main_action(Action::SetClipFilter(f))
            };
            pill.addSubview(&make_button(
                parent.mtm(),
                NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(fw, 24.0)),
                "",
                &self.target,
                cap_sel,
                f_tag,
                None,
            ));
            parent.addSubview(&pill);
            fx += fw + 6.0;
        }
        let filtered_len = self.filtered_clipboard_items().len();
        let count_lbl = make_label(
            parent.mtm(),
            NSRect::new(NSPoint::new(w - 80.0, y + 5.0), NSSize::new(78.0, 14.0)),
            &format!("{filtered_len} items"),
            10.0,
            false,
            true,
            ns_color(pal.secondary, 1.0),
            NSTextAlignment::Right,
        );
        parent.addSubview(&count_lbl);
        if is_standalone {
            self.clip_count_label = Some(count_lbl);
        } else {
            self.main_clip_count_label = Some(count_lbl);
        }
        y + 34.0
    }

    fn populate_clipboard_rows(
        &mut self,
        container: &FlippedView,
        w: f64,
        pal: &Palette,
        is_standalone: bool,
    ) -> f64 {
        clear_subviews(container);
        let filtered = self.filtered_clipboard_items();
        if filtered.is_empty() {
            let empty = make_card(
                container.mtm(),
                NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(w, 128.0)),
                pal,
                16.0,
            );
            let title = if self.clipboard.items.is_empty() {
                "Your next idea starts here"
            } else {
                "Nothing found"
            };
            let detail = if self.clipboard.items.is_empty() {
                "Copy text or an image on your Mac.\nWe’ll keep it here for your next step."
            } else {
                "Try another search or switch the filter."
            };
            empty.addSubview(&make_label(
                container.mtm(),
                NSRect::new(NSPoint::new(16.0, 34.0), NSSize::new(w - 32.0, 18.0)),
                title,
                13.0,
                true,
                false,
                ns_color(pal.ink, 1.0),
                NSTextAlignment::Center,
            ));
            empty.addSubview(&make_multiline_label(
                container.mtm(),
                NSRect::new(NSPoint::new(20.0, 58.0), NSSize::new(w - 40.0, 36.0)),
                detail,
                11.0,
                ns_color(pal.secondary, 1.0),
            ));
            container.addSubview(&empty);
            return 136.0;
        }

        let sel_act = if is_standalone { sel!(onClipAction:) } else { sel!(onAction:) };
        let mut y = 0.0;
        for item in filtered {
            let row_h = 64.0;
            let row = make_card(
                container.mtm(),
                NSRect::new(NSPoint::new(0.0, y), NSSize::new(w, row_h)),
                pal,
                14.0,
            );

            // Leading icon or image thumbnail
            if item.kind == ClipboardType::Image {
                let thumb_box = FlippedView::new(
                    container.mtm(),
                    NSRect::new(NSPoint::new(12.0, 14.0), NSSize::new(36.0, 36.0)),
                );
                style_layer(&thumb_box, Some((pal.soft, pal.soft_alpha)), 8.0, None);
                if let Some(p) = self.clipboard.image_path(&item) {
                    let ns_p = NSString::from_str(&p.to_string_lossy());
                    if let Some(img) = NSImage::initWithContentsOfFile(NSImage::alloc(), &ns_p) {
                        let iv = make_image_view(
                            container.mtm(),
                            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(36.0, 36.0)),
                            &img,
                            None,
                        );
                        thumb_box.addSubview(&iv);
                    }
                }
                row.addSubview(&thumb_box);
            } else {
                let tbox = FlippedView::new(
                    container.mtm(),
                    NSRect::new(NSPoint::new(12.0, 14.0), NSSize::new(36.0, 36.0)),
                );
                style_layer(&tbox, Some((pal.accent, 0.10)), 9.0, None);
                if let Some(ic) = sf_symbol("text.alignleft", 13.0, true) {
                    tbox.addSubview(&make_image_view(
                        container.mtm(),
                        NSRect::new(NSPoint::new(10.0, 10.0), NSSize::new(16.0, 16.0)),
                        &ic,
                        Some(ns_color(pal.accent, 1.0)),
                    ));
                }
                row.addSubview(&tbox);
            }

            let text_w = w - 124.0;
            if item.kind == ClipboardType::Image {
                let is_shot = item.is_screenshot.unwrap_or(false);
                row.addSubview(&make_label(
                    container.mtm(),
                    NSRect::new(NSPoint::new(56.0, 11.0), NSSize::new(text_w, 16.0)),
                    if is_shot { "Screenshot" } else { "Copied image" },
                    12.0,
                    true,
                    false,
                    ns_color(pal.ink, 1.0),
                    NSTextAlignment::Left,
                ));
                let mut detail_parts = Vec::new();
                if let (Some(iw), Some(ih)) = (item.width, item.height) {
                    detail_parts.push(format!("{iw} × {ih}"));
                }
                if let Some(ref sz) = item.file_size {
                    detail_parts.push(sz.clone());
                }
                row.addSubview(&make_label(
                    container.mtm(),
                    NSRect::new(NSPoint::new(56.0, 28.0), NSSize::new(text_w, 14.0)),
                    &detail_parts.join(" · "),
                    10.0,
                    false,
                    true,
                    ns_color(pal.secondary, 1.0),
                    NSTextAlignment::Left,
                ));
            } else {
                let snippet = item
                    .text
                    .as_deref()
                    .unwrap_or("")
                    .replace('\n', " ");
                row.addSubview(&make_label(
                    container.mtm(),
                    NSRect::new(NSPoint::new(56.0, 14.0), NSSize::new(text_w, 22.0)),
                    &snippet,
                    12.0,
                    false,
                    false,
                    ns_color(pal.ink, 1.0),
                    NSTextAlignment::Left,
                ));
            }
            row.addSubview(&make_label(
                container.mtm(),
                NSRect::new(NSPoint::new(56.0, 44.0), NSSize::new(text_w, 13.0)),
                &item.relative_time(),
                9.5,
                false,
                false,
                ns_color(pal.muted, 1.0),
                NSTextAlignment::Left,
            ));

            // Click row to copy
            let act_copy = Action::CopyClipItem(item.id.clone(), is_standalone);
            let copy_tag = if is_standalone {
                self.push_clip_action(act_copy.clone())
            } else {
                self.push_main_action(act_copy.clone())
            };
            row.addSubview(&make_button(
                container.mtm(),
                NSRect::new(NSPoint::new(10.0, 6.0), NSSize::new(w - 76.0, row_h - 12.0)),
                "",
                &self.target,
                sel_act,
                copy_tag,
                Some("Copy to clipboard"),
            ));

            // Explicit copy icon button
            let cp_tag = if is_standalone {
                self.push_clip_action(act_copy)
            } else {
                self.push_main_action(act_copy)
            };
            let cp_btn = make_button(
                container.mtm(),
                NSRect::new(NSPoint::new(w - 64.0, 18.0), NSSize::new(28.0, 28.0)),
                "",
                &self.target,
                sel_act,
                cp_tag,
                Some("Copy item"),
            );
            style_layer(&cp_btn, Some((pal.soft, pal.soft_alpha)), 8.0, None);
            if let Some(ic) = sf_symbol("doc.on.doc", 11.5, false) {
                cp_btn.setImage(Some(&ic));
                unsafe {
                    let c = ns_color(pal.accent, 1.0);
                    let _: () = msg_send![&*cp_btn, setContentTintColor: &*c];
                }
            }
            row.addSubview(&cp_btn);

            // Delete button
            let del_act = Action::DeleteClipItem(item.id.clone());
            let del_tag = if is_standalone {
                self.push_clip_action(del_act)
            } else {
                self.push_main_action(del_act)
            };
            let del_btn = make_button(
                container.mtm(),
                NSRect::new(NSPoint::new(w - 32.0, 20.0), NSSize::new(24.0, 24.0)),
                "",
                &self.target,
                sel_act,
                del_tag,
                Some("Delete item"),
            );
            if let Some(ic) = sf_symbol("trash", 10.5, false) {
                del_btn.setImage(Some(&ic));
                unsafe {
                    let c = ns_color(pal.secondary, 1.0);
                    let _: () = msg_send![&*del_btn, setContentTintColor: &*c];
                }
            }
            row.addSubview(&del_btn);

            container.addSubview(&row);
            y += row_h + 8.0;
        }
        y
    }

    fn rebuild_main_list_only(&mut self) {
        let pal = self.palette();
        let w = PANEL_WIDTH - 32.0;
        let count = self.filtered_clipboard_items().len();
        if let Some(ref lbl) = self.main_clip_count_label {
            lbl.setStringValue(&NSString::from_str(&format!("{count} items")));
        }
        if let Some(container) = self.main_clip_list_container.clone() {
            let new_h = self.populate_clipboard_rows(&container, w, &pal, false);
            let cur = container.frame();
            container.setFrame(NSRect::new(cur.origin, NSSize::new(w, new_h)));
            if let Some(ref doc) = self.main_clip_doc {
                let min_h = PANEL_HEIGHT - 120.0 - 44.0;
                doc.setFrame(NSRect::new(
                    NSPoint::new(0.0, 0.0),
                    NSSize::new(w, (self.main_clip_start_y + new_h + 12.0).max(min_h)),
                ));
            }
        }
    }

    fn rebuild_clip_ui(&mut self) {
        let app_pref = prefs::get_string("nexaAppearance", "system");
        apply_appearance(&self.clip_root, &app_pref);
        let pal = self.palette();
        let w = 380.0;
        let h = 490.0;

        clear_subviews(&self.clip_root);
        self.clip_actions.clear();
        self.clip_list_container = None;
        self.clip_count_label = None;
        style_layer(&self.clip_root, Some((pal.bg, 1.0)), 0.0, None);

        // Header
        let ibox = FlippedView::new(self.mtm, NSRect::new(NSPoint::new(16.0, 16.0), NSSize::new(32.0, 32.0)));
        style_layer(&ibox, Some((pal.accent, 0.12)), 10.0, None);
        if let Some(ic) = sf_symbol("doc.on.clipboard", 14.0, true) {
            ibox.addSubview(&make_image_view(
                self.mtm,
                NSRect::new(NSPoint::new(8.0, 8.0), NSSize::new(16.0, 16.0)),
                &ic,
                Some(ns_color(pal.accent, 1.0)),
            ));
        }
        self.clip_root.addSubview(&ibox);
        self.clip_root.addSubview(&make_label(
            self.mtm,
            NSRect::new(NSPoint::new(58.0, 15.0), NSSize::new(180.0, 18.0)),
            "Clipboard",
            15.0,
            true,
            false,
            ns_color(pal.ink, 1.0),
            NSTextAlignment::Left,
        ));
        self.clip_root.addSubview(&make_label(
            self.mtm,
            NSRect::new(NSPoint::new(58.0, 34.0), NSSize::new(180.0, 13.0)),
            "Pick up where you left off.",
            10.0,
            false,
            false,
            ns_color(pal.secondary, 1.0),
            NSTextAlignment::Left,
        ));

        let cap_tag = self.push_clip_action(Action::CaptureSelection);
        let cap_btn = make_button(
            self.mtm,
            NSRect::new(NSPoint::new(w - 82.0, 18.0), NSSize::new(28.0, 28.0)),
            "",
            &self.target,
            sel!(onClipAction:),
            cap_tag,
            Some("Capture area to clipboard (⌥⌘4)"),
        );
        style_layer(&cap_btn, Some((pal.soft, pal.soft_alpha)), 8.0, None);
        if let Some(ic) = sf_symbol("viewfinder", 12.0, false) {
            cap_btn.setImage(Some(&ic));
            unsafe {
                let c = ns_color(pal.accent, 1.0);
                let _: () = msg_send![&*cap_btn, setContentTintColor: &*c];
            }
        }
        self.clip_root.addSubview(&cap_btn);

        let close_tag = self.push_clip_action(Action::CloseClipboardPopover);
        let close_btn = make_button(
            self.mtm,
            NSRect::new(NSPoint::new(w - 46.0, 18.0), NSSize::new(28.0, 28.0)),
            "",
            &self.target,
            sel!(onClipAction:),
            close_tag,
            Some("Close (Esc)"),
        );
        style_layer(&close_btn, Some((pal.soft, pal.soft_alpha)), 8.0, None);
        if let Some(ic) = sf_symbol("xmark", 11.0, false) {
            close_btn.setImage(Some(&ic));
            unsafe {
                let c = ns_color(pal.secondary, 1.0);
                let _: () = msg_send![&*close_btn, setContentTintColor: &*c];
            }
        }
        self.clip_root.addSubview(&close_btn);

        // Controls
        let inner_w = w - 32.0;
        let ctrl_box = FlippedView::new(self.mtm, NSRect::new(NSPoint::new(16.0, 64.0), NSSize::new(inner_w, 108.0)));
        let list_start_off = self.build_clipboard_controls(&ctrl_box, 0.0, inner_w, &pal, true);
        self.clip_root.addSubview(&ctrl_box);

        // Scrollable list
        let list_y = 64.0 + list_start_off;
        let list_h = h - list_y - 38.0;
        let doc = FlippedView::new(self.mtm, NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(inner_w, list_h)));
        let actual_h = self.populate_clipboard_rows(&doc, inner_w, &pal, true);
        doc.setFrame(NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(inner_w, actual_h.max(list_h))));
        let sv = make_scroll_view(
            self.mtm,
            NSRect::new(NSPoint::new(16.0, list_y), NSSize::new(inner_w, list_h)),
            &doc,
        );
        self.clip_root.addSubview(&sv);
        self.clip_list_container = Some(doc);

        // Footer
        self.clip_root.addSubview(&make_label(
            self.mtm,
            NSRect::new(NSPoint::new(16.0, h - 26.0), NSSize::new(260.0, 14.0)),
            "Return to copy · Esc to close · ⌥⌘4 Capture",
            10.0,
            false,
            false,
            ns_color(pal.secondary, 1.0),
            NSTextAlignment::Left,
        ));
        let kbd = FlippedView::new(self.mtm, NSRect::new(NSPoint::new(w - 58.0, h - 28.0), NSSize::new(42.0, 18.0)));
        style_layer(&kbd, Some((pal.soft, pal.soft_alpha)), 5.0, None);
        kbd.addSubview(&make_label(
            self.mtm,
            NSRect::new(NSPoint::new(0.0, 2.0), NSSize::new(42.0, 14.0)),
            "⌘⇧V",
            9.5,
            true,
            false,
            ns_color(pal.secondary, 1.0),
            NSTextAlignment::Center,
        ));
        self.clip_root.addSubview(&kbd);
    }

    fn rebuild_clip_list_only(&mut self) {
        let pal = self.palette();
        let w = 380.0 - 32.0;
        let count = self.filtered_clipboard_items().len();
        if let Some(ref lbl) = self.clip_count_label {
            lbl.setStringValue(&NSString::from_str(&format!("{count} items")));
        }
        if let Some(doc) = self.clip_list_container.clone() {
            let h = self.populate_clipboard_rows(&doc, w, &pal, true);
            doc.setFrame(NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(w, h)));
        }
    }

    fn build_clean(&mut self, doc: &FlippedView, w: f64, pal: &Palette) -> f64 {
        let mut y = 4.0;
        let selected_bytes: u64 = self
            .clean_categories
            .iter()
            .filter(|c| self.clean_selected.get(c.id).copied().unwrap_or(c.default_enabled))
            .map(|c| c.bytes)
            .sum();
        let detail = if self.clean_running {
            "Cleaning...".to_string()
        } else if self.clean_scanning {
            "Scanning...".to_string()
        } else if self.clean_scanned {
            format!("{} ready", fmt::format_bytes(selected_bytes))
        } else {
            String::new()
        };
        doc.addSubview(&make_section_heading(doc.mtm(), y, w, "Storage cleaner", &detail, pal));
        y += 24.0;

        // Summary & Actions Card
        let summary_h = if self.clean_last_result.is_some() { 98.0 } else { 82.0 };
        let hero = make_card(doc.mtm(), NSRect::new(NSPoint::new(0.0, y), NSSize::new(w, summary_h)), pal, 16.0);
        let headline = if self.clean_running {
            "Cleaning selected caches...".to_string()
        } else if self.clean_scanning {
            "Scanning caches and logs...".to_string()
        } else {
            format!("{} reclaimable", fmt::format_bytes(selected_bytes))
        };
        hero.addSubview(&make_label(
            doc.mtm(),
            NSRect::new(NSPoint::new(16.0, 14.0), NSSize::new(w - 32.0, 18.0)),
            &headline,
            13.5,
            true,
            true,
            ns_color(pal.ink, 1.0),
            NSTextAlignment::Left,
        ));
        hero.addSubview(&make_label(
            doc.mtm(),
            NSRect::new(NSPoint::new(16.0, 35.0), NSSize::new(w - 32.0, 14.0)),
            "Protected: credentials, extensions, AI data & running apps",
            10.0,
            false,
            false,
            ns_color(pal.secondary, 1.0),
            NSTextAlignment::Left,
        ));

        let mut btn_y = 54.0;
        if let Some(ref res) = self.clean_last_result {
            let mut status_line = format!(
                "Last clean: freed {} ({} removed)",
                fmt::format_bytes(res.freed_bytes),
                res.removed_count
            );
            if let Some(ref note) = res.admin_note {
                status_line = format!("{status_line} · {note}");
            }
            hero.addSubview(&make_label(
                doc.mtm(),
                NSRect::new(NSPoint::new(16.0, 50.0), NSSize::new(w - 32.0, 14.0)),
                &status_line,
                10.0,
                true,
                false,
                ns_color(pal.accent, 1.0),
                NSTextAlignment::Left,
            ));
            btn_y = 67.0;
        }

        let scan_tag = self.push_main_action(Action::ScanClean);
        let rescan_btn = make_pill_button(
            doc.mtm(),
            NSRect::new(NSPoint::new(16.0, btn_y), NSSize::new(86.0, 24.0)),
            if self.clean_scanning { "Scanning" } else { "Rescan" },
            false,
            pal,
            &self.target,
            sel!(onAction:),
            scan_tag,
        );
        hero.addSubview(&rescan_btn);

        let admin_checked = self.clean_categories.iter().any(|c| {
            c.requires_admin
                && self
                    .clean_selected
                    .get(c.id)
                    .copied()
                    .unwrap_or(c.default_enabled)
        });
        let can_clean =
            (selected_bytes > 0 || admin_checked) && !self.clean_running && !self.clean_scanning;
        let clean_label = if self.clean_running {
            "Cleaning...".to_string()
        } else if selected_bytes > 0 && admin_checked {
            format!("Clean {} + System", fmt::format_bytes(selected_bytes))
        } else if selected_bytes > 0 {
            format!("Clean {}", fmt::format_bytes(selected_bytes))
        } else if admin_checked {
            "Clean System (Touch ID)".to_string()
        } else {
            "Nothing to clean".to_string()
        };
        let clean_tag = self.push_main_action(Action::RunClean);
        let clean_btn = make_pill_button(
            doc.mtm(),
            NSRect::new(NSPoint::new(110.0, btn_y), NSSize::new(w - 126.0, 24.0)),
            &clean_label,
            can_clean,
            pal,
            &self.target,
            sel!(onAction:),
            clean_tag,
        );
        hero.addSubview(&clean_btn);
        doc.addSubview(&hero);
        y += summary_h + 12.0;

        // Category Rows Card
        if !self.clean_categories.is_empty() {
            let row_h = 54.0;
            let cats = self.clean_categories.clone();
            let card_h = cats.len() as f64 * row_h + 8.0;
            let list_card = make_card(doc.mtm(), NSRect::new(NSPoint::new(0.0, y), NSSize::new(w, card_h)), pal, 16.0);
            for (idx, cat) in cats.iter().enumerate() {
                let ry = 4.0 + idx as f64 * row_h;
                let checked = self
                    .clean_selected
                    .get(cat.id)
                    .copied()
                    .unwrap_or(cat.default_enabled);

                list_card.addSubview(&make_label(
                    doc.mtm(),
                    NSRect::new(NSPoint::new(14.0, ry + 8.0), NSSize::new(190.0, 16.0)),
                    cat.title,
                    11.5,
                    true,
                    false,
                    ns_color(pal.ink, 1.0),
                    NSTextAlignment::Left,
                ));
                let sub_owned;
                let sub = if let Some(ref note) = cat.skipped_note {
                    note.as_str()
                } else if cat.item_count > 0 {
                    sub_owned = format!("{} items · {}", cat.item_count, cat.subtitle);
                    sub_owned.as_str()
                } else {
                    cat.subtitle
                };
                list_card.addSubview(&make_label(
                    doc.mtm(),
                    NSRect::new(NSPoint::new(14.0, ry + 26.0), NSSize::new(w - 110.0, 14.0)),
                    sub,
                    9.5,
                    false,
                    false,
                    ns_color(pal.secondary, 1.0),
                    NSTextAlignment::Left,
                ));
                let size_text = if cat.bytes > 0 {
                    fmt::format_bytes(cat.bytes)
                } else if cat.requires_admin {
                    "Touch ID".to_string()
                } else {
                    "Clean".to_string()
                };
                list_card.addSubview(&make_label(
                    doc.mtm(),
                    NSRect::new(NSPoint::new(w - 134.0, ry + 11.0), NSSize::new(72.0, 14.0)),
                    &size_text,
                    10.5,
                    true,
                    true,
                    ns_color(
                        if (cat.bytes > 0 || cat.requires_admin) && checked {
                            pal.accent
                        } else {
                            pal.secondary
                        },
                        1.0,
                    ),
                    NSTextAlignment::Right,
                ));
                let sw_tag = self.push_main_action(Action::ToggleCleanCategory(cat.id.to_string()));
                list_card.addSubview(&make_switch(
                    doc.mtm(),
                    NSRect::new(NSPoint::new(w - 54.0, ry + 15.0), NSSize::new(38.0, 22.0)),
                    checked,
                    &self.target,
                    sel!(onAction:),
                    sw_tag,
                ));
                if idx + 1 < cats.len() {
                    list_card.addSubview(&make_divider(
                        doc.mtm(),
                        NSRect::new(NSPoint::new(14.0, ry + row_h - 1.0), NSSize::new(w - 28.0, 1.0)),
                        pal,
                    ));
                }
            }
            doc.addSubview(&list_card);
            y += card_h + 12.0;
        }
        y
    }

    fn build_settings(&mut self, doc: &FlippedView, w: f64, pal: &Palette) -> f64 {
        let mut y = 4.0;
        doc.addSubview(&make_section_heading(doc.mtm(), y, w, "Make it yours", "", pal));
        y += 24.0;

        // Appearance + Menu Bar Card
        let card1 = make_card(doc.mtm(), NSRect::new(NSPoint::new(0.0, y), NSSize::new(w, 196.0)), pal, 16.0);
        card1.addSubview(&make_label(
            doc.mtm(),
            NSRect::new(NSPoint::new(16.0, 14.0), NSSize::new(w - 32.0, 16.0)),
            "Appearance",
            12.0,
            true,
            false,
            ns_color(pal.ink, 1.0),
            NSTextAlignment::Left,
        ));
        let app_pref = prefs::get_string("nexaAppearance", "system");
        let app_idx = match app_pref.as_str() {
            "light" => 1,
            "dark" => 2,
            _ => 0,
        };
        let app_tag = self.push_main_action(Action::SetAppearance);
        card1.addSubview(&make_segmented(
            doc.mtm(),
            NSRect::new(NSPoint::new(16.0, 38.0), NSSize::new(w - 32.0, 24.0)),
            &["System", "Light", "Dark"],
            app_idx,
            &self.target,
            sel!(onAction:),
            app_tag,
        ));

        card1.addSubview(&make_divider(
            doc.mtm(),
            NSRect::new(NSPoint::new(16.0, 74.0), NSSize::new(w - 32.0, 0.8)),
            pal,
        ));

        card1.addSubview(&make_label(
            doc.mtm(),
            NSRect::new(NSPoint::new(16.0, 86.0), NSSize::new(w - 32.0, 16.0)),
            "Menu bar",
            12.0,
            true,
            false,
            ns_color(pal.ink, 1.0),
            NSTextAlignment::Left,
        ));
        let mode = prefs::get_string("menuBarMode", "compact");
        let mode_idx = if mode == "balanced" { 1 } else { 0 };
        let mode_tag = self.push_main_action(Action::SetMenuBarMode);
        card1.addSubview(&make_segmented(
            doc.mtm(),
            NSRect::new(NSPoint::new(16.0, 110.0), NSSize::new(w - 32.0, 24.0)),
            &["Compact", "Balanced"],
            mode_idx,
            &self.target,
            sel!(onAction:),
            mode_tag,
        ));
        let desc = if mode == "compact" {
            "CPU and memory. More room in your menu bar."
        } else {
            "CPU, memory, storage and download speed."
        };
        card1.addSubview(&make_label(
            doc.mtm(),
            NSRect::new(NSPoint::new(16.0, 142.0), NSSize::new(w - 32.0, 14.0)),
            desc,
            10.5,
            false,
            false,
            ns_color(pal.secondary, 1.0),
            NSTextAlignment::Left,
        ));
        let preview = FlippedView::new(doc.mtm(), NSRect::new(NSPoint::new(16.0, 162.0), NSSize::new(w - 32.0, 22.0)));
        style_layer(&preview, Some((pal.soft, pal.soft_alpha)), 7.0, None);
        let cpu = self.snapshot.cpu_percent.round() as i32;
        let mem = self.snapshot.memory_percent.round() as i32;
        let disk = self.snapshot.disk_percent.round() as i32;
        let p_str = if mode == "compact" {
            format!("CPU {cpu}%   RAM {mem}%")
        } else {
            format!("CPU {cpu}%   RAM {mem}%   SSD {disk}%   {}", fmt::format_rate(self.snapshot.download_bps))
        };
        preview.addSubview(&make_label(
            doc.mtm(),
            NSRect::new(NSPoint::new(10.0, 4.0), NSSize::new(w - 52.0, 14.0)),
            &p_str,
            10.0,
            false,
            true,
            ns_color(pal.secondary, 1.0),
            NSTextAlignment::Left,
        ));
        card1.addSubview(&preview);
        doc.addSubview(&card1);
        y += 212.0;

        // Launch at login
        doc.addSubview(&make_section_heading(doc.mtm(), y, w, "Ready when you are", "", pal));
        y += 24.0;
        let launch_card = make_card(doc.mtm(), NSRect::new(NSPoint::new(0.0, y), NSSize::new(w, 60.0)), pal, 16.0);
        launch_card.addSubview(&make_label(
            doc.mtm(),
            NSRect::new(NSPoint::new(16.0, 13.0), NSSize::new(w - 80.0, 16.0)),
            "Launch at login",
            12.0,
            true,
            false,
            ns_color(pal.ink, 1.0),
            NSTextAlignment::Left,
        ));
        launch_card.addSubview(&make_label(
            doc.mtm(),
            NSRect::new(NSPoint::new(16.0, 32.0), NSSize::new(w - 80.0, 14.0)),
            "Keep your tools one click away.",
            10.5,
            false,
            false,
            ns_color(pal.secondary, 1.0),
            NSTextAlignment::Left,
        ));
        let l_tag = self.push_main_action(Action::ToggleLaunchAtLogin);
        launch_card.addSubview(&make_switch(
            doc.mtm(),
            NSRect::new(NSPoint::new(w - 54.0, 19.0), NSSize::new(38.0, 22.0)),
            prefs::launch_at_login_enabled(),
            &self.target,
            sel!(onAction:),
            l_tag,
        ));
        doc.addSubview(&launch_card);
        y += 76.0;

        // Screenshots & Clipboard
        doc.addSubview(&make_section_heading(doc.mtm(), y, w, "Screenshots & Clipboard", "", pal));
        y += 24.0;
        let sc_card = make_card(doc.mtm(), NSRect::new(NSPoint::new(0.0, y), NSSize::new(w, 128.0)), pal, 16.0);
        sc_card.addSubview(&make_label(
            doc.mtm(),
            NSRect::new(NSPoint::new(16.0, 14.0), NSSize::new(w - 80.0, 16.0)),
            "Auto-copy Mac screenshots (⌘⇧4)",
            12.0,
            true,
            false,
            ns_color(pal.ink, 1.0),
            NSTextAlignment::Left,
        ));
        sc_card.addSubview(&make_multiline_label(
            doc.mtm(),
            NSRect::new(NSPoint::new(16.0, 32.0), NSSize::new(w - 80.0, 28.0)),
            "Automatically copied and added to clipboard history.",
            10.0,
            ns_color(pal.secondary, 1.0),
        ));
        let auto_sc_tag = self.push_main_action(Action::ToggleAutoSyncScreenshots);
        sc_card.addSubview(&make_switch(
            doc.mtm(),
            NSRect::new(NSPoint::new(w - 54.0, 20.0), NSSize::new(38.0, 22.0)),
            prefs::get_bool("autoSyncScreenshots", true),
            &self.target,
            sel!(onAction:),
            auto_sc_tag,
        ));
        sc_card.addSubview(&make_divider(
            doc.mtm(),
            NSRect::new(NSPoint::new(16.0, 64.0), NSSize::new(w - 32.0, 0.8)),
            pal,
        ));
        sc_card.addSubview(&make_label(
            doc.mtm(),
            NSRect::new(NSPoint::new(16.0, 74.0), NSSize::new(w - 80.0, 16.0)),
            "NexaBar capture shortcut (⌥⌘4)",
            12.0,
            true,
            false,
            ns_color(pal.ink, 1.0),
            NSTextAlignment::Left,
        ));
        sc_card.addSubview(&make_multiline_label(
            doc.mtm(),
            NSRect::new(NSPoint::new(16.0, 92.0), NSSize::new(w - 80.0, 28.0)),
            "Select and copy an area directly to clipboard.",
            10.0,
            ns_color(pal.secondary, 1.0),
        ));
        let cap_hk_tag = self.push_main_action(Action::ToggleCaptureHotKey);
        sc_card.addSubview(&make_switch(
            doc.mtm(),
            NSRect::new(NSPoint::new(w - 54.0, 82.0), NSSize::new(38.0, 22.0)),
            prefs::get_bool("enableCaptureHotKey", true),
            &self.target,
            sel!(onAction:),
            cap_hk_tag,
        ));
        doc.addSubview(&sc_card);
        y += 144.0;

        // Software updates
        let upd_card = make_card(doc.mtm(), NSRect::new(NSPoint::new(0.0, y), NSSize::new(w, 138.0)), pal, 16.0);
        upd_card.addSubview(&make_label(
            doc.mtm(),
            NSRect::new(NSPoint::new(16.0, 14.0), NSSize::new(160.0, 16.0)),
            "Software updates",
            12.0,
            true,
            false,
            ns_color(pal.ink, 1.0),
            NSTextAlignment::Left,
        ));
        upd_card.addSubview(&make_label(
            doc.mtm(),
            NSRect::new(NSPoint::new(w - 90.0, 15.0), NSSize::new(74.0, 14.0)),
            &format!("v{}", updater::current_version()),
            10.0,
            false,
            true,
            ns_color(pal.secondary, 1.0),
            NSTextAlignment::Right,
        ));
        let st_text = match &self.update_status {
            UpdateStatus::Checking => "Checking for a fresh version…".to_string(),
            UpdateStatus::Downloading => "Downloading update in background…".to_string(),
            UpdateStatus::Installing => "Installing update…".to_string(),
            UpdateStatus::UpToDate => "You’re up to date.".to_string(),
            UpdateStatus::Available => self
                .available_release
                .as_ref()
                .map(|r| format!("Version {} is available.", r.version))
                .unwrap_or_else(|| "Update available.".to_string()),
            UpdateStatus::Failed(e) => e.clone(),
            UpdateStatus::Idle => "Updates install silently and show patch notes on relaunch.".to_string(),
        };
        upd_card.addSubview(&make_label(
            doc.mtm(),
            NSRect::new(NSPoint::new(16.0, 34.0), NSSize::new(w - 32.0, 15.0)),
            &st_text,
            10.5,
            false,
            false,
            ns_color(pal.secondary, 1.0),
            NSTextAlignment::Left,
        ));
        upd_card.addSubview(&make_label(
            doc.mtm(),
            NSRect::new(NSPoint::new(16.0, 58.0), NSSize::new(w - 80.0, 15.0)),
            "Automatic background updates",
            11.0,
            false,
            false,
            ns_color(pal.ink, 1.0),
            NSTextAlignment::Left,
        ));
        let auto_upd_tag = self.push_main_action(Action::ToggleAutoInstallUpdates);
        upd_card.addSubview(&make_switch(
            doc.mtm(),
            NSRect::new(NSPoint::new(w - 54.0, 55.0), NSSize::new(38.0, 22.0)),
            prefs::get_bool("autoInstallUpdates", true),
            &self.target,
            sel!(onAction:),
            auto_upd_tag,
        ));

        let wn_tag = self.push_main_action(Action::ShowWhatsNew);
        upd_card.addSubview(&make_pill_button(
            doc.mtm(),
            NSRect::new(NSPoint::new(16.0, 90.0), NSSize::new(104.0, 32.0)),
            "What’s new",
            false,
            pal,
            &self.target,
            sel!(onAction:),
            wn_tag,
        ));
        if self.available_release.is_some() {
            let vw_tag = self.push_main_action(Action::ShowUpdateWindow);
            upd_card.addSubview(&make_pill_button(
                doc.mtm(),
                NSRect::new(NSPoint::new(w - 116.0, 90.0), NSSize::new(100.0, 32.0)),
                "View update",
                true,
                pal,
                &self.target,
                sel!(onAction:),
                vw_tag,
            ));
        } else {
            let chk_tag = self.push_main_action(Action::CheckForUpdates);
            upd_card.addSubview(&make_pill_button(
                doc.mtm(),
                NSRect::new(NSPoint::new(w - 116.0, 90.0), NSSize::new(100.0, 32.0)),
                if self.update_status == UpdateStatus::Checking { "Checking…" } else { "Check now" },
                false,
                pal,
                &self.target,
                sel!(onAction:),
                chk_tag,
            ));
        }
        doc.addSubview(&upd_card);
        y + 150.0
    }

    fn build_footer(&mut self, pal: &Palette) {
        let fy = PANEL_HEIGHT - 44.0;
        self.main_root.addSubview(&make_divider(
            self.mtm,
            NSRect::new(NSPoint::new(0.0, fy), NSSize::new(PANEL_WIDTH, 0.8)),
            pal,
        ));

        let kbd = FlippedView::new(self.mtm, NSRect::new(NSPoint::new(18.0, fy + 12.0), NSSize::new(40.0, 19.0)));
        style_layer(&kbd, Some((pal.soft, pal.soft_alpha)), 5.0, None);
        kbd.addSubview(&make_label(
            self.mtm,
            NSRect::new(NSPoint::new(0.0, 3.0), NSSize::new(40.0, 14.0)),
            "⌘⇧V",
            9.5,
            true,
            false,
            ns_color(pal.ink, 0.85),
            NSTextAlignment::Center,
        ));
        self.main_root.addSubview(&kbd);
        self.main_root.addSubview(&make_label(
            self.mtm,
            NSRect::new(NSPoint::new(64.0, fy + 14.0), NSSize::new(56.0, 14.0)),
            "Clipboard",
            10.0,
            false,
            false,
            ns_color(pal.secondary, 1.0),
            NSTextAlignment::Left,
        ));
        let clip_tag = self.push_main_action(Action::ToggleClipboardPopover);
        self.main_root.addSubview(&make_button(
            self.mtm,
            NSRect::new(NSPoint::new(18.0, fy + 10.0), NSSize::new(100.0, 24.0)),
            "",
            &self.target,
            sel!(onAction:),
            clip_tag,
            Some("Open clipboard history"),
        ));

        let cap_tag = self.push_main_action(Action::CaptureSelection);
        let cap_btn = make_button(
            self.mtm,
            NSRect::new(NSPoint::new(124.0, fy + 10.0), NSSize::new(68.0, 24.0)),
            "Capture",
            &self.target,
            sel!(onAction:),
            cap_tag,
            Some("Capture area to clipboard (⌥⌘4)"),
        );
        cap_btn.setFont(Some(&NSFont::systemFontOfSize(10.0)));
        if let Some(ic) = sf_symbol("viewfinder", 10.0, false) {
            cap_btn.setImage(Some(&ic));
            cap_btn.setImagePosition(objc2_app_kit::NSCellImagePosition::ImageLeft);
        }
        unsafe {
            let c = ns_color(pal.secondary, 1.0);
            let _: () = msg_send![&*cap_btn, setContentTintColor: &*c];
        }
        self.main_root.addSubview(&cap_btn);

        let am_tag = self.push_main_action(Action::OpenActivityMonitor);
        let am_btn = make_button(
            self.mtm,
            NSRect::new(NSPoint::new(PANEL_WIDTH - 80.0, fy + 10.0), NSSize::new(24.0, 24.0)),
            "",
            &self.target,
            sel!(onAction:),
            am_tag,
            Some("Open Activity Monitor"),
        );
        if let Some(ic) = sf_symbol("waveform.path.ecg", 11.5, false) {
            am_btn.setImage(Some(&ic));
            unsafe {
                let c = ns_color(pal.secondary, 1.0);
                let _: () = msg_send![&*am_btn, setContentTintColor: &*c];
            }
        }
        self.main_root.addSubview(&am_btn);

        let q_tag = self.push_main_action(Action::QuitApp);
        let q_btn = make_button(
            self.mtm,
            NSRect::new(NSPoint::new(PANEL_WIDTH - 50.0, fy + 10.0), NSSize::new(34.0, 24.0)),
            "Quit",
            &self.target,
            sel!(onAction:),
            q_tag,
            None,
        );
        q_btn.setFont(Some(&NSFont::systemFontOfSize(10.0)));
        unsafe {
            let c = ns_color(pal.secondary, 1.0);
            let _: () = msg_send![&*q_btn, setContentTintColor: &*c];
        }
        self.main_root.addSubview(&q_btn);
    }
}

fn clear_subviews(view: &NSView) {
    let subs: Vec<Retained<NSView>> = view.subviews().iter().collect();
    for s in subs {
        s.removeFromSuperview();
    }
}

fn load_app_icon() -> Option<Retained<NSImage>> {
    let bundle = NSBundle::mainBundle();
    if let Some(url) = bundle.URLForResource_withExtension(
        Some(&NSString::from_str("AppIcon")),
        Some(&NSString::from_str("png")),
    ) {
        if let Some(img) = NSImage::initWithContentsOfURL(NSImage::alloc(), &url) {
            return Some(img);
        }
    }
    for candidate in [
        "Resources/AppIcon.png",
        "Sources/NexaBar/AppIcon.png",
    ] {
        let p = PathBuf::from(candidate);
        if p.exists() {
            let ns = NSString::from_str(&p.to_string_lossy());
            if let Some(img) = NSImage::initWithContentsOfFile(NSImage::alloc(), &ns) {
                return Some(img);
            }
        }
    }
    None
}

pub fn run() {
    let mtm = MainThreadMarker::new().expect("NexaBar must run on the main thread");
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);

    let controller = Rc::new(RefCell::new(AppController::new(mtm)));
    let delegate_obj = controller.borrow().target.clone();
    APP_STATE.with(|cell| *cell.borrow_mut() = Some(controller));

    unsafe {
        let del: &objc2::runtime::ProtocolObject<dyn NSApplicationDelegate> =
            &*((&*delegate_obj) as *const _ as *const objc2::runtime::ProtocolObject<dyn NSApplicationDelegate>);
        app.setDelegate(Some(del));
    }
    app.run();
}
