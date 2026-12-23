//! The control panel. All game logic is in the library; this only connects it to the window.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use rust_mayhem::bot::{self, Event, Level};
use rust_mayhem::config::{Config, ROBUX_CRATES};
use rust_mayhem::discord::{self, Discord};
use rust_mayhem::hud::Pin;
use rust_mayhem::input::{self, Hotkey, Stop};
use rust_mayhem::language_pack::{self, Progress};
use rust_mayhem::ocr::Ocr;
use rust_mayhem::route;
use rust_mayhem::window::{self, GameWindow};
use serde::Serialize;
use std::fmt::Display;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use tauri::{
    AppHandle, Emitter, Manager, PhysicalPosition, RunEvent, State, WebviewWindow, WindowEvent,
};

const CONFIG_FILE: &str = "config.json";
/// Remembers which Discord messages the next run has to replace.
const MESSAGES_FILE: &str = "discord_messages.json";
/// How long the overlay still shows that a run ended, and why if there was a problem.
const OVERLAY_LINGERS: Duration = Duration::from_secs(2);
const OVERLAY_LINGERS_ON_PROBLEM: Duration = Duration::from_secs(6);
/// A bit longer than the closing animation in overlay.css.
const OVERLAY_CLOSES: Duration = Duration::from_millis(500);

#[derive(Default)]
struct App {
    /// Empty until `config.json` was read successfully, so a damaged file is never overwritten.
    config: Mutex<Option<Config>>,
    run: Mutex<Option<Run>>,
    /// Whether the overlay is open or opening, and not closing.
    overlay_open: AtomicBool,
    /// `None` until an installation was started.
    language_pack: Mutex<Option<LanguagePack>>,
}

/// How it stands with the language pack that the macro needs to read the game.
#[derive(Clone, Serialize)]
#[serde(tag = "state", rename_all = "lowercase")]
enum LanguagePack {
    Installed,
    Missing,
    /// Windows is asking the player for permission.
    Asking,
    Installing {
        percent: u8,
    },
    /// Installed, but it only works after a restart.
    Restart,
    Failed {
        reason: String,
    },
}

struct Run {
    stop: Stop,
    thread: JoinHandle<()>,
}

#[derive(Serialize)]
struct Status {
    config: Config,
    running: bool,
    paused: bool,
    route_exists: bool,
    /// Listed, but never bought.
    robux_crates: &'static [&'static str],
    language_pack: LanguagePack,
}

#[derive(Serialize)]
struct Scan {
    pins: Vec<Pin>,
    config: Config,
}

#[derive(Clone, Serialize)]
struct Finished {
    error: Option<String>,
}

/// Shows an error with everything that caused it.
fn readable(error: impl Display) -> String {
    format!("{error:#}")
}

/// A panic elsewhere must not lock the player out of the Stop button.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl App {
    fn language_pack(&self) -> LanguagePack {
        match &*lock(&self.language_pack) {
            Some(state @ (LanguagePack::Asking | LanguagePack::Installing { .. })) => state.clone(),
            // The player may also have installed it in the Windows settings.
            _ if Ocr::is_available() => LanguagePack::Installed,
            state => state.clone().unwrap_or(LanguagePack::Missing),
        }
    }

    /// The current config, read from disk the first time.
    fn config(&self) -> Result<Config, String> {
        let mut config = lock(&self.config);
        if config.is_none() {
            *config = Some(Config::load(Path::new(CONFIG_FILE)).map_err(readable)?);
        }
        Ok(config.clone().unwrap_or_default())
    }

    /// Changes the config and saves it. If saving fails, nothing changes.
    fn edit_config(&self, edit: impl FnOnce(&mut Config)) -> Result<Config, String> {
        let mut config = lock(&self.config);
        let mut changed = config
            .clone()
            .ok_or("config.json could not be read, so nothing was saved")?;
        edit(&mut changed);
        changed
            .save(Path::new(CONFIG_FILE))
            .map_err(|e| format!("config.json could not be saved: {}", readable(e)))?;
        *config = Some(changed.clone());
        Ok(changed)
    }
}

