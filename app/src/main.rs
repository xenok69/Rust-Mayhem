//! The control panel. All game logic is in the library; this only connects it to the window.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use rust_mayhem::bot::{self, Event, Level, Task};
use rust_mayhem::config::{Config, ROBUX_CRATES};
use rust_mayhem::discord::{self, Discord};
use rust_mayhem::history::{Clock, History};
use rust_mayhem::hud::Pin;
use rust_mayhem::input::{self, Hotkey, Stop};
use rust_mayhem::language_pack::{self, Progress};
use rust_mayhem::ocr::Ocr;
use rust_mayhem::pictures;
use rust_mayhem::route;
use rust_mayhem::server::PrivateServer;
use rust_mayhem::update::{self, News, Release, Version};
use rust_mayhem::window::{self, GameWindow, WindowIcon};
use serde::Serialize;
use std::fmt::Display;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tauri::{
    AppHandle, Emitter, Manager, PhysicalPosition, RunEvent, State, WebviewWindow, WindowEvent,
};

const CONFIG_FILE: &str = "config.json";
/// Remembers which Discord messages the next run has to replace.
const MESSAGES_FILE: &str = "discord_messages.json";
const HISTORY_FILE: &str = "history.json";
/// Where a history that cannot be read goes, so that it is not lost.
const DAMAGED_HISTORY_FILE: &str = "history_damaged.json";
/// How often to save the runtime while nothing else happens.
const SAVE_RUNTIME_EVERY: Duration = Duration::from_secs(60);
/// How often to look for a new version. Sooner if it did not work.
const CHECK_FOR_UPDATE_EVERY: Duration = Duration::from_secs(6 * 60 * 60);
const CHECK_FOR_UPDATE_AGAIN: Duration = Duration::from_secs(10 * 60);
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
    /// Empty until `history.json` was read.
    history: Mutex<Option<History>>,
    /// Whether the overlay is open or opening, and not closing.
    overlay_open: AtomicBool,
    /// `None` until an installation was started.
    language_pack: Mutex<Option<LanguagePack>>,
    update: Mutex<Update>,
    /// What the icon in the taskbar shows.
    mood: Mutex<Option<Mood>>,
    /// The handle of the main window. Asking for it later would wait for the window's thread,
    /// which may itself be waiting for the macro.
    window: OnceLock<usize>,
    /// Where this program is. An update replaces that file.
    program: PathBuf,
}

/// The version of the app, and how it stands with a new one.
#[derive(Clone, Serialize)]
struct Update {
    current: Version,
    /// A newer version, if there is one.
    release: Option<Release>,
    /// The latest released version, if this one is newer than that.
    latest_released: Option<Version>,
    step: UpdateStep,
}

#[derive(Clone, PartialEq, Serialize)]
#[serde(tag = "state", rename_all = "lowercase")]
enum UpdateStep {
    Idle,
    Downloading {
        percent: u8,
    },
    /// Runs from the next start on.
    Installed,
    Failed {
        reason: String,
    },
}

impl Default for Update {
    fn default() -> Self {
        Self {
            current: Version::current(),
            release: None,
            latest_released: None,
            step: UpdateStep::Idle,
        }
    }
}

impl UpdateStep {
    /// From then on, there is no way back to another release.
    fn is_under_way(&self) -> bool {
        matches!(self, Self::Downloading { .. } | Self::Installed)
    }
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

/// What the macro is up to, as the color of the app's icon.
#[derive(Clone, Copy, PartialEq)]
enum Mood {
    /// Gray: not running, or paused.
    Stopped,
    /// White: running, but only waiting or jumping.
    Waiting,
    /// Lavender: buying something. The file in the Explorer has this one too.
    Busy,
}

impl Mood {
    /// `None` if Windows cannot load the icon. The window then keeps the one it has.
    fn icon(self) -> Option<&'static WindowIcon> {
        static ICONS: [OnceLock<Option<WindowIcon>>; 3] = [const { OnceLock::new() }; 3];
        let file: &[u8] = match self {
            Self::Stopped => include_bytes!("../icons/icon-stopped.ico"),
            Self::Waiting => include_bytes!("../icons/icon-waiting.ico"),
            Self::Busy => include_bytes!("../icons/icon.ico"),
        };
        let icon = ICONS[self as usize].get_or_init(|| WindowIcon::load(file).ok());
        icon.as_ref()
    }
}

