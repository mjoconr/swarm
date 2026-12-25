//! Keep Swarm running when the window is closed, on a Mac and on
//! Windows: the node stays online, a menu-bar or tray icon stays, and
//! quitting asks first. On a Mac, closing the window also hides the
//! Dock icon (`NSApplicationActivationPolicyAccessory`); showing the
//! window brings it back (`Regular`). A left click on the menu bar or
//! tray icon hides the window if it is open, and shows it otherwise.
//! A launch or restart shows a short splash first. If Swarm can open
//! by itself, a Mac or Windows then drops back to the menu bar or
//! tray with no primary window. First-time setup and unlocking keep
//! the window. Linux still quits when the window is closed, and still
//! opens that window after the splash. The phone apps never come here.

use crate::{AppWindow, Pane, SplashWindow, SwarmTray};
use slint::{CloseRequestResponse, ComponentHandle};
use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// The window's close button hides it, rather than quitting, on a Mac
/// and on Windows.
pub fn stays() -> bool {
    cfg!(any(target_os = "macos", target_os = "windows"))
}

/// On a Mac, quitting must not hide the status item. `setVisible(false)`
/// is persisted by AppKit as `NSStatusItem VisibleCC Item-0 = 0`, and
/// the next launch keeps the menu bar icon hidden. Dropping the tray
/// removes the item instead.
pub fn hide_tray_on_quit() -> bool {
    hide_tray_on_quit_for(cfg!(target_os = "macos"))
}

pub fn hide_tray_on_quit_for(macos: bool) -> bool {
    !macos
}

/// AppKit visibility defaults that a previous Swarm left hidden.
#[cfg(test)]
pub fn hidden_status_item_defaults_key(key: &str, value_is_false: bool) -> bool {
    value_is_false && key.starts_with("NSStatusItem Visible")
}

/// Logout, shutdown, SIGTERM or SIGINT: quit at once, with no dialog.
static FORCED: AtomicBool = AtomicBool::new(false);

/// Quit was asked while the window was hidden: Keep running puts it
/// back that way, so a cancelled Quit from the menu bar does not leave
/// the window (and, on a Mac, the Dock icon) stuck open.
static HIDDEN_BEFORE_QUIT: AtomicBool = AtomicBool::new(false);

pub fn force_quit() {
    FORCED.store(true, Ordering::Relaxed);
}

pub fn forced() -> bool {
    FORCED.load(Ordering::Relaxed)
}

/// What the close button does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloseAction {
    /// Hide the window; Swarm keeps running.
    Hide,
    /// Let the window close, which ends the event loop.
    Quit,
}

pub fn close_action() -> CloseAction {
    close_action_for(stays(), forced())
}

pub fn close_action_for(stays: bool, forced: bool) -> CloseAction {
    if stays && !forced {
        CloseAction::Hide
    } else {
        CloseAction::Quit
    }
}

/// What an explicit Quit / Exit does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuitAction {
    /// Show the confirmation first.
    Ask,
    /// Quit now, with no dialog.
    QuitNow,
}

pub fn quit_action() -> QuitAction {
    quit_action_for(stays(), forced())
}

pub fn quit_action_for(stays: bool, forced: bool) -> QuitAction {
    if stays && !forced {
        QuitAction::Ask
    } else {
        QuitAction::QuitNow
    }
}

/// What a left click on the menu bar or tray icon does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayClick {
    /// Hide the window, the same as the close button.
    Hide,
    /// Show the window and bring it to the front.
    Show,
}

/// A left click hides an open window, and shows it when it is hidden
/// or minimised. `open_when_activated` is the Mac's: clicking the menu
/// bar icon can activate Swarm first, which shows a hidden window
/// before the click arrives. The click then uses whether the window
/// was open at that activation, so a click still toggles.
pub fn tray_click_action(window_open: bool, open_when_activated: Option<bool>) -> TrayClick {
    if open_when_activated.unwrap_or(window_open) {
        TrayClick::Hide
    } else {
        TrayClick::Show
    }
}

/// The window is on screen and not minimised.
pub fn window_is_open(visible: bool, minimized: bool) -> bool {
    visible && !minimized
}

/// The hide / confirm / quit moves, for the tests: close hides, Quit
/// asks, Keep running puts the dialog away, Quit Swarm ends it, and a
/// forced quit never asks.
#[cfg(test)]
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Session {
    pub stays: bool,
    pub hidden: bool,
    pub confirm: bool,
    pub quit: bool,
    pub forced: bool,
    /// On a Mac, the Dock icon is showing: the window is open.
    pub dock: bool,
    hidden_before_quit: bool,
}

#[cfg(test)]
impl Session {
    pub fn close_clicked(&mut self) {
        if self.quit {
            return;
        }
        match close_action_for(self.stays, self.forced) {
            CloseAction::Hide => {
                self.hidden = true;
                self.confirm = false;
                self.dock = false;
            }
            CloseAction::Quit => self.quit = true,
        }
    }

    pub fn quit_asked(&mut self) {
        if self.quit {
            return;
        }
        match quit_action_for(self.stays, self.forced) {
            QuitAction::Ask => {
                self.hidden_before_quit = self.hidden;
                self.hidden = false;
                self.confirm = true;
                self.dock = true;
            }
            QuitAction::QuitNow => self.quit = true,
        }
    }

