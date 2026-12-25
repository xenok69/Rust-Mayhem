//! The main loop: decides what to do next and does it.

use crate::banner::Worker;
use crate::config::{Alert, Config, GoalChanges};
use crate::frame::Frame;
use crate::frame::Point;
use crate::hud::{self, CrateOffer, CratePage, Pin, PinsPanel};
use crate::idle;
use crate::input::{Input, Interrupted, Key, LostFocus, NeverCameBack, Stop};
use crate::ocr::Ocr;
use crate::pictures;
use crate::plan::{self, Choice, Tour};
use crate::route::Route;
use crate::screen::{self, Button, Screen};
use crate::server::PrivateServer;
use crate::tree::{self, NodeState};
use crate::watch::{self, Claims, Picture};
use crate::window::GameWindow;
use anyhow::{Result, bail};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, sleep};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    Info,
    Success,
    Warning,
    Error,
}

/// What the macro is busy with. The app's icon and the status on Discord show it as a color.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Task {
    /// Waiting, whether or not Roblox is in front.
    #[default]
    Idle,
    /// The whole visit to the crate shop, including the walk.
    Crates,
    Upgrades,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Stats {
    pub task: Task,
    /// One short line, such as "Waiting for the restock".
    pub activity: String,
    pub money: Option<f64>,
    pub gems: Option<f64>,
    pub crates_bought: u32,
    pub upgrades_bought: u32,
    /// Seconds until the next visit to the crate shop. Not rounded, so that a countdown
    /// based on it does not jump with every update.
    pub next_crate_visit: Option<f64>,
    /// What the crate shop had for sale at the end of the last complete visit.
    pub stock: Option<Stock>,
    /// Without the language pack nothing can be read, so all it does is hold space.
    pub language_pack_missing: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Stock {
    /// One for each slot that still sells something, so a crate can be in here twice.
    pub crates: Vec<StockedCrate>,
    /// Whether some slot could not be read, so there may be more.
    pub incomplete: bool,
    /// Unix time.
    pub checked: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct StockedCrate {
    pub name: String,
    pub price: Option<f64>,
}

/// Serialized as `{"type": "log", "data": {...}}`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub enum Event {
    Log {
        level: Level,
        text: String,
    },
    Stats(Stats),
    /// Latest pins, in on-screen order.
    Pins(Vec<Pin>),
    /// The list of upgrades has to change, after buying one or reading the pins.
    GoalsChanged(GoalChanges),
    /// One crate shop page was read.
    CrateSeen(CrateOffer),
    UpgradeBought {
        name: String,
        #[serde(skip)]
        alert: Alert,
        /// Only if there is an alert.
        #[serde(skip)]
        picture: Option<Picture>,
    },
    CrateBought {
        name: String,
        #[serde(skip)]
        alert: Alert,
        #[serde(skip)]
        picture: Option<Picture>,
    },
    /// The shop sells a crate with an alert. Once per restock.
    CrateInStock {
        name: String,
        price: Option<f64>,
        #[serde(skip)]
        alert: Alert,
        #[serde(skip)]
        picture: Option<Picture>,
    },
    /// A cutscene played. What its text did not show is `None`.
    Cutscene {
        block: Option<String>,
        /// 1000 for a block with a chance of 1 in 1000.
        rarity: Option<u64>,
        #[serde(skip)]
        picture: Option<Picture>,
    },
    /// The game loaded this biome.
    Biome {
        name: String,
    },
    /// A worker was claimed. `None` if the screen never showed which one.
    Unboxed {
        crate_name: String,
        worker: Option<Worker>,
        #[serde(skip)]
        picture: Option<Picture>,
    },
}

/// Reads the pins once. Needs the main view. Only touches the game if the pins are hidden.
pub fn scan_pins() -> Result<Vec<Pin>> {
    let window = GameWindow::find()?;
    let frame = window.capture()?;
    let screen = screen::detect(&frame);
    if screen != Screen::World {
        bail!("open the main view first (this is {screen:?})");
    }
    let ocr = Ocr::new()?;
    let stop = Stop::listen();
    let mut input = Input::new(&window, stop.clone());
    let pins = settled_pins(&mut input, &ocr, frame);
    stop.set(); // Ends the hotkey listener.
    Ok(pins?.into_iter().map(|(pin, _)| pin).collect())
}

/// Shows and reads the pins. The game sometimes redraws the panel, which leaves it half
/// empty for a moment, so this needs the same reading twice in a row. Empty if it fails.
fn settled_pins(input: &mut Input, ocr: &Ocr, frame: Frame) -> Result<Vec<(Pin, Point)>> {
    // Not the amounts, because those change all the time.
    let summary = |pins: &[(Pin, Point)]| -> Vec<_> {
        let ready = |p: &Pin| p.requirements.iter().map(|r| r.ready).collect::<Vec<_>>();
        pins.iter()
            .map(|(p, _)| (p.name.clone(), p.header, ready(p)))
            .collect()
    };
    let mut frame = frame;
    let mut last = Vec::new();
    for _ in 0..8 {
        frame = show_pins(input, ocr, frame)?;
        let pins = hud::located_pins(ocr, &frame)?;
        let now = summary(&pins);
        if !now.is_empty() && now == last {
            return Ok(pins);
        }
        last = now;
        sleep(Duration::from_millis(250));
        frame = input.look()?.0;
    }
    Ok(Vec::new())
}

/// Makes sure the pins can be read: hides the leaderboard and opens the pins panel.
/// Returns the latest picture, whether or not that worked.
fn show_pins(input: &mut Input, ocr: &Ocr, mut frame: Frame) -> Result<Frame> {
    // A swallowed key press or click is normal, so give each one a few tries.
    for _ in 0..3 {
        if !hud::leaderboard_open(ocr, &frame)? {
            break;
        }
        input.window.focus()?;
        input.tap(Key::Tab)?;
        input.wait(500)?;
        frame = input.look()?.0;
    }
    for _ in 0..3 {
        let PinsPanel::Closed(arrow) = hud::pins_panel(&frame) else {
            break;
        };
        input.window.focus()?;
        input.click_at(Screen::World, arrow)?;
        input.park_mouse()?;
        input.wait(800)?; // The panel slides in.
        frame = input.look()?.0;
    }
    Ok(frame)
}

/// How long Roblox may take to open and load the game. It may have to update itself first.
const OPENING_TAKES: Duration = Duration::from_secs(300);
/// How often to check whether the game has loaded.
const CHECK_OPENING_EVERY: Duration = Duration::from_secs(5);
/// Roblox is opened at most this many times within the window. After that, something is wrong
/// that opening it again does not fix.
const MAX_OPENINGS: usize = 5;
const OPENING_WINDOW: Duration = Duration::from_secs(3600);

/// When Roblox was opened recently.
#[derive(Default)]
struct Openings(Vec<Instant>);

impl Openings {
    fn may_open(&mut self, now: Instant) -> bool {
        self.0
            .retain(|time| now.saturating_duration_since(*time) < OPENING_WINDOW);
        self.0.len() < MAX_OPENINGS
    }

    fn add(&mut self, now: Instant) {
        self.0.push(now);
    }
}

/// What outlives the Roblox window, if that has to be opened again during a run.
#[derive(Default)]
struct Kept {
    stats: Stats,
    /// Crates whose alert was sent, and when the shop restocks and may sell them anew.
    in_stock_until: HashMap<String, Instant>,
}

/// How a run in one Roblox window ended, if not by something that has to stop the macro.
enum Ending {
    /// The player stopped it, or there is nothing left to do.
    Done,
    /// The macro cannot go on in this window, but a freshly opened game may fix that.
    Stuck(anyhow::Error),
}

/// Runs until `stop` is set (returns `Ok`) or something unexpected happens (`Err`). With a
/// link to the player's private server, it opens that whenever Roblox is not open, and also
/// closes and opens Roblox again when it is stuck. Without one, it does neither.
pub fn run(config: &Config, stop: Stop, emit: &(dyn Fn(Event) + Sync)) -> Result<()> {
    let has_link = !config.private_server.is_empty();
    let warn = |text: String| {
        emit(Event::Log {
            level: Level::Warning,
            text,
        });
    };
    let mut kept = Kept::default();
    let mut openings = Openings::default();
    loop {
        let window = match GameWindow::find() {
            Ok(window) => window,
            Err(error) if !has_link => return Err(error),
            Err(_) => {
                if !openings.may_open(Instant::now()) {
                    bail!("Roblox had to be opened {MAX_OPENINGS} times within an hour");
                }
                openings.add(Instant::now());
                match open_private_server(config, &stop, &mut kept.stats, emit) {
                    Ok(Some(window)) => window,
                    // Stopping while Roblox loads is not a failure.
                    _ if stop.is_set() => return Ok(()),
                    Err(error) => return Err(error),
                    Ok(None) => {
                        let problem = "the game did not load within five minutes";
                        if !openings.may_open(Instant::now()) {
                            bail!(problem);
                        }
                        warn(format!("Opening Roblox again, because {problem}"));
                        // It may not even have a window yet.
                        if let Ok(window) = GameWindow::find() {
                            window.close()?;
                        }
                        continue;
                    }
                }
            }
        };
        let error = match run_in(window, config, &mut kept, stop.clone(), emit) {
            Ok(Ending::Done) => return Ok(()),
            Err(error) if window.is_open() => return Err(error),
            Ok(Ending::Stuck(error)) | Err(error) => error,
        };
        if !window.is_open() {
            if !has_link {
                bail!("Roblox was closed");
            }
            warn("Roblox was closed".into());
            continue;
        }
        // Roblox stays open unless it is certain that it can be opened again.
        if PrivateServer::from_link(&config.private_server).is_err()
            || !openings.may_open(Instant::now())
        {
            return Err(error);
        }
        warn(format!(
            "Closing Roblox and opening it again, because {error:#}"
        ));
        window.close()?;
    }
}

/// Opens Roblox and waits until the main view of the game shows. `None` if it never does.
fn open_private_server(
    config: &Config,
    stop: &Stop,
    stats: &mut Stats,
    emit: &dyn Fn(Event),
) -> Result<Option<GameWindow>> {
    let mut doing = |activity: &str| {
        stats.task = Task::Idle;
        stats.activity = activity.into();
        stats.next_crate_visit = None;
        emit(Event::Stats(stats.clone()));
    };
    // Closing Roblox takes a moment, in which the player may have stopped the macro.
    if stop.is_set() {
        bail!("stopped by hotkey");
    }
    let server = PrivateServer::from_link(&config.private_server)?;
    doing("Opening your private server");
    emit(Event::Log {
        level: Level::Info,
        text: "Opening Roblox in your private server".into(),
    });
    server.open()?;

    let mut end = Instant::now() + OPENING_TAKES;
    let mut loading = false;
    let mut known = 0;
    // Twice in a row, so that it is not just something that flashes by while loading.
    while known < 2 {
        let next_check = Instant::now() + CHECK_OPENING_EVERY;
        while Instant::now() < next_check {
            if stop.is_set() {
                bail!("stopped by hotkey");
            }
            sleep(Duration::from_millis(50));
        }
        if stop.is_paused() {
            // The player may be busy in Roblox, so do not close it on them.
            end = Instant::now() + OPENING_TAKES;
        }
        if Instant::now() > end {
            return Ok(None);
        }
        // Looked up every time, because Roblox may replace its window while it starts.
        let Ok(window) = GameWindow::find() else {
            known = 0;
            continue;
        };
        if !loading {
            loading = true;
            doing("Waiting for the game to load");
        }
        known = match window.capture().map(|frame| screen::detect(&frame)) {
            Ok(Screen::World) => known + 1,
            _ => 0,
        };
    }
    let window = GameWindow::find()?;
    if !stop.is_paused() {
        let _ = window.focus();
    }
    emit(Event::Log {
        level: Level::Success,
        text: "The game is loaded".into(),
    });
    Ok(Some(window))
}

/// Runs for as long as this Roblox window is open.
fn run_in(
    window: GameWindow,
    config: &Config,
    kept: &mut Kept,
    stop: Stop,
    emit: &(dyn Fn(Event) + Sync),
) -> Result<Ending> {
    /// Ends the watcher however the macro ends, even by a crash.
    struct Done<'a>(&'a AtomicBool);
    impl Drop for Done<'_> {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }

    let claims = Claims::default();
    let done = AtomicBool::new(false);
    thread::scope(|scope| {
        let _done = Done(&done);
        scope.spawn(|| watch::run(window, &claims, &done, emit));
        play(config, &window, &claims, kept, stop, emit)
    })
}

