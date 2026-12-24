//! Watches the game for things worth telling the player about: cutscenes, biomes, and what
//! comes out of a crate. It only looks and never touches the game, and it runs on its own thread
//! so that it misses nothing while the macro is busy walking or clicking.

use crate::banner::{self, Worker, with_commas};
use crate::bot::{Event, Level};
use crate::frame::{Frame, region};
use crate::ocr::Ocr;
use crate::screen::{self, Screen};
use crate::window::GameWindow;
use anyhow::Result;
use image::RgbImage;
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::sleep;
use std::time::{Duration, Instant};

/// How often to look for black bars, and for the text while they show.
const LOOK_EVERY: Duration = Duration::from_secs(1);
/// The worker from a crate only shows for a moment.
const CLAIM_LOOK_EVERY: Duration = Duration::from_millis(250);
/// The text can outlast the black bars.
const TEXT_OUTLASTS_BARS: Duration = Duration::from_secs(6);
/// Without the text for this long, no better reading of it will come.
const TEXT_IS_GONE: Duration = Duration::from_secs(3);
/// A claim that is not over by now went wrong.
const CLAIM_TAKES: Duration = Duration::from_secs(45);
/// A loading screen that was not seen for this long is over.
const LOADING_IS_OVER: Duration = Duration::from_secs(3);

/// A screenshot that is cheap to pass around.
#[derive(Clone, PartialEq)]
pub struct Picture(pub Arc<RgbImage>);

impl fmt::Debug for Picture {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "Picture({}x{})", self.0.width(), self.0.height())
    }
}

/// How the macro tells the watcher that it is claiming a worker.
#[derive(Default)]
pub struct Claims(Mutex<Option<Claim>>);

struct Claim {
    crate_name: String,
    since: Instant,
    over: bool,
}

impl Claims {
    fn lock(&self) -> MutexGuard<'_, Option<Claim>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Call right before the click, so that nothing is missed.
    pub fn begin(&self, crate_name: &str) {
        *self.lock() = Some(Claim {
            crate_name: crate_name.into(),
            since: Instant::now(),
            over: false,
        });
    }

    /// The click did nothing.
    pub fn cancel(&self) {
        *self.lock() = None;
    }

    /// The worker was claimed, and its animation is over.
    pub fn finish(&self) {
        if let Some(claim) = &mut *self.lock() {
            claim.over = true;
        }
    }

    fn is_active(&self) -> bool {
        self.lock().is_some()
    }
}

struct Cutscene {
    last_bars: Instant,
    /// Looks that showed bars around a scene, and not just a black screen.
    scenes: u32,
    during_claim: bool,
    last_text: Option<Instant>,
    blocks: Vec<String>,
    rarities: Vec<u64>,
    /// The clearest picture so far, and how much of the text could be read in it.
    picture: Option<(usize, Picture)>,
    /// What was already reported, because the text stays for a while after that.
    told: Option<(Option<String>, Option<u64>)>,
}

impl Cutscene {
    fn new(now: Instant) -> Self {
        Self {
            last_bars: now,
            scenes: 0,
            during_claim: false,
            last_text: None,
            blocks: Vec::new(),
            rarities: Vec::new(),
            picture: None,
            told: None,
        }
    }

    fn tell(&mut self) -> Event {
        let block = most_common(&self.blocks).map(|(block, _)| block);
        let rarity = most_common(&self.rarities).map(|(rarity, _)| rarity);
        self.told = Some((block.clone(), rarity));
        self.blocks.clear();
        self.rarities.clear();
        Event::Cutscene {
            block,
            rarity,
            picture: self.picture.take().map(|(_, picture)| picture),
        }
    }
}

impl Loading {
    fn tell_at_end(self) -> Option<Event> {
        if self.told {
            return None;
        }
        Some(match most_common(&self.names) {
            Some((name, _)) => Event::Biome { name },
            None => Event::Log {
                level: Level::Info,
                text: "Could not read which biome loaded".into(),
            },
        })
    }
}

/// The most common value and how often it is there. The latest one wins a tie.
fn most_common<T: Clone + PartialEq>(values: &[T]) -> Option<(T, usize)> {
    let count = |v: &T| values.iter().filter(|other| *other == v).count();
    values
        .iter()
        .map(|v| (v.clone(), count(v)))
        .max_by_key(|(_, n)| *n)
}

/// One loading screen.
struct Loading {
    last_seen: Instant,
    names: Vec<String>,
    told: bool,
}

pub struct Watcher<'a> {
    /// `None` without the language pack. Cutscenes are then noticed by their bars alone.
    ocr: Option<Ocr>,
    claims: &'a Claims,
    cutscene: Option<Cutscene>,
    loading: Option<Loading>,
    /// The last reading of a worker. The text moves at first, so it takes two equal ones.
    worker: Option<(Worker, Picture)>,
}