    pub fn keep_running(&mut self) {
        self.confirm = false;
        if self.hidden_before_quit {
            self.hidden = true;
            self.dock = false;
            self.hidden_before_quit = false;
        }
    }

    pub fn confirm_quit(&mut self) {
        if self.confirm || self.forced || !self.stays {
            self.confirm = false;
            self.quit = true;
            self.hidden_before_quit = false;
        }
    }

    pub fn os_quit(&mut self) {
        self.forced = true;
        self.confirm = false;
        self.quit = true;
    }

    pub fn open(&mut self) {
        if !self.quit {
            self.hidden = false;
            self.dock = true;
            self.hidden_before_quit = false;
        }
    }

    /// Left click on the menu bar or tray icon: hide if the window is
    /// open, otherwise show it. Open Swarm in the menu still always
    /// opens.
    pub fn tray_clicked(&mut self) {
        if self.quit {
            return;
        }
        match tray_click_action(!self.hidden, None) {
            TrayClick::Hide => self.close_clicked(),
            TrayClick::Show => self.open(),
        }
    }
}

thread_local! {
    static WINDOW: RefCell<Option<slint::Weak<AppWindow>>> = const { RefCell::new(None) };
    static TRAY: RefCell<Option<SwarmTray>> = const { RefCell::new(None) };
    static SPLASH: RefCell<Option<SplashWindow>> = const { RefCell::new(None) };
    static STARTUP: RefCell<Startup> = RefCell::new(Startup::idle());
    static HIDE_TIMER: RefCell<Option<slint::Timer>> = const { RefCell::new(None) };
}

/// How long the splash stays after Swarm is ready, so Ready can be read.
const SPLASH_READY: Duration = Duration::from_millis(900);
/// The shortest the splash stays, even if starting was quicker.
const SPLASH_LEAST: Duration = Duration::from_millis(1400);

/// Where a launch is: splash, waiting for a person, ready to hide, or done.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StartupPhase {
    Idle,
    Splash,
    NeedsUser,
    HidePending,
    Done,
}

/// What the splash should do once the window has something to show.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AfterSplash {
    /// Keep the splash, then hide to the menu bar or tray.
    HideToTray,
    /// Put the splash away and open the usual window.
    OpenWindow,
}

/// First-time setup, unlocking, recovery words, a lock, or a start that
/// failed: the person needs the window.
pub fn startup_needs_user(view: Pane) -> bool {
    matches!(view, Pane::FirstRun | Pane::Unlock | Pane::Words | Pane::Locked | Pane::Fatal)
}

/// After the splash, hide to the tray only on a Mac or Windows that has
/// its icon, and only when nobody had to unlock or set Swarm up.
pub fn after_splash(stays: bool, tray: bool, needs_user: bool) -> AfterSplash {
    if needs_user || !stays || !tray {
        AfterSplash::OpenWindow
    } else {
        AfterSplash::HideToTray
    }
}

pub fn splash_hint(stays: bool, macos: bool) -> &'static str {
    if !stays {
        ""
    } else if macos {
        "Swarm will stay in the menu bar."
    } else {
        "Swarm will stay in the notification area."
    }
}

/// How long to keep the splash after Swarm is ready.
pub fn splash_hold(started: Instant, now: Instant) -> Duration {
    let elapsed = now.saturating_duration_since(started);
    SPLASH_READY.max(SPLASH_LEAST.saturating_sub(elapsed))
}

#[derive(Clone, Debug)]
struct Startup {
    phase: StartupPhase,
    tray: bool,
    started: Option<Instant>,
}

impl Startup {
    const fn idle() -> Self {
        Self { phase: StartupPhase::Idle, tray: false, started: None }
    }
}

/// The hide / confirm / splash moves, for the tests.
#[cfg(test)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StartupSession {
    pub stays: bool,
    pub tray: bool,
    pub phase: StartupPhase,
    pub splash: bool,
    pub hidden: bool,
    pub dock: bool,
}

#[cfg(test)]
impl StartupSession {
    pub fn launched(stays: bool, tray: bool) -> Self {
        Self { stays, tray, phase: StartupPhase::Splash, splash: true, hidden: true, dock: true }
    }

    pub fn saw(&mut self, view: Pane) {
        if self.phase != StartupPhase::Splash && self.phase != StartupPhase::HidePending {
            return;
        }
        if startup_needs_user(view) {
            self.phase = StartupPhase::NeedsUser;
            self.splash = false;
            self.hidden = false;
            self.dock = true;
            return;
        }
        match after_splash(self.stays, self.tray, false) {
            AfterSplash::HideToTray => {
                self.phase = StartupPhase::HidePending;
            }
            AfterSplash::OpenWindow => {
                self.phase = StartupPhase::Done;
                self.splash = false;
                self.hidden = false;
                self.dock = true;
            }
        }
    }

    pub fn splash_finished(&mut self) {
        if self.phase == StartupPhase::HidePending {
            self.phase = StartupPhase::Done;
            self.splash = false;
            self.hidden = true;
            self.dock = false;
        }
    }