/// Shows or hides the small window that says what the macro is doing.
fn show_overlay(handle: &AppHandle, visible: bool) {
    let Some(overlay) = handle.get_webview_window("overlay") else {
        return;
    };
    let set_visible = |overlay: &WebviewWindow, visible| {
        if let Ok(hwnd) = overlay.hwnd() {
            window::show_without_focus(hwnd.0, visible);
        }
    };
    let open = &handle.state::<App>().overlay_open;
    open.store(visible, Ordering::SeqCst);
    if visible {
        // If this fails, it still shows where it was before.
        let _ = place_overlay(&overlay);
        set_visible(&overlay, true);
    }
    // The page plays the animation. The window can only go away after that.
    let _ = handle.emit("overlay", visible);
    if !visible {
        let handle = handle.clone();
        thread::spawn(move || {
            thread::sleep(OVERLAY_CLOSES);
            if !handle.state::<App>().overlay_open.load(Ordering::SeqCst) {
                set_visible(&overlay, false);
            }
        });
    }
}

/// Moves the overlay to the top middle of the screen that Roblox is on.
fn place_overlay(overlay: &WebviewWindow) -> tauri::Result<()> {
    let game = GameWindow::find().and_then(|game| game.center()).ok();
    let monitor = match game {
        Some((x, y)) => overlay.monitor_from_point(x.into(), y.into())?,
        None => None,
    };
    let Some(monitor) = monitor.or(overlay.primary_monitor()?) else {
        return Ok(());
    };
    // Windows scales the overlay when it arrives on a screen with another scale.
    let scale = monitor.scale_factor() / overlay.scale_factor()?;
    let width = f64::from(overlay.outer_size()?.width) * scale;
    let left = (f64::from(monitor.size().width) - width) / 2.0;
    overlay.set_position(PhysicalPosition::new(
        monitor.position().x + left.round() as i32,
        monitor.position().y,
    ))
}

#[tauri::command]
fn get_state(app: State<App>) -> Result<Status, String> {
    let config = app.config()?;
    let paused = lock(&app.run).as_ref().map(|run| run.stop.is_paused());
    Ok(Status {
        running: paused.is_some(),
        paused: paused.unwrap_or(false),
        route_exists: route::exists(&config.crate_route),
        config,
        robux_crates: &ROBUX_CRATES,
        language_pack: app.language_pack(),
    })
}

#[tauri::command]
fn save_config(handle: AppHandle, app: State<App>, config: Config) -> Result<(), String> {
    if config.gem_reserve < 0.0 {
        return Err("the gem reserve cannot be negative".into());
    }
    let overlay = config.overlay;
    let mut overlay_before = overlay;
    app.edit_config(|current| {
        let before = std::mem::replace(current, config);
        overlay_before = before.overlay;
        // A run may have found a crate that the window did not know about yet.
        for rule in before.crates {
            if !current.crates.iter().any(|c| c.name == rule.name) {
                current.crates.push(rule);
            }
        }
    })?;
    // Unlike the other settings, this one also changes the current run.
    if overlay != overlay_before && lock(&app.run).is_some() {
        show_overlay(&handle, overlay);
    }
    Ok(())
}

/// `async` moves this off the window's thread, because reading the screen takes a moment.
#[tauri::command(async)]
fn scan_pins(app: State<App>) -> Result<Scan, String> {
    let pins = bot::scan_pins().map_err(readable)?;
    let config = app.edit_config(|c| c.change_goals(&c.goal_changes(&pins)))?;
    Ok(Scan { pins, config })
}

fn set_language_pack(handle: &AppHandle, state: LanguagePack) {
    *lock(&handle.state::<App>().language_pack) = Some(state.clone());
    let _ = handle.emit("language-pack", state);
}