impl<'a> Watcher<'a> {
    pub fn new(claims: &'a Claims, ocr: Option<Ocr>) -> Self {
        Self {
            ocr,
            claims,
            cutscene: None,
            loading: None,
            worker: None,
        }
    }

    /// Takes in one picture of the game. Returns what is certain now.
    pub fn see(&mut self, frame: Frame, now: Instant) -> Result<Vec<Event>> {
        let screen = screen::detect(&frame);
        let picture = Picture(Arc::new(frame.image.clone()));
        let mut events = Vec::new();
        events.extend(self.see_worker(&frame, screen, &picture, now)?);
        events.extend(self.see_cutscene(&frame, screen, &picture, now)?);
        events.extend(self.see_loading(&frame, screen, now)?);
        Ok(events)
    }

    /// Reports each loading screen once: after reading the same name twice, or else when it
    /// is over.
    fn see_loading(
        &mut self,
        frame: &Frame,
        screen: Screen,
        now: Instant,
    ) -> Result<Option<Event>> {
        // Without the language pack there is no name to report.
        let Some(ocr) = &self.ocr else {
            return Ok(None);
        };
        if screen != Screen::Loading {
            let over = self.loading.as_ref().is_some_and(|loading| {
                now.saturating_duration_since(loading.last_seen) > LOADING_IS_OVER
            });
            let ended = if over { self.loading.take() } else { None };
            return Ok(ended.and_then(Loading::tell_at_end));
        }
        let loading = self.loading.get_or_insert_with(|| Loading {
            last_seen: now,
            names: Vec::new(),
            told: false,
        });
        loading.last_seen = now;
        if loading.told {
            return Ok(None);
        }
        loading.names.extend(banner::biome(ocr, frame)?);
        let certain = most_common(&loading.names).filter(|(_, count)| *count >= 2);
        loading.told = certain.is_some();
        Ok(certain.map(|(name, _)| Event::Biome { name }))
    }

    fn see_worker(
        &mut self,
        frame: &Frame,
        screen: Screen,
        picture: &Picture,
        now: Instant,
    ) -> Result<Option<Event>> {
        if !self.claims.is_active() {
            self.worker = None;
            return Ok(None);
        }
        let mut certain = false;
        if !matches!(screen, Screen::CrateShop | Screen::UpgradeTree)
            && let Some(ocr) = &self.ocr
            && let Some(worker) = banner::worker(ocr, frame)?
        {
            certain = self
                .worker
                .as_ref()
                .is_some_and(|(last, _)| *last == worker);
            self.worker = Some((worker, picture.clone()));
        }

        let mut current = self.claims.lock();
        let Some(claim) = &*current else {
            return Ok(None); // Cancelled in the meantime.
        };
        let expired = now.saturating_duration_since(claim.since) > CLAIM_TAKES;
        if !certain && !claim.over && !expired {
            return Ok(None);
        }
        let (worker, picture) = self.worker.take().unzip();
        // Without any of these, it is not even known whether a worker was claimed.
        let event = (claim.over || worker.is_some()).then(|| Event::Unboxed {
            crate_name: claim.crate_name.clone(),
            worker,
            picture,
        });
        *current = None;
        Ok(event)
    }