fn play(
    config: &Config,
    window: &GameWindow,
    claims: &Claims,
    kept: &mut Kept,
    stop: Stop,
    emit: &dyn Fn(Event),
) -> Result<Ending> {
    let mut bot = Bot {
        config: config.clone(),
        ocr: Ocr::new().ok(),
        input: Input::new(window, stop.clone()),
        claims,
        emit,
        kept,
        next_crates: None,
        crate_route: None,
        missed_loops: 0,
        last_hold: None,
        pins_hidden: false,
        goals_matched: false,
        unknown_since: None,
        failures: Vec::new(),
        visit_bought: 0,
    };
    bot.prepare()?;
    if let Err(error) = idle::watch_mouse() {
        bot.log(
            Level::Warning,
            format!("Not holding space while waiting: {error:#}"),
        );
    }
    match bot.run() {
        // Stopping interrupts whatever was happening, which is not a failure.
        Err(_) if stop.is_set() => Ok(Ending::Done),
        Err(error) => {
            if let Some(file) = bot.save_picture() {
                bot.log(Level::Info, format!("Saved what was on screen to {file}"));
            }
            // The player is doing something else, and Roblox is fine.
            if error.is::<LostFocus>() {
                return Err(error);
            }
            Ok(Ending::Stuck(error))
        }
        Ok(()) => Ok(Ending::Done),
    }
}