/// Installs the language pack. Everything after the call shows up in the events.
#[tauri::command(async)]
fn install_language_pack(handle: AppHandle, app: State<App>) {
    {
        let mut state = lock(&app.language_pack);
        if let Some(LanguagePack::Asking | LanguagePack::Installing { .. }) = &*state {
            return;
        }
        *state = Some(LanguagePack::Asking);
    }
    set_language_pack(&handle, LanguagePack::Asking);
    match language_pack::install() {
        Ok(()) => follow_language_pack(handle),
        Err(error) => {
            let reason = readable(error);
            set_language_pack(&handle, LanguagePack::Failed { reason });
        }
    }
}

/// Shows an installation that is going on, until it is over.
fn follow_language_pack(handle: AppHandle) {
    set_language_pack(&handle, LanguagePack::Installing { percent: 0 });
    thread::spawn(move || {
        language_pack::follow(|progress| {
            let state = match progress {
                Progress::Working(percent) => LanguagePack::Installing { percent },
                Progress::Done if Ocr::is_available() => LanguagePack::Installed,
                Progress::Done | Progress::Restart => LanguagePack::Restart,
                Progress::Failed(reason) => LanguagePack::Failed { reason },
            };
            set_language_pack(&handle, state);
        });
    });
}

/// Sends a test message with the saved settings, whether or not Discord is switched on.
#[tauri::command(async)]
fn test_discord(app: State<App>) -> Result<String, String> {
    discord::test(&app.config()?.discord).map_err(readable)
}

/// The same with a picture of the game. Needs Roblox to be open.
#[tauri::command(async)]
fn test_screenshot(app: State<App>) -> Result<String, String> {
    discord::test_screenshot(&app.config()?.discord).map_err(readable)
}

#[tauri::command]
fn start(handle: AppHandle, app: State<App>) -> Result<(), String> {
    let config = app.config()?;
    // Held until the run is stored, so that a run that ends at once cannot clear it too early.
    let mut run = lock(&app.run);
    if run.is_some() {
        return Err("the macro is already running".into());
    }
    let _ = handle.emit("started", ());
    if config.overlay {
        show_overlay(&handle, true);
    }
    let stop = Stop::listen();
    let thread = thread::spawn({
        let stop = stop.clone();
        move || run_bot(&handle, &config, stop)
    });
    *run = Some(Run { stop, thread });
    Ok(())
}

#[tauri::command]
fn stop(app: State<App>) {
    if let Some(run) = &*lock(&app.run) {
        run.stop.set();
    }
}

/// Pauses the current run, or continues it. Does nothing without one.
#[tauri::command]
fn pause(handle: AppHandle, app: State<App>) {
    let paused = match &*lock(&app.run) {
        Some(run) if !run.stop.is_set() => run.stop.toggle_pause(),
        _ => return,
    };
    let _ = handle.emit("paused", paused);
}

fn listen_for_hotkeys(handle: AppHandle) {
    thread::spawn(move || {
        input::listen_for_hotkeys(|hotkey| match hotkey {
            // The page starts the run, because it has to save the settings first.
            Hotkey::Start => _ = handle.emit("start-pressed", ()),
            Hotkey::Pause => pause(handle.clone(), handle.state()),
        });
    });
}