/// Changes the icon of the window and in the taskbar.
fn show_mood(handle: &AppHandle, mood: Mood) {
    let app = handle.state::<App>();
    let mut shown = lock(&app.mood);
    if *shown == Some(mood) {
        return;
    }
    *shown = Some(mood);
    if let (Some(&hwnd), Some(icon)) = (app.window.get(), mood.icon()) {
        icon.show(hwnd as *mut _);
    }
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

    /// Reads the history the first time. An error is only a warning: there is a history
    /// after that in any case.
    fn load_history(&self) -> Result<(), String> {
        let mut history = lock(&self.history);
        if history.is_some() {
            return Ok(());
        }
        let loaded = History::load(Path::new(HISTORY_FILE));
        let problem = loaded.as_ref().err().map(readable);
        *history = Some(loaded.unwrap_or_default());
        let Some(problem) = problem else {
            return Ok(());
        };
        let _ = std::fs::rename(HISTORY_FILE, DAMAGED_HISTORY_FILE);
        Err(format!(
            "The statistics start from zero, because {problem}. The old file is now \
             {DAMAGED_HISTORY_FILE}"
        ))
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

#[derive(Serialize)]
struct Past {
    history: History,
    warning: Option<String>,
}

#[tauri::command]
fn get_history(app: State<App>) -> Past {
    let warning = app.load_history().err();
    let history = lock(&app.history).clone().unwrap_or_default();
    Past { history, warning }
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

#[tauri::command]
fn get_update(app: State<App>) -> Update {
    lock(&app.update).clone()
}

fn change_update(handle: &AppHandle, change: impl FnOnce(&mut Update)) {
    let app = handle.state::<App>();
    let mut update = lock(&app.update);
    change(&mut update);
    let _ = handle.emit("update", &*update);
}

/// Looks for new versions as long as the app is open.
fn look_for_updates(handle: AppHandle) {
    thread::spawn(move || {
        loop {
            // Being offline is no reason to bother the player.
            let Ok(news) = update::check() else {
                thread::sleep(CHECK_FOR_UPDATE_AGAIN);
                continue;
            };
            change_update(&handle, |update| {
                if update.step.is_under_way() {
                    return;
                }
                (update.release, update.latest_released) = match news {
                    News::Nothing => (None, None),
                    News::Newer(release) => (Some(release), None),
                    News::Unreleased(latest) => (None, Some(latest)),
                };
            });
            thread::sleep(CHECK_FOR_UPDATE_EVERY);
        }
    });
}

/// Installs the new version, and starts it unless the macro is running. Everything after
/// the call shows up in the events.
#[tauri::command(async)]
fn install_update(handle: AppHandle, app: State<App>) {
    let mut release = None;
    change_update(&handle, |update| {
        if !update.step.is_under_way() && update.release.is_some() {
            release.clone_from(&update.release);
            update.step = UpdateStep::Downloading { percent: 0 };
        }
    });
    let Some(release) = release else {
        return;
    };
    let set_step = |step| change_update(&handle, |update| update.step = step);
    let result = if cfg!(debug_assertions) {
        Err("this copy was made with cargo run, which cannot update itself".to_string())
    } else {
        let progress = |percent| set_step(UpdateStep::Downloading { percent });
        update::install(&release, &app.program, progress).map_err(readable)
    };
    if let Err(reason) = result {
        return set_step(UpdateStep::Failed { reason });
    }
    set_step(UpdateStep::Installed);
    // If it does not start, the window still offers to restart.
    let _ = restart(handle, app);
}

/// Closes the app and starts it again. The new one waits until this one is gone.
#[tauri::command]
fn restart(handle: AppHandle, app: State<App>) -> Result<(), String> {
    if lock(&app.run).is_some() {
        return Err("the macro is still running".into());
    }
    Command::new(&app.program).spawn().map_err(readable)?;
    handle.exit(0);
    Ok(())
}

/// Opens the page with all releases in the browser.
#[tauri::command]
fn open_releases() -> Result<(), String> {
    let explorer = Command::new("explorer.exe")
        .arg(update::RELEASES_PAGE)
        .spawn();
    explorer.map(drop).map_err(readable)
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

/// Opens the saved private server in Roblox, so that the player can try the link.
#[tauri::command(async)]
fn open_private_server(app: State<App>) -> Result<(), String> {
    if lock(&app.run).is_some() {
        return Err("the macro is still running".into());
    }
    let server = PrivateServer::from_link(&app.config()?.private_server).map_err(readable)?;
    server.open().map_err(readable)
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
    show_mood(&handle, Mood::Waiting);
    if config.overlay {
        show_overlay(&handle, true);
    }
    let stop = Stop::listen_with({
        let handle = handle.clone();
        move || show_stopping(&handle)
    });
    let thread = thread::spawn({
        let stop = stop.clone();
        move || run_bot(&handle, &config, stop)
    });
    *run = Some(Run { stop, thread });
    Ok(())
}

#[tauri::command]
fn stop(handle: AppHandle, app: State<App>) {
    if let Some(run) = &*lock(&app.run) {
        run.stop.set();
        show_stopping(&handle);
    }
}

/// Says so right away, because the run first finishes what it is in the middle of.
fn show_stopping(handle: &AppHandle) {
    show_mood(handle, Mood::Stopped);
    let _ = handle.emit("stopping", ());
}

/// Pauses the current run, or continues it. Does nothing without one.
#[tauri::command]
fn pause(handle: AppHandle, app: State<App>) {
    let paused = match &*lock(&app.run) {
        Some(run) if !run.stop.is_set() => run.stop.toggle_pause(),
        _ => return,
    };
    // After continuing, the next report says whether there is something to do.
    show_mood(
        &handle,
        match paused {
            true => Mood::Stopped,
            false => Mood::Waiting,
        },
    );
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

fn unix_time() -> u64 {
    let time = SystemTime::now().duration_since(UNIX_EPOCH);
    time.map_or(0, |time| time.as_secs())
}

/// Adds what happens during a run to the history.
struct Recorder<'a> {
    handle: &'a AppHandle,
    clock: Clock,
    saved: Instant,
    /// The last problem with saving, so that it is reported once.
    problem: Option<String>,
}

impl<'a> Recorder<'a> {
    fn start(handle: &'a AppHandle) -> Self {
        let app = handle.state::<App>();
        let _ = app.load_history(); // The window did this before and showed any problem.
        if let Some(history) = &mut *lock(&app.history) {
            history.begin(unix_time());
            let _ = handle.emit("history", &*history);
        }
        let now = Instant::now();
        Self {
            handle,
            clock: Clock::start(now),
            saved: now,
            problem: None,
        }
    }

    /// `None` stands for the end of the run. Returns a new problem with saving.
    fn record(&mut self, event: Option<&Event>, paused: bool) -> Option<String> {
        let app = self.handle.state::<App>();
        let mut history = lock(&app.history);
        let history = history.as_mut()?;
        history.set_runtime(self.clock.tick(Instant::now(), paused));
        let changed = event.is_none_or(|event| history.record(event, unix_time()));
        if changed {
            let _ = self.handle.emit("history", &*history);
        }
        if !changed && self.saved.elapsed() < SAVE_RUNTIME_EVERY {
            return None;
        }
        self.saved = Instant::now();
        let error = history.save(Path::new(HISTORY_FILE)).err();
        let problem = error.map(|e| format!("The statistics could not be saved: {e:#}"));
        let is_new = problem != self.problem;
        self.problem = problem.clone();
        problem.filter(|_| is_new)
    }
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
    let recorder = Mutex::new(Recorder::start(handle));
    let record = |event: Option<&Event>| {
        let problem = lock(&recorder).record(event, stop.is_paused());
        if let Some(problem) = problem {
            warn(problem);
        }
    };
    let emit = |event: Event| {
        // A last report can still arrive just after the player paused or stopped.
        let halted = stop.is_paused() || stop.is_set();
        if let (Event::Stats(stats), false) = (&event, halted) {
            let mood = match stats.task {
                Task::Idle => Mood::Waiting,
                Task::Crates | Task::Upgrades => Mood::Busy,
            };
            show_mood(handle, mood);
        }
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
        record(Some(&event));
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
    record(None);
    show_mood(handle, Mood::Stopped);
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
    let program = std::env::current_exe().unwrap_or_default();
    #[cfg(not(debug_assertions))]
    if let Some(folder) = program.parent() {
        let _ = std::env::set_current_dir(folder);
        update::clean_up(&program);
    }

    tauri::Builder::default()
        .manage(App {
            program,
            ..App::default()
        })
        .invoke_handler(tauri::generate_handler![
            get_state,
            get_history,
            save_config,
            scan_pins,
            test_discord,
            test_screenshot,
            open_private_server,
            install_language_pack,
            get_update,
            install_update,
            restart,
            open_releases,
            start,
            pause,
            stop
        ])
        .setup(|app| {
            pictures::delete_old();
            if let Some(window) = app.get_webview_window("main") {
                let _ = app.state::<App>().window.set(window.hwnd()?.0 as usize);
            }
            show_mood(app.handle(), Mood::Stopped);
            // Clicks go through the overlay to the game, including those of the macro.
            if let Some(overlay) = app.get_webview_window("overlay") {
                overlay.set_ignore_cursor_events(true)?;
            }
            listen_for_hotkeys(app.handle().clone());
            look_for_updates(app.handle().clone());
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