    pub fn tray_clicked(&mut self) {
        if self.phase == StartupPhase::Splash || self.phase == StartupPhase::HidePending {
            self.phase = StartupPhase::Done;
            self.splash = false;
            self.hidden = false;
            self.dock = true;
            return;
        }
        if self.hidden {
            self.hidden = false;
            self.dock = true;
        } else {
            self.hidden = true;
            self.dock = false;
        }
    }
}

/// A launch or restart: remember the window, and show the splash instead
/// of the main window until starting has finished.
pub fn begin_startup(ui: &AppWindow, tray: bool) {
    WINDOW.with(|slot| *slot.borrow_mut() = Some(ui.as_weak()));
    STARTUP.with(|slot| {
        *slot.borrow_mut() = Startup { phase: StartupPhase::Splash, tray, started: Some(Instant::now()) };
    });
}

pub fn holding_for_startup() -> bool {
    STARTUP.with(|slot| slot.borrow().phase == StartupPhase::Splash || slot.borrow().phase == StartupPhase::HidePending)
}

pub fn show_startup_splash() -> anyhow::Result<()> {
    if STARTUP.with(|slot| slot.borrow().phase) != StartupPhase::Splash {
        return Ok(());
    }
    if SPLASH.with(|slot| slot.borrow().is_some()) {
        return Ok(());
    }
    let splash = SplashWindow::new()?;
    splash.set_status("Starting…".into());
    splash.set_hint(splash_hint(stays(), cfg!(target_os = "macos")).into());
    splash.window().on_close_requested({
        move || match close_action() {
            CloseAction::Hide => {
                hide_splash_to_tray();
                CloseRequestResponse::HideWindow
            }
            CloseAction::Quit => {
                quit_now();
                CloseRequestResponse::HideWindow
            }
        }
    });
    splash.show()?;
    #[cfg(target_os = "macos")]
    macos::set_dock_visible(true);
    SPLASH.with(|slot| *slot.borrow_mut() = Some(splash));
    Ok(())
}

/// Put the splash away and keep the window. Dropping a Slint window on
/// a Mac tears down AccessKit's subclass of the content view while
/// AppKit's Touch Bar finder still has KVO observers on it; the next
/// display cycle then crashes in `_NSTouchBarFinderObservation`. The
/// main window is kept the same way when it is closed.
pub fn hide_startup_splash() {
    cancel_hide_timer();
    SPLASH.with(|slot| {
        if let Some(splash) = slot.borrow().as_ref() {
            let _ = splash.hide();
        }
    });
}

/// The splash window is still held, shown or hidden.
#[cfg(any(test, feature = "ui-tests"))]
pub fn splash_window_held() -> bool {
    SPLASH.with(|slot| slot.borrow().is_some())
}

/// The splash is on screen.
#[cfg(any(test, feature = "ui-tests"))]
pub fn splash_window_visible() -> bool {
    SPLASH.with(|slot| slot.borrow().as_ref().is_some_and(|splash| splash.window().is_visible()))
}

/// A snapshot reached the window: first-time setup and unlocking keep
/// it; a normal start hides to the tray on a Mac and on Windows.
pub fn after_snapshot(window: &slint::Window, view: Pane) {
    let phase = STARTUP.with(|slot| slot.borrow().phase);
    if phase != StartupPhase::Splash && phase != StartupPhase::HidePending {
        return;
    }
    if startup_needs_user(view) {
        finish_startup_with_window();
        return;
    }
    if phase == StartupPhase::HidePending {
        return;
    }
    let (stays_now, tray) = STARTUP.with(|slot| (stays(), slot.borrow().tray));
    match after_splash(stays_now, tray, false) {
        AfterSplash::HideToTray => schedule_hide_after_splash(),
        AfterSplash::OpenWindow => {
            let _ = window;
            finish_startup_with_window();
        }
    }
}

fn schedule_hide_after_splash() {
    STARTUP.with(|slot| slot.borrow_mut().phase = StartupPhase::HidePending);
    SPLASH.with(|slot| {
        if let Some(splash) = slot.borrow().as_ref() {
            splash.set_status("Ready".into());
        }
    });
    let hold = STARTUP.with(|slot| {
        slot.borrow().started.map(|started| splash_hold(started, Instant::now())).unwrap_or(SPLASH_READY)
    });
    let timer = slint::Timer::default();
    timer.start(slint::TimerMode::SingleShot, hold, || {
        hide_splash_to_tray();
    });
    HIDE_TIMER.with(|slot| *slot.borrow_mut() = Some(timer));
}

fn hide_splash_to_tray() {
    let phase = STARTUP.with(|slot| slot.borrow().phase);
    if phase != StartupPhase::Splash && phase != StartupPhase::HidePending {
        return;
    }
    cancel_hide_timer();
    hide_startup_splash();
    STARTUP.with(|slot| slot.borrow_mut().phase = StartupPhase::Done);
    crate::IN_USE.store(false, Ordering::Relaxed);
    #[cfg(target_os = "macos")]
    macos::set_dock_visible(false);
}