    fn see_cutscene(
        &mut self,
        frame: &Frame,
        screen: Screen,
        picture: &Picture,
        now: Instant,
    ) -> Result<Option<Event>> {
        let bars = screen == Screen::Cutscene;
        if self.cutscene.is_none() && !bars {
            return Ok(None);
        }
        let during_claim = self.claims.is_active();
        let scene = self.cutscene.get_or_insert_with(|| Cutscene::new(now));
        scene.during_claim |= during_claim;
        if bars {
            scene.last_bars = now;
            let middle = region(100.0, 200.0, 1900.0, 860.0);
            let black = frame.fraction(middle, |c| c.iter().all(|&c| c < 16));
            scene.scenes += u32::from(black < 0.98);
            // Without the text, nothing tells which picture is the best one. The latest one
            // that is not fading out comes close.
            if self.ocr.is_none() && black < 0.98 && (black < 0.5 || scene.picture.is_none()) {
                scene.picture = Some((0, picture.clone()));
            }
        }

        if let Some(ocr) = &self.ocr
            && let Some(text) = banner::banner(ocr, frame)?
        {
            let another = match (&scene.told, &text.block, text.rarity) {
                (None, ..) => false,
                // Both have to differ, so that one misread letter is not a new block.
                (Some((block, rarity)), Some(new_block), Some(new_rarity)) => {
                    block.as_ref() != Some(new_block) && *rarity != Some(new_rarity)
                }
                _ => false,
            };
            if another {
                scene.told = None;
            }
            if scene.told.is_none() {
                scene.last_text = Some(now);
                let clarity =
                    usize::from(text.block.is_some()) + usize::from(text.rarity.is_some());
                if scene
                    .picture
                    .as_ref()
                    .is_none_or(|(best, _)| clarity > *best)
                {
                    scene.picture = Some((clarity, picture.clone()));
                }
                scene.blocks.extend(text.block);
                scene.rarities.extend(text.rarity);
                let twice = |n: Option<usize>| n.is_some_and(|n| n >= 2);
                if twice(most_common(&scene.blocks).map(|(_, n)| n))
                    && twice(most_common(&scene.rarities).map(|(_, n)| n))
                {
                    return Ok(Some(scene.tell()));
                }
            }
        }

        let since = |time: Instant| now.saturating_duration_since(time);
        let over = !bars && since(scene.last_bars) > TEXT_OUTLASTS_BARS;
        let gone = scene
            .last_text
            .is_some_and(|time| since(time) > TEXT_IS_GONE);
        let has_text = scene.last_text.is_some();
        // Black screens also show for a moment without a cutscene, and claiming a worker
        // looks like one too, so without any text it takes more to be sure.
        let sure = has_text || (scene.scenes >= 2 && !scene.during_claim);
        let event = (scene.told.is_none() && ((over && sure) || gone)).then(|| scene.tell());
        if over {
            self.cutscene = None;
        }
        Ok(event)
    }

    /// Reports what was seen but not certain yet, because the run is ending.
    pub fn finish(&mut self) -> Vec<Event> {
        let mut events = Vec::new();
        if let (Some(claim), Some((worker, picture))) =
            (self.claims.lock().take(), self.worker.take())
        {
            events.push(Event::Unboxed {
                crate_name: claim.crate_name,
                worker: Some(worker),
                picture: Some(picture),
            });
        }
        events.extend(self.loading.take().and_then(Loading::tell_at_end));
        if let Some(mut scene) = self.cutscene.take()
            && scene.told.is_none()
            && scene.last_text.is_some()
        {
            events.push(scene.tell());
        }
        events
    }
}

/// The line for the log, for the events that come from here.
fn describe(event: &Event) -> Option<(Level, String)> {
    match event {
        Event::Cutscene { block, rarity, .. } => {
            let block = block.as_deref().unwrap_or("a block I could not read");
            let text = match rarity {
                Some(rarity) => format!("Cutscene: {block} (1 in {})", with_commas(*rarity)),
                None => format!("Cutscene: {block}"),
            };
            Some((Level::Success, text))
        }
        Event::Biome { name } => Some((Level::Info, format!("Biome: {name}"))),
        Event::Unboxed {
            crate_name, worker, ..
        } => Some(match worker {
            Some(worker) => (
                Level::Success,
                format!("Unboxed {worker} from {crate_name}"),
            ),
            None => (
                Level::Warning,
                format!("Could not see which worker came out of {crate_name}"),
            ),
        }),
        _ => None,
    }
}

/// Watches until `done` is set.
pub fn run(window: GameWindow, claims: &Claims, done: &AtomicBool, emit: &(dyn Fn(Event) + Sync)) {
    let tell = |events: Vec<Event>| {
        for event in events {
            if let Some((level, text)) = describe(&event) {
                emit(Event::Log { level, text });
            }
            emit(event);
        }
    };
    let mut watcher = Watcher::new(claims, Ocr::new().ok());
    let mut last_look: Option<Instant> = None;
    while !done.load(Ordering::SeqCst) {
        let every = if claims.is_active() {
            CLAIM_LOOK_EVERY
        } else {
            LOOK_EVERY
        };
        if last_look.is_some_and(|time| time.elapsed() < every) {
            sleep(Duration::from_millis(50));
            continue;
        }
        let now = Instant::now();
        last_look = Some(now);
        if watcher.ocr.is_none() {
            // It may have been installed in the meantime.
            watcher.ocr = Ocr::new().ok();
        }
        // Fails while the window is minimized. There is nothing to see then.
        if let Ok(events) = window.capture().and_then(|frame| watcher.see(frame, now)) {
            tell(events);
        }
    }
    tell(watcher.finish());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_most_common_value() {
        assert_eq!(most_common(&[1, 2, 2, 3]), Some((2, 2)));
        assert_eq!(most_common(&["a", "b"]), Some(("b", 1)));
        assert_eq!(most_common::<u8>(&[]), None);
    }
}