const LOOK_EVERY: Duration = Duration::from_secs(5);
/// How often to make sure that the main view is still showing while holding space.
const CHECK_SPACE_EVERY: Duration = Duration::from_millis(500);
/// Buttons and pins slide back in after a menu closes.
const HUD_RETURNS_MS: u64 = 2000;
/// This many problems within the window end the run. Fewer are just tried again.
const MAX_FAILURES: usize = 8;
const FAILURE_WINDOW: Duration = Duration::from_secs(600);
/// How long to walk back after claiming a crate, because that moves the shop's prompt.
const CLAIM_STEP_MS: u64 = 300;
/// The same for each try after the walk to the shop missed the prompt.
const MISS_STEP_MS: u64 = 500;
/// Walks to the crate shop before giving the other tasks a turn again.
const WALK_TRIES: u32 = 3;
/// Loops in a row that may miss the shop before crates are turned off for the run.
const MISSED_LOOPS: u32 = 6;

struct Bot<'a> {
    config: Config,
    /// `None` without the language pack. It may be installed while the macro runs.
    ocr: Option<Ocr>,
    input: Input<'a>,
    claims: &'a Claims,
    emit: &'a dyn Fn(Event),
    kept: &'a mut Kept,
    /// When to visit the crate shop next. `None` means never.
    next_crates: Option<Instant>,
    crate_route: Option<Route>,
    /// Loops in a row that never reached the crate shop.
    missed_loops: u32,
    /// Last "held back" message, so it is not repeated every few seconds.
    last_hold: Option<Choice>,
    /// Whether the last look found no pins, so that is not repeated either.
    pins_hidden: bool,
    /// Whether the goals were matched to the pins, which happens once per run.
    goals_matched: bool,
    unknown_since: Option<Instant>,
    /// When something went wrong recently, not counting cutscenes and loading screens.
    failures: Vec<Instant>,
    /// Crates bought in this visit. Kept when the visit is interrupted, so that the
    /// limit per visit still holds when it starts again.
    visit_bought: u32,
}