fn finish_startup_with_window() {
    let needs_user = WINDOW.with(|slot| {
        slot.borrow().as_ref().and_then(|w| w.upgrade()).is_some_and(|ui| startup_needs_user(ui.global::<crate::App>().get_view()))
    });
    cancel_hide_timer();
    STARTUP.with(|slot| {
        slot.borrow_mut().phase = if needs_user { StartupPhase::NeedsUser } else { StartupPhase::Done };
    });
    WINDOW.with(|slot| {
        if let Some(ui) = slot.borrow().as_ref().and_then(|w| w.upgrade()) {
            show_window(&ui);
            after_shown_window(ui.window());
        }
    });
    // Show the main window first: on Linux, hiding the last window would
    // end the event loop.
    hide_startup_splash();
}

fn cancel_hide_timer() {
    HIDE_TIMER.with(|slot| {
        if let Some(timer) = slot.borrow_mut().take() {
            timer.stop();
        }
    });
}

fn take_splash_for_window() -> bool {
    let phase = STARTUP.with(|slot| slot.borrow().phase);
    if phase == StartupPhase::Splash || phase == StartupPhase::HidePending {
        cancel_hide_timer();
        hide_startup_splash();
        STARTUP.with(|slot| slot.borrow_mut().phase = StartupPhase::Done);
        true
    } else {
        false
    }
}

/// The tray, hide-on-close, and quit confirmation, on a Mac and on
/// Windows. Held by `run` until the event loop ends, so the icon stays.
pub fn install(ui: &AppWindow) -> Option<SwarmTray> {
    if !stays() {
        return None;
    }
    WINDOW.with(|slot| *slot.borrow_mut() = Some(ui.as_weak()));
    listen_for_os_quit();
    #[cfg(target_os = "macos")]
    macos::watch_reopen(ui.as_weak());

    ui.window().on_close_requested({
        let weak = ui.as_weak();
        move || match close_action() {
            CloseAction::Hide => {
                if let Some(ui) = weak.upgrade() {
                    hide_window(&ui);
                }
                CloseRequestResponse::HideWindow
            }
            CloseAction::Quit => {
                quit_now();
                CloseRequestResponse::HideWindow
            }
        }
    });

    ui.global::<crate::App>().on_keep_running(|| {
        keep_running();
    });
    ui.global::<crate::App>().on_hide_window({
        let weak = ui.as_weak();
        move || {
            if close_action() == CloseAction::Hide {
                if let Some(ui) = weak.upgrade() {
                    hide_window(&ui);
                }
            }
        }
    });
    ui.global::<crate::App>().on_confirm_quit(|| {
        quit_now();
    });

    match SwarmTray::new() {
        Ok(tray) => {
            let weak = ui.as_weak();
            tray.on_open({
                let weak = weak.clone();
                move || {
                    if let Some(ui) = weak.upgrade() {
                        show_window(&ui);
                    }
                }
            });
            tray.on_toggle(move || {
                if let Some(ui) = weak.upgrade() {
                    toggle_window(&ui);
                }
            });
            tray.on_quit(|| asked_to_quit());
            if let Err(why) = tray.show() {
                eprintln!("Swarm: the menu bar or tray icon didn't show: {why}");
                return None;
            }
            TRAY.with(|slot| *slot.borrow_mut() = Some(tray.clone_strong()));
            Some(tray)
        }
        Err(why) => {
            eprintln!("Swarm: the menu bar or tray icon didn't start: {why}");
            None
        }
    }
}

/// Quit, Ctrl-Q, q, or Quit Swarm in the tray: ask first on a Mac and
/// on Windows, unless the computer is shutting down.
pub fn asked_to_quit() {
    match quit_action() {
        QuitAction::QuitNow => quit_now(),
        QuitAction::Ask => {
            WINDOW.with(|slot| {
                if let Some(ui) = slot.borrow().as_ref().and_then(|w| w.upgrade()) {
                    let hidden = !ui.window().is_visible();
                    HIDDEN_BEFORE_QUIT.store(hidden, Ordering::Relaxed);
                    show_window(&ui);
                    ui.global::<crate::App>().set_quit_confirm_shown(true);
                } else {
                    quit_now();
                }
            });
        }
    }
}

fn quit_now() {
    force_quit();
    hide_startup_splash();
    WINDOW.with(|slot| {
        if let Some(ui) = slot.borrow().as_ref().and_then(|w| w.upgrade()) {
            ui.global::<crate::App>().set_quit_confirm_shown(false);
        }
    });
    TRAY.with(|slot| {
        if let Some(tray) = slot.borrow_mut().take() {
            if hide_tray_on_quit() {
                let _ = tray.hide();
            }
            // On a Mac, drop the tray so PlatformTray::Drop removes the
            // status item. hide() would call setVisible(false), which
            // macOS 26 persists and then hides the icon on the next launch.
        }
    });
    let _ = slint::quit_event_loop();
}

fn keep_running() {
    WINDOW.with(|slot| {
        if let Some(ui) = slot.borrow().as_ref().and_then(|w| w.upgrade()) {
            ui.global::<crate::App>().set_quit_confirm_shown(false);
            if HIDDEN_BEFORE_QUIT.swap(false, Ordering::Relaxed) {
                hide_window(&ui);
            }
        }
    });
}