fn run_bot(handle: &AppHandle, config: &Config, stop: Stop) {
    let app = handle.state::<App>();
    let overlay = handle.get_webview_window("overlay");
    // As a number, because the macro reports from more than one thread.
    let overlay = overlay.and_then(|overlay| overlay.hwnd().ok().map(|hwnd| hwnd.0 as usize));
    let warn = {
        let handle = handle.clone();
        move |text| {
            let level = Level::Warning;
            let _ = handle.emit("bot", Event::Log { level, text });
        }
    };
    let discord = Discord::start(&config.discord, Path::new(MESSAGES_FILE), warn.clone())
        .unwrap_or_else(|error| {
            warn(format!("Discord is off for this run: {error:#}"));
            None
        });
    let emit = |event: Event| {
        // Every few seconds, because the player may open something else that stays on top.
        if let (Event::Stats(_), Some(hwnd)) = (&event, &overlay) {
            window::keep_on_top(*hwnd as *mut _);
        }
        let saved = match &event {
            Event::CrateSeen(offer) => app.edit_config(|c| _ = c.add_crate(&offer.name)).map(drop),
            Event::GoalsChanged(changes) => app.edit_config(|c| c.change_goals(changes)).map(drop),
            _ => Ok(()),
        };
        if let Err(text) = saved {
            let level = Level::Error;
            let _ = handle.emit("bot", Event::Log { level, text });
        }
        if let Some(discord) = &discord {
            discord.event(&event);
        }
        let _ = handle.emit("bot", event);
    };

    let result = catch_unwind(AssertUnwindSafe(|| bot::run(config, stop.clone(), &emit)));
    let error = match result {
        Ok(result) => result.err().map(readable),
        Err(panic) => {
            let text = panic
                .downcast_ref::<String>()
                .map(String::as_str)
                .or_else(|| panic.downcast_ref::<&str>().copied())
                .unwrap_or("no details");
            Some(format!("the macro crashed: {text}"))
        }
    };
    stop.set(); // Also ends the F3 listener.
    *lock(&app.run) = None;
    let lingers = match error {
        Some(_) => OVERLAY_LINGERS_ON_PROBLEM,
        None => OVERLAY_LINGERS,
    };
    let _ = handle.emit(
        "finished",
        Finished {
            error: error.clone(),
        },
    );

    // On its own thread, because closing the app waits for this one.
    let handle = handle.clone();
    thread::spawn(move || {
        thread::sleep(lingers);
        if lock(&handle.state::<App>().run).is_none() {
            show_overlay(&handle, false);
        }
    });
    // Last, because it can take a while. A new run does not have to wait for it.
    if let Some(discord) = discord {
        discord.finish(error);
    }
}

/// Stops a run and gives it a moment to let go of held keys.
fn stop_before_exit(app: &App) {
    // Taken out first: the ending run needs the lock itself.
    let Some(run) = lock(&app.run).take() else {
        return;
    };
    run.stop.set();
    let deadline = Instant::now() + Duration::from_secs(3);
    while !run.thread.is_finished() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(10));
    }
}

fn main() {
    // Tauri asks Windows for the same setting later, which then changes nothing.
    window::use_real_pixels();
    // Shared copies keep their files next to the program, wherever they are started from.
    // Under `cargo run` they are in the project folder.
    #[cfg(not(debug_assertions))]
    if let Some(folder) = std::env::current_exe()
        .ok()
        .as_deref()
        .and_then(Path::parent)
    {
        let _ = std::env::set_current_dir(folder);
    }

    tauri::Builder::default()
        .manage(App::default())
        .invoke_handler(tauri::generate_handler![
            get_state,
            save_config,
            scan_pins,
            test_discord,
            test_screenshot,
            install_language_pack,
            start,
            pause,
            stop
        ])
        .setup(|app| {
            // Clicks go through the overlay to the game, including those of the macro.
            if let Some(overlay) = app.get_webview_window("overlay") {
                overlay.set_ignore_cursor_events(true)?;
            }
            listen_for_hotkeys(app.handle().clone());
            // The app may have been closed and opened again during an installation.
            if language_pack::is_installing() {
                follow_language_pack(app.handle().clone());
            }
            Ok(())
        })
        .on_window_event(|window, event| {
            // The hidden overlay would otherwise keep the app running.
            if window.label() == "main" && matches!(event, WindowEvent::Destroyed) {
                window.app_handle().exit(0);
            }
        })
        .build(tauri::generate_context!())
        .expect("the window could not be created")
        .run(|handle, event| {
            if let RunEvent::Exit = event {
                let app = handle.state::<App>();
                stop_before_exit(&app);
                let installing = matches!(
                    &*lock(&app.language_pack),
                    Some(LanguagePack::Installing { .. })
                );
                if installing {
                    let _ = language_pack::show_in_terminal();
                }
            }
        });
}