impl Bot<'_> {
    fn log(&self, level: Level, text: impl Into<String>) {
        (self.emit)(Event::Log {
            level,
            text: text.into(),
        });
    }

    /// Only what runs without the language pack may go on if this fails.
    fn ocr(&self) -> Result<Ocr> {
        match &self.ocr {
            Some(ocr) => Ok(ocr.clone()),
            None => Ocr::new(),
        }
    }

    /// What is on screen, if there is an alert to send it with.
    fn alert_picture(&self, alert: Alert) -> Option<Picture> {
        if alert == Alert::Off || !self.config.discord.enabled {
            return None;
        }
        let frame = self.input.window.capture().ok()?;
        Some(Picture(Arc::new(frame.image)))
    }

    fn doing(&mut self, task: Task, activity: &str) {
        self.kept.stats.language_pack_missing = self.ocr.is_none();
        self.kept.stats.task = task;
        self.kept.stats.activity = activity.into();
        self.kept.stats.next_crate_visit = self
            .next_crates
            .map(|t| t.saturating_duration_since(Instant::now()).as_secs_f64());
        (self.emit)(Event::Stats(self.kept.stats.clone()));
    }

    fn look(&self) -> Result<(Frame, Screen)> {
        self.input.look()
    }

    /// Waits without needing Roblox in front, so a notification cannot end the run.
    fn idle(&self, time: Duration) -> Result<()> {
        let end = Instant::now() + time;
        while Instant::now() < end {
            self.input.check_player()?;
            sleep(Duration::from_millis(50));
        }
        Ok(())
    }

    /// Waits for the next look at the pins, and holds space if the player does not mind.
    /// It stays held during that look too, unless there turns out to be something to do.
    fn rest(&self) -> Result<()> {
        let end = Instant::now() + LOOK_EVERY;
        while Instant::now() < end {
            if self.input.may_hold_space() {
                if self.look()?.1 != Screen::World {
                    return Ok(()); // The next turn deals with it.
                }
                self.input.hold_space()?;
            }
            self.idle(CHECK_SPACE_EVERY)?;
        }
        Ok(())
    }

    fn crates_due(&self) -> bool {
        self.ocr.is_some() && self.next_crates.is_some_and(|t| Instant::now() >= t)
    }

    fn save_picture(&self) -> Option<String> {
        pictures::save(&self.input.window.capture().ok()?.image)
    }

    /// Works out what there is to do, before anything touches the game.
    fn prepare(&mut self) -> Result<()> {
        if self.config.crates_enabled {
            match Route::named(&self.config.crate_route) {
                Ok(route) => {
                    self.crate_route = Some(route);
                    self.next_crates = Some(Instant::now());
                }
                Err(error) => self.log(Level::Warning, format!("Crates are off: {error}")),
            }
        }
        // An empty list of upgrades is fine, because the first look at the pins fills it.
        if !self.config.upgrades_enabled && self.next_crates.is_none() {
            bail!("there is nothing to do; switch on upgrades or set up crates first");
        }
        Ok(())
    }

    /// Whether every upgrade is bought or skipped, and crates are off.
    fn is_done(&self) -> bool {
        let goals_left = !self.goals_matched || self.config.goals.iter().any(|g| g.enabled);
        self.next_crates.is_none() && !(self.config.upgrades_enabled && goals_left)
    }

    fn change_goals(&mut self, changes: GoalChanges) {
        if changes != GoalChanges::default() {
            self.config.change_goals(&changes);
            (self.emit)(Event::GoalsChanged(changes));
        }
    }

    /// Adds new pins to the goals, and removes goals that are not pinned anymore.
    fn match_goals(&mut self, pins: &[Pin]) {
        if self.goals_matched || pins.is_empty() {
            return;
        }
        self.goals_matched = true;
        let changes = self.config.goal_changes(pins);
        for (text, names) in [
            ("New in the upgrades", &changes.add),
            ("Not pinned anymore, so removed", &changes.remove),
        ] {
            if !names.is_empty() {
                self.log(Level::Info, format!("{text}: {}", names.join(", ")));
            }
        }
        self.change_goals(changes);
    }

    fn run(&mut self) -> Result<()> {
        self.log(Level::Info, "Started");
        if self.ocr.is_none() {
            self.log(
                Level::Warning,
                "The English (US) language pack is not installed, so the macro cannot read the \
                 game. It only holds space and notices cutscenes. Install the pack with the \
                 button in the app, and the rest starts by itself.",
            );
        }
        loop {
            if self.is_done() {
                if self.missed_loops >= MISSED_LOOPS {
                    bail!("the crate shop could not be reached and nothing else is left to do");
                }
                self.log(Level::Success, "There is nothing left to do");
                return Ok(());
            }
            if let Err(error) = self.turn().or_else(|error| self.recover(error)) {
                if self.input.stop.is_set() || !self.input.is_paused() {
                    return Err(error);
                }
                self.pause()?;
            }
        }
    }

    /// Waits until the player continues. The next turn then starts the task again, because
    /// it is still due.
    fn pause(&mut self) -> Result<()> {
        self.log(Level::Info, "Paused");
        self.doing(Task::Idle, "Paused");
        self.input.wait_while_paused()?;
        self.unknown_since = None;
        self.log(Level::Info, "Continuing");
        Ok(())
    }

    /// Whether the player stopped or paused, so that errors are no reason to try again.
    fn is_halted(&self) -> bool {
        self.input.stop.is_set() || self.input.is_paused()
    }

    /// Whether waiting any longer is worse than opening Roblox again. Without a link that is
    /// not possible, so then it keeps waiting.
    fn is_frozen(&self, error: &anyhow::Error) -> bool {
        error.is::<NeverCameBack>() && !self.config.private_server.is_empty()
    }

    /// Gets ready for another try after something went wrong. Whatever was going on is still
    /// due, so the next turn starts it again. Fails only if trying again makes no sense.
    fn recover(&mut self, mut error: anyhow::Error) -> Result<()> {
        if self.is_halted()
            || error.is::<LostFocus>()
            || !self.input.window.is_open()
            || self.is_frozen(&error)
        {
            return Err(error);
        }
        self.input.release_keys();
        let mut interrupted = error.downcast_ref::<Interrupted>().copied();
        if interrupted.is_none() {
            // The screen can fade or glitch before a cutscene or loading screen shows.
            self.doing(Task::Idle, "Waiting for a screen I know");
            if let Err(cause) = self.wait_out_unknown() {
                interrupted = cause.downcast_ref::<Interrupted>().copied();
            }
        }
        if let Some(reason) = interrupted {
            self.doing(Task::Idle, &format!("Waiting, {reason}"));
            self.log(Level::Info, format!("Waiting, {reason}"));
            match self.input.wait_for_game() {
                Ok(()) => {
                    self.log(Level::Info, "The game is back, trying again");
                    return Ok(());
                }
                Err(timeout) => error = timeout,
            }
        }
        if self.is_halted() || self.is_frozen(&error) {
            return Err(error);
        }

        self.failures.retain(|t| t.elapsed() < FAILURE_WINDOW);
        self.failures.push(Instant::now());
        let count = self.failures.len();
        if count >= MAX_FAILURES {
            return Err(error.context("too many problems in ten minutes, the last one"));
        }
        let mut text = format!("{error}, trying again ({count} of {MAX_FAILURES})");
        if let Some(picture) = self.save_picture() {
            text += &format!(". Picture: {picture}");
        }
        self.log(Level::Warning, text);
        self.input.release();
        self.idle(Duration::from_secs(2))
    }

    /// Gives an unknown screen ten seconds to turn into one I know. A loading screen or
    /// cutscene is an error.
    fn wait_out_unknown(&self) -> Result<()> {
        let end = Instant::now() + Duration::from_secs(10);
        while Instant::now() < end {
            match self.look() {
                Ok((_, Screen::Unknown)) => {}
                Err(error) if !error.is::<Interrupted>() => {} // A failed capture.
                result => return result.map(drop),
            }
            self.idle(Duration::from_millis(200))?;
        }
        Ok(())
    }

    /// Looks at the screen once and does the next thing.
    fn turn(&mut self) -> Result<()> {
        self.input.check_player()?;
        if self.input.window.is_minimized() {
            // The pins cannot be read now, but crates are worth opening the window for.
            if !self.crates_due() {
                self.doing(Task::Idle, "Waiting, Roblox is minimized");
                return self.idle(Duration::from_secs(1));
            }
            self.doing(Task::Crates, "Going back to Roblox for the crates");
            self.input.window.focus()?;
        }
        let (frame, screen) = self.look()?;
        if screen != Screen::Unknown {
            self.unknown_since = None;
        }
        match screen {
            Screen::World => self.act(&frame),
            Screen::UpgradeTree => {
                self.input.window.focus()?;
                self.click_until(Button::TreeExit, Screen::World)
            }
            Screen::CrateShop => {
                self.input.window.focus()?;
                self.click_until(Button::CrateClose, Screen::World)
            }
            Screen::Loading | Screen::Cutscene | Screen::Unknown => {
                self.doing(Task::Idle, "Waiting for a screen I know");
                let since = *self.unknown_since.get_or_insert_with(Instant::now);
                if since.elapsed() > Duration::from_secs(60) {
                    self.unknown_since = None; // The next try gets a full minute again.
                    bail!("the game has shown an unknown screen for a minute");
                }
                self.idle(Duration::from_secs(1))
            }
        }
    }

    /// One decision on the main view.
    fn act(&mut self, frame: &Frame) -> Result<()> {
        if self.ocr.is_none() {
            self.ocr = Ocr::new().ok();
            if self.ocr.is_none() {
                self.doing(Task::Idle, "Only idling, language pack missing");
                return self.rest();
            }
            self.log(
                Level::Success,
                "The language pack is installed now, so everything runs",
            );
        }
        let (money, gems) = hud::wallet(&self.ocr()?, frame)?;
        self.kept.stats.money = money.or(self.kept.stats.money);
        self.kept.stats.gems = gems.or(self.kept.stats.gems);

        let mut activity = "Waiting".to_string();
        if self.config.upgrades_enabled {
            let (pins, points) = self.read_pins()?;
            self.match_goals(&pins);
            match plan::choose_upgrade(&self.config.goals, &pins) {
                Choice::Buy(index) => {
                    return self.buy_upgrade(&pins[index], points[index], pins.len());
                }
                Choice::Nothing => self.last_hold = None,
                hold => self.report_hold(hold),
            }
            if let Some((goal, item)) = plan::first_missing(&self.config.goals, &pins) {
                activity = format!("Waiting for {item} ({goal})");
            }
        }
        if self.crates_due() {
            return self.visit_crates();
        }
        self.doing(Task::Idle, &activity);
        self.rest()
    }

    fn report_hold(&mut self, hold: Choice) {
        if self.last_hold.as_ref() == Some(&hold) {
            return;
        }
        if let Choice::Hold {
            goal,
            item,
            reserved_for,
        } = &hold
        {
            self.log(
                Level::Info,
                format!("{goal} is ready, but its {item} is being kept for {reserved_for}"),
            );
        }
        self.last_hold = Some(hold);
    }

    /// The pins and where to click each one, after making sure they are showing.
    fn read_pins(&mut self) -> Result<(Vec<Pin>, Vec<Point>)> {
        let frame = self.look()?.0;
        let ocr = self.ocr()?;
        let (pins, points): (Vec<_>, Vec<_>) = settled_pins(&mut self.input, &ocr, frame)?
            .into_iter()
            .unzip();
        (self.emit)(Event::Pins(pins.clone()));
        if pins.is_empty() && !self.pins_hidden {
            let picture = self.save_picture().unwrap_or_default();
            self.log(
                Level::Warning,
                format!("Could not read any pinned upgrades. Picture: {picture}"),
            );
        }
        self.pins_hidden = pins.is_empty();
        Ok((pins, points))
    }

    fn buy_upgrade(&mut self, pin: &Pin, point: Point, pins_before: usize) -> Result<()> {
        self.doing(Task::Upgrades, &format!("Buying {}", pin.name));
        self.input.window.focus()?;
        let goal = self.config.goals.iter().find(|g| g.name == pin.name);
        let alert = goal.map_or(Alert::Off, |g| g.bought);
        let mut bought = self.open_pin(point)? && self.click_centered(pin)?;
        // Now, because the tree still shows the upgrade.
        let picture = self.alert_picture(if bought { alert } else { Alert::Off });
        if self.look()?.1 == Screen::UpgradeTree {
            self.click_until(Button::TreeExit, Screen::World)?;
        }
        if !bought && self.look()?.1 == Screen::World {
            // The tree may have shown the purchase in a way I do not know, but the pin
            // disappears either way.
            self.input.park_mouse()?;
            self.input.wait(500)?;
            let (pins, _) = self.read_pins()?;
            bought = pins.len() + 1 == pins_before && pins.iter().all(|p| p.name != pin.name);
        }
        if bought {
            self.kept.stats.upgrades_bought += 1;
            self.log(Level::Success, format!("Bought {}", pin.name));
            (self.emit)(Event::UpgradeBought {
                name: pin.name.clone(),
                alert,
                picture: picture.or_else(|| self.alert_picture(alert)),
            });
            self.change_goals(GoalChanges {
                remove: vec![pin.name.clone()],
                ..GoalChanges::default()
            });
            return Ok(());
        }
        self.log(
            Level::Warning,
            format!("Could not buy {}, skipping it for this run", pin.name),
        );
        for goal in &mut self.config.goals {
            goal.enabled &= goal.name != pin.name;
        }
        Ok(())
    }

    /// Clicks a pin, which opens the upgrade tree with that upgrade in the middle.
    fn open_pin(&self, point: Point) -> Result<bool> {
        for _ in 0..3 {
            self.input.click_at(Screen::World, point)?;
            if self.input.wait_for(Screen::UpgradeTree, 2500).is_ok() {
                self.input.park_mouse()?;
                return Ok(true);
            }
            self.input.check()?;
            if self.look()?.1 != Screen::World {
                break;
            }
        }
        self.log(Level::Warning, "Clicking the pin did not open the tree");
        Ok(false)
    }

    /// Buys the upgrade in the middle of the tree. There is no confirmation: one click
    /// pays, so this only clicks while it can see that it is the right upgrade.
    fn click_centered(&self, pin: &Pin) -> Result<bool> {
        for _ in 0..2 {
            if !self.wait_until_centered(pin)? {
                break;
            }
            self.input.click_at(Screen::UpgradeTree, tree::CENTER)?;
            self.input.park_mouse()?;
            if self.wait_until_owned()? {
                return Ok(true);
            }
        }
        if let Some(picture) = self.save_picture() {
            self.log(Level::Info, format!("Picture of the tree: {picture}"));
        }
        Ok(false)
    }

    /// The tree may still be moving, so the upgrade has to be there twice in a row.
    fn wait_until_centered(&self, pin: &Pin) -> Result<bool> {
        let end = Instant::now() + Duration::from_secs(6);
        let mut seen = false;
        while Instant::now() < end {
            self.input.wait(400)?;
            let now = tree::centered_pin(&self.ocr()?, &self.look()?.0, pin)?;
            if now && seen {
                return Ok(true);
            }
            seen = now;
        }
        Ok(false)
    }

    /// Clicks a button until another screen shows. Roblox sometimes swallows a click, so it
    /// tries again, but only while the button is still there: during an animation neither
    /// screen is recognized, and then waiting is all there is to do.
    fn click_until(&self, button: Button, wanted: Screen) -> Result<()> {
        let end = Instant::now() + Duration::from_secs(15);
        let mut next_click = Instant::now();
        while Instant::now() < end {
            let screen = self.look()?.1;
            if screen == wanted {
                if wanted == Screen::World {
                    self.input.wait(HUD_RETURNS_MS)?;
                }
                return Ok(());
            }
            if screen == button.screen() && Instant::now() >= next_click {
                if let Err(reason) = self.input.click(button) {
                    // Fatal only if stopped or out of focus. Otherwise the screen just changed.
                    self.input.check()?;
                    self.log(Level::Info, format!("Waiting to click: {reason}"));
                }
                next_click = Instant::now() + Duration::from_millis(2500);
            }
            self.input.wait(150)?;
        }
        bail!("clicked {button:?}, but the {wanted:?} screen did not show")
    }

    /// Buying plays an animation of about two seconds.
    fn wait_until_owned(&self) -> Result<bool> {
        let end = Instant::now() + Duration::from_secs(5);
        while Instant::now() < end {
            self.input.wait(200)?;
            let owned = [NodeState::Owned, NodeState::OwnedBiome, NodeState::SubTree];
            if tree::centered(&self.look()?.0).is_some_and(|state| owned.contains(&state)) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn visit_crates(&mut self) -> Result<()> {
        let Some(route) = self.crate_route.clone() else {
            return Ok(());
        };
        self.doing(Task::Crates, "Walking to the crate shop");
        self.input.window.focus()?;
        if !self.walk_to_shop(&route)? {
            self.missed_loops += 1;
            let mut text = format!(
                "Could not reach the crate shop (loop {} of {MISSED_LOOPS})",
                self.missed_loops
            );
            if self.missed_loops >= MISSED_LOOPS {
                self.next_crates = None;
                text += ", so crates are off for this run";
            } else {
                // The visit stays due, so the next loop tries again after the other tasks.
                text += ", trying again in the next loop";
            }
            // The first miss usually shows the problem; more would only push out others.
            if self.missed_loops == 1
                && let Some(picture) = self.save_picture()
            {
                text += &format!(". Picture: {picture}");
            }
            self.log(Level::Warning, text);
            return Ok(());
        }
        self.missed_loops = 0;

        self.doing(Task::Crates, "Checking crates");
        let mut restock = None;
        let mut opening = Vec::new();
        let (mut claimed, mut claim_clicks) = (0, 0);
        let mut bought_before = self.kept.stats.crates_bought;
        let mut tour = Tour::default();
        // Slots with a crate in them, whether it is for sale or already bought.
        let mut filled = BTreeSet::new();
        // What each slot sells, after buying from it.
        let mut stock = BTreeMap::new();
        let mut incomplete = true;
        let mut unread = false;
        while let Some((number, total)) = self.current_page()? {
            if !tour.is_done(number) {
                let page = self.settled_page()?;
                if !matches!(page, CratePage::Locked | CratePage::NotReady) {
                    filled.insert(number);
                }
                match page {
                    CratePage::Offer(mut offer) => {
                        // The page itself may not have been readable a second time.
                        offer.page = Some((number, total));
                        restock = offer.restock_seconds.or(restock);
                        self.kept.stats.gems = offer.gems.or(self.kept.stats.gems);
                        (self.emit)(Event::CrateSeen(offer.clone()));
                        self.tell_in_stock(&offer);
                        let (seconds_left, left) = self.buy_crates(offer)?;
                        opening.extend(seconds_left);
                        if let Some(CrateOffer { name, price, .. }) = left {
                            stock.insert(number, StockedCrate { name, price });
                        }
                    }
                    CratePage::Opening { seconds_left, .. } => opening.extend(seconds_left),
                    CratePage::Ready { name } => {
                        if claim_clicks >= 2 * total {
                            bail!("claiming workers does not seem to work");
                        }
                        claim_clicks += 1;
                        self.claims.begin(&name);
                        if !self.click_claim()? {
                            self.claims.cancel();
                            continue; // Swallowed click: read the page again and retry.
                        }
                        claimed += 1;
                        let first = plan::is_first_crate(&filled, number);
                        filled.remove(&number); // Claiming empties the slot.
                        self.log(
                            Level::Success,
                            format!("Claimed the worker from {name} in slot {number}"),
                        );
                        let bought = self.kept.stats.crates_bought - bought_before;
                        let reentered = self.reenter_shop(bought.max(first.into()));
                        // Only now, because the worker may still show while it tries.
                        self.claims.finish();
                        if !reentered? {
                            // Still due, so the next loop walks back here.
                            self.log(Level::Warning, "Could not re-enter the crate shop");
                            return Ok(());
                        }
                        bought_before = self.kept.stats.crates_bought;
                        tour.shop_reopened();
                        // The slot may offer something new now, so look at it again.
                        continue;
                    }
                    CratePage::Locked => {
                        self.log(
                            Level::Info,
                            format!("Crate {number} is locked, skipping it"),
                        );
                    }
                    CratePage::NotReady => {
                        unread = true;
                        self.log(
                            Level::Warning,
                            format!("Could not read crate {number}, skipping it"),
                        );
                    }
                }
            }
            tour.pass(number);
            if tour.saw_all(total) {
                incomplete = false;
                break;
            }
            match self.turn_page(number)? {
                Some(next) if !tour.ends_at(next) => {}
                Some(_) => {
                    incomplete = false; // All the way around.
                    break;
                }
                None => break,
            }
        }
        for _ in 0..4 {
            if restock.is_some() {
                break;
            }
            restock = hud::restock_seconds(&self.ocr()?, &self.look_at_shop()?)?;
            if restock.is_none() {
                self.input.wait(700)?; // The next second may be easier to read.
            }
        }
        self.click_until(Button::CrateClose, Screen::World)?;

        let bought = std::mem::take(&mut self.visit_bought);
        let wait = plan::next_visit(restock.unwrap_or(plan::RESTOCK), &opening) as u64;
        self.next_crates = Some(Instant::now() + Duration::from_secs(wait));
        let now = SystemTime::now().duration_since(UNIX_EPOCH);
        self.kept.stats.stock = Some(Stock {
            crates: stock.into_values().collect(),
            incomplete: incomplete || unread,
            checked: now.map_or(0, |time| time.as_secs()),
        });
        self.log(
            Level::Info,
            format!(
                "Crate visit done: {} pages, {bought} bought, {claimed} claimed, back in {}m {}s",
                tour.pages(),
                wait / 60,
                wait % 60
            ),
        );
        Ok(())
    }

    /// Claims the worker on this page, which closes the shop. Returns false if the shop
    /// stayed open, because Roblox sometimes swallows a click.
    fn click_claim(&mut self) -> Result<bool> {
        self.input.click(Button::CrateClaim)?;
        for _ in 0..6 {
            self.input.wait(500)?;
            let closed = match self.look() {
                Ok((_, Screen::CrateShop)) => continue,
                Ok(_) => self.input.wait_for(Screen::World, 20_000),
                Err(error) => Err(error),
            };
            return match closed {
                // The claim itself may play as a cutscene. The player stays at the shop.
                Err(e) if e.downcast_ref() == Some(&Interrupted(Screen::Cutscene)) => {
                    self.input.wait_for_game()?;
                    Ok(true)
                }
                result => result.map(|()| true),
            };
        }
        Ok(false)
    }

    /// Opens the shop again after a claim. The character is still standing in front of it,
    /// but the prompt moves back when the first crate in the row is gone, and with every
    /// crate bought since the shop was opened.
    fn reenter_shop(&mut self, steps: u32) -> Result<bool> {
        // E does nothing until the claim animation is really over.
        for attempt in 0..steps + 5 {
            self.input.wait(700)?;
            let step_ms = plan::steps_back(attempt, steps).then_some(CLAIM_STEP_MS);
            if self.press_e(step_ms)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Tries to open the shop from here, or after walking back for `step_ms`.
    fn press_e(&mut self, step_ms: Option<u64>) -> Result<bool> {
        if let Some(ms) = step_ms {
            self.input.hold(Key::S, ms)?;
            self.input.wait(300)?; // The prompt needs a moment to show up.
        }
        self.input.tap(Key::E)?;
        let opened = self.input.wait_for(Screen::CrateShop, 2500).is_ok();
        self.input.check()?;
        Ok(opened)
    }

    /// The spawn point varies, so a miss now and then is normal.
    fn walk_to_shop(&mut self, route: &Route) -> Result<bool> {
        for attempt in 1..=WALK_TRIES {
            self.input.release(); // Shift lock must be off at the start.
            let arrived = route
                .play(&mut self.input)
                .and_then(|()| self.input.wait_for(Screen::CrateShop, 4000));
            let Err(reason) = arrived else {
                self.input.wait(500)?;
                return Ok(true);
            };
            // Stopping, losing focus, cutscenes and loading screens are not misses.
            self.input.check()?;
            self.wait_out_unknown()?;
            self.input.release();
            // The route ends at a fixed spot, but crates in the shop move the prompt back.
            for _ in 0..3 {
                if self.look()?.1 != Screen::World {
                    break;
                }
                if self.press_e(Some(MISS_STEP_MS))? {
                    self.input.wait(500)?;
                    return Ok(true);
                }
            }
            self.log(
                Level::Warning,
                format!("Missed the crate shop (try {attempt} of {WALK_TRIES}): {reason}"),
            );
            // Some other menu is open. The main loop knows how to deal with that.
            if self.look()?.1 != Screen::World {
                break;
            }
        }
        Ok(false)
    }

    fn look_at_shop(&self) -> Result<Frame> {
        let (frame, screen) = self.look()?;
        if screen != Screen::CrateShop {
            // One odd frame is not proof, so give it a moment.
            self.input.wait_for(Screen::CrateShop, 3000)?;
            return Ok(self.look()?.0);
        }
        Ok(frame)
    }

    fn current_page(&self) -> Result<Option<(u32, u32)>> {
        for _ in 0..10 {
            let page = hud::page_number(&self.ocr()?, &self.look_at_shop()?)?;
            if page.is_some() {
                return Ok(page);
            }
            self.input.wait(200)?;
        }
        self.log(Level::Warning, "Could not read the page number");
        Ok(None)
    }

    /// Reads the page once its panels have stopped moving: two equal readings in a row.
    fn settled_page(&self) -> Result<CratePage> {
        let end = Instant::now() + Duration::from_secs(5);
        let mut last = CratePage::NotReady;
        while Instant::now() < end {
            let page = hud::crate_page(&self.ocr()?, &self.look_at_shop()?)?;
            let same = match (&page, &last) {
                // The timer and gems may tick between the two readings.
                (CratePage::Offer(a), CratePage::Offer(b)) => {
                    (&a.name, a.price, a.buyable) == (&b.name, b.price, b.buyable)
                }
                (CratePage::Opening { name: a, .. }, CratePage::Opening { name: b, .. })
                | (CratePage::Ready { name: a }, CratePage::Ready { name: b }) => a == b,
                (CratePage::Locked, CratePage::Locked) => true,
                _ => false,
            };
            if same {
                return Ok(page);
            }
            last = page;
            self.input.wait(200)?;
        }
        Ok(CratePage::NotReady)
    }

    /// Goes to the next page, which can have any number because the shop skips empty slots.
    /// Returns `None` if the shop stays on this one.
    fn turn_page(&self, from: u32) -> Result<Option<u32>> {
        // Roblox sometimes swallows a click, so try again if nothing happened.
        for _ in 0..3 {
            self.input.click(Button::CrateNext)?;
            let mut last = None;
            for _ in 0..8 {
                self.input.wait(250)?;
                let page = hud::page_number(&self.ocr()?, &self.look_at_shop()?)?;
                let page = page.map(|(number, _)| number).filter(|&n| n != from);
                // One misread number could end the visit too early.
                if page.is_some() && page == last {
                    return Ok(page);
                }
                last = page;
            }
        }
        self.log(Level::Warning, "The shop did not turn the page");
        Ok(None)
    }

    /// Sends the alert for a crate that the shop sells, unless it was already sent since
    /// the last restock. The page has to be on screen.
    fn tell_in_stock(&mut self, offer: &CrateOffer) {
        let rule = self.config.crates.iter().find(|c| c.name == offer.name);
        let alert = rule.map_or(Alert::Off, |rule| rule.in_stock);
        if alert == Alert::Off {
            return;
        }
        let now = Instant::now();
        let told = self.kept.in_stock_until.get(&offer.name);
        if told.is_some_and(|until| now < *until) {
            return;
        }
        let restock = offer.restock_seconds.unwrap_or(plan::RESTOCK);
        let until = now + Duration::from_secs(restock.into());
        self.kept.in_stock_until.insert(offer.name.clone(), until);
        self.log(Level::Info, format!("{} is in stock", offer.name));
        (self.emit)(Event::CrateInStock {
            name: offer.name.clone(),
            price: offer.price,
            alert,
            picture: self.alert_picture(alert),
        });
    }

    /// Buys from this page as long as the rules allow. Returns the opening time of the
    /// crate that is now in the slot, if any, and what the slot still sells.
    fn buy_crates(&mut self, mut offer: CrateOffer) -> Result<(Option<u32>, Option<CrateOffer>)> {
        while plan::should_buy_crate(&self.config, &offer, self.visit_bought) {
            self.input.click(Button::CrateBuy)?;
            // Counts even if unconfirmed, so the visit limit always holds.
            self.visit_bought += 1;
            self.input.wait(800)?;
            let after = self.settled_page()?;
            let paid = match &after {
                CratePage::Opening { .. } | CratePage::Ready { .. } => true,
                CratePage::Offer(new) => {
                    matches!((offer.gems, new.gems), (Some(a), Some(b)) if b < a)
                }
                CratePage::Locked | CratePage::NotReady => false,
            };
            if !paid {
                self.log(
                    Level::Warning,
                    format!("Could not confirm buying {}, moving on", offer.name),
                );
                return Ok((None, Some(offer)));
            }
            self.kept.stats.crates_bought += 1;
            self.log(Level::Success, format!("Bought {}", offer.name));
            let rule = self.config.crates.iter().find(|c| c.name == offer.name);
            let alert = rule.map_or(Alert::Off, |rule| rule.bought);
            (self.emit)(Event::CrateBought {
                name: offer.name.clone(),
                alert,
                picture: self.alert_picture(alert),
            });
            match after {
                CratePage::Offer(new) => {
                    self.kept.stats.gems = new.gems.or(self.kept.stats.gems);
                    self.doing(Task::Crates, "Checking crates");
                    offer = new;
                }
                CratePage::Opening { seconds_left, .. } => {
                    self.kept.stats.gems = hud::shop_gems(&self.ocr()?, &self.look_at_shop()?)?
                        .or(self.kept.stats.gems);
                    self.doing(Task::Crates, "Checking crates");
                    return Ok((seconds_left, None));
                }
                _ => return Ok((None, None)),
            }
        }
        Ok((None, Some(offer)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opens_roblox_only_a_few_times_an_hour() {
        let start = Instant::now();
        let minute = Duration::from_secs(60);
        let mut openings = Openings::default();
        for n in 0..MAX_OPENINGS as u32 {
            assert!(openings.may_open(start + minute * n));
            openings.add(start + minute * n);
        }
        assert!(!openings.may_open(start + minute * 59));
        // The first one was more than an hour ago now.
        assert!(openings.may_open(start + minute * 60));
        openings.add(start + minute * 60);
        assert!(!openings.may_open(start + minute * 60));
    }
}