fn hide_window(ui: &AppWindow) {
    ui.global::<crate::App>().set_quit_confirm_shown(false);
    let _ = ui.hide();
    crate::IN_USE.store(false, Ordering::Relaxed);
    // Hide the window first, then drop the Dock icon: Accessory with a
    // still-visible window would leave the window up and the Dock empty.
    #[cfg(target_os = "macos")]
    macos::set_dock_visible(false);
}

/// Left click on the menu bar or tray icon: hide the window if it is
/// open, otherwise show it. Open Swarm in the menu still always shows.
fn toggle_window(ui: &AppWindow) {
    if holding_for_startup() {
        show_window(ui);
        after_shown_window(ui.window());
        return;
    }
    let open = window_is_open(ui.window().is_visible(), ui.window().is_minimized());
    #[cfg(target_os = "macos")]
    let open_when_activated = macos::take_activate_open();
    #[cfg(not(target_os = "macos"))]
    let open_when_activated = None;
    match tray_click_action(open, open_when_activated) {
        TrayClick::Hide => hide_window(ui),
        TrayClick::Show => show_window(ui),
    }
}

/// Show the window and bring it to the front: Open Swarm, a left click
/// on the Mac menu bar icon when the window is hidden, a Dock click, a
/// ringing call, a screen-share or a remote-help request.
pub fn show_window(ui: &AppWindow) {
    #[cfg(target_os = "macos")]
    macos::set_dock_visible(true);
    let _ = ui.show();
    bring_to_front(ui.window());
    take_splash_for_window();
}

pub fn surface(window: &slint::Window) {
    if !stays() {
        return;
    }
    #[cfg(target_os = "macos")]
    macos::set_dock_visible(true);
    let _ = window.show();
    bring_to_front(window);
    take_splash_for_window();
}

/// A call ringing, someone asking to share a screen, or a remote-help
/// request, while the window is hidden: show it so it isn't missed.
pub fn surface_if_needed(window: &slint::Window, ring: bool, screen: bool, control: bool) {
    if !stays() || !(ring || screen || control) {
        return;
    }
    if holding_for_startup() || !window.is_visible() {
        surface(window);
    } else {
        #[cfg(target_os = "macos")]
        macos::set_dock_visible(true);
        bring_to_front(window);
    }
}

fn bring_to_front(window: &slint::Window) {
    #[cfg(target_os = "macos")]
    macos::set_dock_visible(true);
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    {
        use slint::winit_030::WinitWindowAccessor;
        window.with_winit_window(|winit| {
            winit.set_visible(true);
            winit.set_minimized(false);
            winit.focus_window();
        });
    }
    #[cfg(target_os = "macos")]
    macos::activate();
    #[cfg(windows)]
    windows::flash(window);
    let _ = window;
}

fn listen_for_os_quit() {
    #[cfg(unix)]
    unix_signals();
    #[cfg(target_os = "macos")]
    macos::listen();
    #[cfg(windows)]
    windows::listen();
}

#[cfg(unix)]
fn unix_signals() {
    unsafe {
        libc::signal(libc::SIGTERM, handle_signal as *const () as libc::sighandler_t);
        libc::signal(libc::SIGINT, handle_signal as *const () as libc::sighandler_t);
    }
}

#[cfg(unix)]
extern "C" fn handle_signal(_: libc::c_int) {
    force_quit();
    let _ = slint::invoke_from_event_loop(|| {
        quit_now();
    });
}

/// After the window is shown: Windows session end. Dock reopen is
/// watched from `install`.
pub fn after_shown_window(window: &slint::Window) {
    if !stays() {
        return;
    }
    #[cfg(windows)]
    windows::hook_session_end(window);
    let _ = window;
}

#[cfg(target_os = "macos")]
mod macos {
    use super::*;
    use objc2::rc::Retained;
    use objc2::runtime::NSObject;
    use objc2::{define_class, msg_send, sel, AllocAnyThread, DefinedClass, MainThreadMarker, MainThreadOnly};
    use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy, NSWorkspace};
    use objc2_foundation::{NSNotification, NSNotificationCenter, NSObjectProtocol, NSString};

    static WATCHING: AtomicBool = AtomicBool::new(false);

    pub fn activate() {
        let Some(mtm) = MainThreadMarker::new() else { return };
        #[allow(deprecated)]
        NSApplication::sharedApplication(mtm).activateIgnoringOtherApps(true);
    }

    /// Regular shows the Dock icon; Accessory hides it while Swarm stays
    /// in the menu bar. Called on the main thread with the rest of the UI.
    pub fn set_dock_visible(visible: bool) {
        let Some(mtm) = MainThreadMarker::new() else { return };
        let policy = if visible {
            NSApplicationActivationPolicy::Regular
        } else {
            NSApplicationActivationPolicy::Accessory
        };
        let _ = NSApplication::sharedApplication(mtm).setActivationPolicy(policy);
    }

    pub fn listen() {
        let Some(mtm) = MainThreadMarker::new() else { return };
        let center = NSWorkspace::sharedWorkspace().notificationCenter();
        let observer = QuitObserver::new(mtm);
        unsafe {
            center.addObserver_selector_name_object(observer.as_ref(), sel!(powerOff:), Some(&NSString::from_str("NSWorkspaceWillPowerOffNotification")), None);
        }
        std::mem::forget(observer);
    }

    pub fn watch_reopen(weak: slint::Weak<AppWindow>) {
        if WATCHING.swap(true, Ordering::Relaxed) {
            return;
        }
        REOPEN.with(|slot| *slot.borrow_mut() = Some(weak));
        let Some(mtm) = MainThreadMarker::new() else { return };
        let observer = ReopenObserver::new(mtm);
        let center = NSNotificationCenter::defaultCenter();
        unsafe {
            center.addObserver_selector_name_object(
                observer.as_ref(),
                sel!(becameActive:),
                Some(&NSString::from_str("NSApplicationDidBecomeActiveNotification")),
                None,
            );
        }
        std::mem::forget(observer);
    }

    thread_local! {
        static REOPEN: RefCell<Option<slint::Weak<AppWindow>>> = const { RefCell::new(None) };
    }

    thread_local! {
        /// Whether the window was open when Swarm last became active,
        /// so a menu bar click that follows can still toggle.
        static ACTIVATE_OPEN: RefCell<Option<(std::time::Instant, bool)>> = const { RefCell::new(None) };
    }

    const ACTIVATE_CLICK: std::time::Duration = std::time::Duration::from_millis(750);

    fn note_activate_open(open: bool) {
        ACTIVATE_OPEN.with(|slot| *slot.borrow_mut() = Some((std::time::Instant::now(), open)));
    }

    pub fn take_activate_open() -> Option<bool> {
        ACTIVATE_OPEN.with(|slot| {
            let taken = slot.borrow_mut().take()?;
            (taken.0.elapsed() <= ACTIVATE_CLICK).then_some(taken.1)
        })
    }

    fn reopen_if_hidden() {
        // Launching Swarm makes it active while the splash is up and the
        // main window is still hidden. Opening the window then would skip
        // the splash and leave it on screen.
        if crate::stay::holding_for_startup() {
            return;
        }
        REOPEN.with(|slot| {
            if let Some(ui) = slot.borrow().as_ref().and_then(|w| w.upgrade()) {
                note_activate_open(window_is_open(ui.window().is_visible(), ui.window().is_minimized()));
                if !ui.window().is_visible() {
                    show_window(&ui);
                }
            }
        });
    }

    struct QuitObserverIvars;

    define_class!(
        #[unsafe(super = NSObject)]
        #[thread_kind = MainThreadOnly]
        #[ivars = QuitObserverIvars]
        struct QuitObserver;

        unsafe impl NSObjectProtocol for QuitObserver {}

        impl QuitObserver {
            #[unsafe(method(powerOff:))]
            fn power_off(&self, _note: &NSNotification) {
                force_quit();
                quit_now();
            }
        }
    );

    impl QuitObserver {
        fn new(mtm: MainThreadMarker) -> Retained<Self> {
            let this = Self::alloc(mtm).set_ivars(QuitObserverIvars);
            unsafe { msg_send![super(this), init] }
        }
    }

    struct ReopenObserverIvars;

    define_class!(
        #[unsafe(super = NSObject)]
        #[thread_kind = MainThreadOnly]
        #[ivars = ReopenObserverIvars]
        struct ReopenObserver;

        unsafe impl NSObjectProtocol for ReopenObserver {}

        impl ReopenObserver {
            #[unsafe(method(becameActive:))]
            fn became_active(&self, _note: &NSNotification) {
                reopen_if_hidden();
            }
        }
    );

    impl ReopenObserver {
        fn new(mtm: MainThreadMarker) -> Retained<Self> {
            let this = Self::alloc(mtm).set_ivars(ReopenObserverIvars);
            unsafe { msg_send![super(this), init] }
        }
    }
}

#[cfg(windows)]
mod windows {
    use super::*;
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use std::sync::atomic::AtomicIsize;
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CallWindowProcW, FlashWindowEx, GetWindowLongPtrW, SetWindowLongPtrW, FLASHWINFO, FLASHW_ALL,
        FLASHW_TIMERNOFG, GWLP_WNDPROC, WM_ENDSESSION, WM_QUERYENDSESSION,
    };

    static OLD_PROC: AtomicIsize = AtomicIsize::new(0);

    pub fn listen() {}

    pub fn hook_session_end(window: &slint::Window) {
        let handle = window.window_handle();
        let Ok(handle) = handle.window_handle() else { return };
        let RawWindowHandle::Win32(h) = handle.as_raw() else { return };
        let hwnd = h.hwnd.get() as HWND;
        unsafe {
            let prev = GetWindowLongPtrW(hwnd, GWLP_WNDPROC);
            if prev == 0 {
                return;
            }
            OLD_PROC.store(prev, Ordering::Relaxed);
            SetWindowLongPtrW(hwnd, GWLP_WNDPROC, session_proc as *const () as isize);
        }
    }

    unsafe extern "system" fn session_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        if msg == WM_QUERYENDSESSION || msg == WM_ENDSESSION {
            force_quit();
            let _ = slint::invoke_from_event_loop(|| quit_now());
        }
        let old = OLD_PROC.load(Ordering::Relaxed);
        if old == 0 {
            return 0;
        }
        CallWindowProcW(Some(std::mem::transmute(old)), hwnd, msg, wparam, lparam)
    }

    pub fn flash(window: &slint::Window) {
        let handle = window.window_handle();
        let Ok(handle) = handle.window_handle() else { return };
        let RawWindowHandle::Win32(h) = handle.as_raw() else { return };
        let hwnd = h.hwnd.get() as HWND;
        let info = FLASHWINFO {
            cbSize: std::mem::size_of::<FLASHWINFO>() as u32,
            hwnd,
            dwFlags: FLASHW_ALL | FLASHW_TIMERNOFG,
            uCount: 5,
            dwTimeout: 0,
        };
        unsafe {
            FlashWindowEx(&info);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn close_hides_on_a_mac_and_on_windows_and_quits_elsewhere() {
        assert_eq!(close_action_for(true, false), CloseAction::Hide);
        assert_eq!(close_action_for(true, true), CloseAction::Quit);
        assert_eq!(close_action_for(false, false), CloseAction::Quit);
    }

    #[test]
    fn quit_asks_first_unless_the_computer_is_stopping() {
        assert_eq!(quit_action_for(true, false), QuitAction::Ask);
        assert_eq!(quit_action_for(true, true), QuitAction::QuitNow);
        assert_eq!(quit_action_for(false, false), QuitAction::QuitNow);
    }

    #[test]
    fn close_hides_quit_asks_keep_running_dismisses_and_quit_swarm_ends_it() {
        let mut s = Session { stays: true, ..Default::default() };
        s.close_clicked();
        assert!(s.hidden && !s.quit && !s.confirm && !s.dock, "close hides");
        s.open();
        assert!(!s.hidden && s.dock, "Open Swarm shows it again");
        s.quit_asked();
        assert!(s.confirm && !s.quit && !s.hidden && s.dock, "Quit asks, and shows the window");
        s.keep_running();
        assert!(!s.confirm && !s.quit && !s.hidden, "Keep running leaves Swarm going");
        s.quit_asked();
        s.confirm_quit();
        assert!(s.quit && !s.confirm, "Quit Swarm ends it");
    }

    #[test]
    fn quit_from_the_menu_bar_while_hidden_asks_and_keep_running_hides_again() {
        let mut s = Session { stays: true, dock: true, ..Default::default() };
        s.close_clicked();
        assert!(s.hidden && !s.dock, "close hides the window and the Dock icon");
        s.quit_asked();
        assert!(s.confirm && !s.hidden && s.dock, "Quit shows the window so the dialog can be used");
        s.keep_running();
        assert!(!s.confirm && !s.quit && s.hidden && !s.dock, "Keep running hides it again");
        s.open();
        s.close_clicked();
        s.quit_asked();
        s.confirm_quit();
        assert!(s.quit && !s.confirm, "Quit Swarm still ends it");
    }

    #[test]
    fn logout_or_sigterm_quits_without_the_dialog() {
        let mut s = Session { stays: true, hidden: true, ..Default::default() };
        s.os_quit();
        assert!(s.quit && !s.confirm);
        let mut closing = Session { stays: true, forced: true, ..Default::default() };
        closing.close_clicked();
        assert!(closing.quit, "close during shutdown quits");
        closing.quit_asked();
        assert!(closing.quit && !closing.confirm);
    }

    #[test]
    fn linux_close_still_quits() {
        let mut s = Session { stays: false, ..Default::default() };
        s.close_clicked();
        assert!(s.quit && !s.hidden);
        s = Session { stays: false, ..Default::default() };
        s.quit_asked();
        assert!(s.quit && !s.confirm);
    }

    #[test]
    fn macos_quit_removes_the_status_item_instead_of_hiding_it() {
        assert!(!hide_tray_on_quit_for(true), "hiding persists VisibleCC = 0 on macOS 26");
        assert!(hide_tray_on_quit_for(false), "Windows still hides the tray icon on quit");
    }

    #[test]
    fn persisted_hidden_status_item_defaults_are_recognised() {
        assert!(hidden_status_item_defaults_key("NSStatusItem VisibleCC Item-0", true));
        assert!(hidden_status_item_defaults_key("NSStatusItem Visible Item-0", true));
        assert!(!hidden_status_item_defaults_key("NSStatusItem VisibleCC Item-0", false));
        assert!(!hidden_status_item_defaults_key("NSStatusItem Preferred Position Item-0", true));
    }

    #[test]
    fn tray_left_click_hides_an_open_window_and_shows_a_hidden_or_minimised_one() {
        assert!(window_is_open(true, false));
        assert!(!window_is_open(true, true), "minimised counts as closed");
        assert!(!window_is_open(false, false));
        assert_eq!(tray_click_action(true, None), TrayClick::Hide);
        assert_eq!(tray_click_action(false, None), TrayClick::Show);
        assert_eq!(
            tray_click_action(true, Some(false)),
            TrayClick::Show,
            "Mac activate may show a hidden window before the click arrives"
        );
        assert_eq!(tray_click_action(true, Some(true)), TrayClick::Hide);
    }

    #[test]
    fn tray_left_click_toggles_the_window_and_open_swarm_always_shows_it() {
        let mut s = Session { stays: true, dock: true, ..Default::default() };
        s.tray_clicked();
        assert!(s.hidden && !s.dock, "left click hides an open window");
        s.tray_clicked();
        assert!(!s.hidden && s.dock, "left click shows it again");
        s.tray_clicked();
        s.open();
        assert!(!s.hidden && s.dock, "Open Swarm still brings the window back");
        s.quit_asked();
        s.keep_running();
        assert!(!s.confirm && !s.quit && !s.hidden, "Keep running still leaves Swarm going");
    }

    #[test]
    fn splash_then_hides_to_the_tray_when_swarm_opens_by_itself() {
        assert_eq!(after_splash(true, true, false), AfterSplash::HideToTray);
        assert_eq!(after_splash(true, true, true), AfterSplash::OpenWindow);
        assert_eq!(after_splash(true, false, false), AfterSplash::OpenWindow, "no tray: keep the window");
        assert_eq!(after_splash(false, false, false), AfterSplash::OpenWindow, "Linux opens the window");
        assert!(startup_needs_user(Pane::Unlock));
        assert!(startup_needs_user(Pane::FirstRun));
        assert!(startup_needs_user(Pane::Words));
        assert!(startup_needs_user(Pane::Locked));
        assert!(startup_needs_user(Pane::Fatal));
        assert!(!startup_needs_user(Pane::Mine));

        let mut mac = StartupSession::launched(true, true);
        mac.saw(Pane::Mine);
        assert_eq!(mac.phase, StartupPhase::HidePending);
        assert!(mac.splash && mac.hidden, "splash stays until Ready has been shown");
        mac.splash_finished();
        assert_eq!(mac.phase, StartupPhase::Done);
        assert!(!mac.splash && mac.hidden && !mac.dock, "then no window, and on a Mac no Dock icon");
        mac.tray_clicked();
        assert!(!mac.hidden && mac.dock, "a click opens the window, and the Dock icon");
    }

    #[test]
    fn splash_keeps_the_window_for_unlock_or_first_run() {
        let mut unlock = StartupSession::launched(true, true);
        unlock.saw(Pane::Unlock);
        assert_eq!(unlock.phase, StartupPhase::NeedsUser);
        assert!(!unlock.splash && !unlock.hidden && unlock.dock, "unlock keeps the window");
        unlock.saw(Pane::Mine);
        assert_eq!(unlock.phase, StartupPhase::NeedsUser, "after unlocking, the window stays");
        assert!(!unlock.hidden);

        let mut first = StartupSession::launched(true, true);
        first.saw(Pane::FirstRun);
        assert!(!first.hidden && !first.splash);
        first.saw(Pane::Words);
        assert_eq!(first.phase, StartupPhase::NeedsUser);
    }

    #[test]
    fn tray_click_during_the_splash_opens_the_window() {
        let mut s = StartupSession::launched(true, true);
        s.tray_clicked();
        assert_eq!(s.phase, StartupPhase::Done);
        assert!(!s.splash && !s.hidden && s.dock, "click during splash opens Swarm");
        s.tray_clicked();
        assert!(s.hidden && !s.dock, "later clicks toggle as usual");
    }

    #[test]
    fn linux_splash_then_opens_the_usual_window() {
        let mut linux = StartupSession::launched(false, false);
        linux.saw(Pane::Mine);
        linux.splash_finished();
        assert_eq!(linux.phase, StartupPhase::Done);
        assert!(!linux.splash && !linux.hidden, "Linux keeps the window");
        assert_eq!(splash_hint(false, false), "");
        assert_eq!(splash_hint(true, true), "Swarm will stay in the menu bar.");
        assert_eq!(splash_hint(true, false), "Swarm will stay in the notification area.");
    }

    #[test]
    fn splash_stays_long_enough_to_read() {
        let start = Instant::now();
        assert_eq!(splash_hold(start, start), SPLASH_LEAST);
        assert_eq!(splash_hold(start, start + SPLASH_LEAST), SPLASH_READY);
        assert_eq!(splash_hold(start, start + Duration::from_secs(5)), SPLASH_READY);
    }

    /// AccessKit 0.26.3 reset the view's class on every drop. After
    /// AppKit's Touch Bar finder has observed the view, that crashes
    /// the next display cycle. The vendored adapter resets only while
    /// the class is still AccessKit's.
    #[test]
    fn accesskit_drop_leaves_kvo_observers_in_place() {
        let src = include_str!("../../vendor/accesskit_macos/src/subclass.rs");
        let drop = src.split("impl Drop for SubclassingAdapter").nth(1).expect("SubclassingAdapter::drop");
        assert!(drop.contains("is_our_subclass"), "drop must see whether KVO has subclassed the view");
        assert!(drop.contains("runtime_class"), "drop must read the real class, not KVO's hidden one");
        assert!(
            !drop.contains("unsafe { object_setClass(view as *mut _, (prev_class as *const AnyClass).cast()) };"),
            "drop must not always reset the view's class"
        );
    }
}
