//! What the macro did in the last sessions, for the statistics in the app. Saved as
//! `history.json`. A session is everything between pressing Start and stopping.

use crate::bot::Event;
use crate::config::write_json;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::time::{Duration, Instant};

const SESSIONS: usize = 20;
const CUTSCENES: usize = 10;
/// A session that ends sooner and did nothing is forgotten when the next one starts.
const SHORTEST: u64 = 60;
const DEFAULT_RESTOCK: u32 = 600;

/// All times are in Unix time.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct History {
    /// The latest one is the last.
    pub sessions: Vec<Session>,
    /// The latest ones of all sessions. The very latest one is the last.
    pub cutscenes: Vec<Cutscene>,
    /// What was already counted since the shop restocked.
    shop_slots: Vec<ShopSlot>,
}

/// One slot of the shop. Several slots can have the same crate.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct ShopSlot {
    number: Option<u32>,
    name: String,
    /// When the shop restocks, so the same crate in this slot is a new one.
    until: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Session {
    pub started: u64,
    /// How long it ran, without the pauses.
    pub seconds: u64,
    pub upgrades: Vec<Tally>,
    pub crates: Vec<Tally>,
    pub biomes: Vec<Tally>,
    /// Crates that the shop had for sale. Every slot counts, once for each restock.
    pub in_shop: Vec<Tally>,
    pub cutscenes: u32,
}

/// How often something happened, and when it did for the last time.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Tally {
    pub name: String,
    pub count: u32,
    pub last: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Cutscene {
    /// `None` if it could not be read, just like the rarity.
    pub block: Option<String>,
    pub rarity: Option<u64>,
    pub time: u64,
}

fn count(tallies: &mut Vec<Tally>, name: &str, now: u64) {
    match tallies.iter_mut().find(|t| t.name == name) {
        Some(tally) => {
            tally.count += 1;
            tally.last = now;
        }
        None => tallies.push(Tally {
            name: name.into(),
            count: 1,
            last: now,
        }),
    }
}

fn keep_last<T>(list: &mut Vec<T>, kept: usize) {
    list.drain(..list.len().saturating_sub(kept));
}

impl Session {
    fn is_worth_keeping(&self) -> bool {
        let nothing = Self {
            started: self.started,
            seconds: self.seconds,
            ..Self::default()
        };
        self.seconds >= SHORTEST || *self != nothing
    }
}

impl History {
    /// A missing file is an empty history.
    pub fn load(path: &Path) -> Result<Self> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let text = std::fs::read_to_string(path)?;
        serde_json::from_str(&text).with_context(|| format!("{} is damaged", path.display()))
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        write_json(path, self)
    }

    /// Starts a new session. Everything recorded after this belongs to it.
    pub fn begin(&mut self, now: u64) {
        self.sessions.retain(Session::is_worth_keeping);
        self.sessions.push(Session {
            started: now,
            ..Session::default()
        });
        keep_last(&mut self.sessions, SESSIONS);
    }

    pub fn set_runtime(&mut self, runtime: Duration) {
        if let Some(session) = self.sessions.last_mut() {
            session.seconds = runtime.as_secs();
        }
    }

    /// Returns whether the event was something to remember.
    pub fn record(&mut self, event: &Event, now: u64) -> bool {
        let Some(session) = self.sessions.last_mut() else {
            return false;
        };
        match event {
            Event::UpgradeBought { name, .. } => count(&mut session.upgrades, name, now),
            Event::CrateBought { name, .. } => count(&mut session.crates, name, now),
            Event::Biome { name } => count(&mut session.biomes, name, now),
            Event::CrateSeen(offer) if !offer.name.is_empty() => {
                self.shop_slots.retain(|slot| slot.until > now);
                let number = offer.page.map(|(number, _)| number);
                let mut slots = self.shop_slots.iter();
                if slots.any(|slot| slot.number == number && slot.name == offer.name) {
                    return false;
                }
                let restock = offer.restock_seconds.unwrap_or(DEFAULT_RESTOCK);
                self.shop_slots.push(ShopSlot {
                    number,
                    name: offer.name.clone(),
                    until: now + u64::from(restock),
                });
                count(&mut session.in_shop, &offer.name, now);
            }
            Event::Cutscene { block, rarity, .. } => {
                session.cutscenes += 1;
                self.cutscenes.push(Cutscene {
                    block: block.clone(),
                    rarity: *rarity,
                    time: now,
                });
                keep_last(&mut self.cutscenes, CUTSCENES);
            }
            _ => return false,
        }
        true
    }
}

/// Measures how long a session ran, without the pauses.
pub struct Clock {
    total: Duration,
    last: Instant,
    paused: bool,
}

impl Clock {
    pub fn start(now: Instant) -> Self {
        Self {
            total: Duration::ZERO,
            last: now,
            paused: false,
        }
    }

    /// Call this often, and right after a pause begins and ends.
    pub fn tick(&mut self, now: Instant, paused: bool) -> Duration {
        if !self.paused {
            self.total += now.saturating_duration_since(self.last);
        }
        self.last = now;
        self.paused = paused;
        self.total
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Alert;
    use crate::hud::CrateOffer;

    fn bought(name: &str) -> Event {
        Event::CrateBought {
            name: name.into(),
            alert: Alert::Off,
            picture: None,
        }
    }

    fn seen(slot: u32, name: &str, restock_seconds: Option<u32>) -> Event {
        Event::CrateSeen(CrateOffer {
            name: name.into(),
            price: None,
            open_seconds: None,
            buyable: true,
            page: Some((slot, 6)),
            restock_seconds,
            gems: None,
        })
    }

    fn cutscene(rarity: u64) -> Event {
        Event::Cutscene {
            block: None,
            rarity: Some(rarity),
            picture: None,
        }
    }

    fn tally(name: &str, count: u32, last: u64) -> Tally {
        let name = name.into();
        Tally { name, count, last }
    }

    #[test]
    fn counts_what_happens_in_each_session() {
        let mut history = History::default();
        assert!(!history.record(&bought("Rare Crate"), 1), "no session yet");
        history.begin(100);
        for (event, time) in [
            (bought("Rare Crate"), 101),
            (bought("Epic Crate"), 102),
            (bought("Rare Crate"), 103),
        ] {
            assert!(history.record(&event, time));
        }
        let name = "Overworld".to_string();
        assert!(history.record(&Event::Biome { name }, 104));
        assert!(!history.record(&Event::Pins(Vec::new()), 105));
        history.begin(200);
        history.record(&bought("Rare Crate"), 201);

        let [first, second] = &history.sessions[..] else {
            panic!("{history:?}");
        };
        let expected = [tally("Rare Crate", 2, 103), tally("Epic Crate", 1, 102)];
        assert_eq!(first.crates, expected);
        assert_eq!(first.biomes, [tally("Overworld", 1, 104)]);
        assert_eq!(second.crates, [tally("Rare Crate", 1, 201)]);
    }

    #[test]
    fn counts_every_slot_of_the_shop_once_per_restock() {
        let mut history = History::default();
        history.begin(1000);
        for slot in 1..=3 {
            assert!(history.record(&seen(slot, "Rare Crate", Some(300)), 1000));
        }
        assert_eq!(history.sessions[0].in_shop, [tally("Rare Crate", 3, 1000)]);
        assert!(!history.record(&seen(1, "Rare Crate", Some(200)), 1100));
        assert!(!history.record(&seen(4, "", Some(200)), 1100), "unreadable");
        // Stopping and starting does not restock the shop.
        history.begin(1200);
        assert!(!history.record(&seen(3, "Rare Crate", Some(100)), 1200));
        assert!(history.record(&seen(4, "Epic Crate", None), 1200));
        assert!(history.record(&seen(1, "Rare Crate", None), 1300));
        assert_eq!(history.sessions[1].in_shop[1], tally("Rare Crate", 1, 1300));
    }

    #[test]
    fn forgets_what_is_old_or_empty() {
        let mut history = History::default();
        history.begin(1); // Failed right away, so the next one replaces it.
        for i in 0..30 {
            history.begin(100 + i);
            history.record(&cutscene(i), 100 + i);
        }
        assert_eq!(history.sessions.len(), SESSIONS);
        assert_eq!(history.sessions[0].started, 110);
        assert_eq!(history.cutscenes.len(), CUTSCENES);
        assert_eq!(history.cutscenes[9].rarity, Some(29));

        history.begin(200);
        history.set_runtime(Duration::from_secs(SHORTEST));
        history.begin(300);
        history.begin(400);
        let started: Vec<_> = history.sessions.iter().map(|s| s.started).collect();
        assert_eq!(started[17..], [129, 200, 400]);
    }

    #[test]
    fn the_clock_leaves_out_pauses() {
        let start = Instant::now();
        let at = |seconds| start + Duration::from_secs(seconds);
        let mut clock = Clock::start(start);
        assert_eq!(clock.tick(at(10), false).as_secs(), 10);
        assert_eq!(clock.tick(at(12), true).as_secs(), 12);
        assert_eq!(clock.tick(at(50), true).as_secs(), 12);
        assert_eq!(clock.tick(at(100), false).as_secs(), 12);
        assert_eq!(clock.tick(at(103), false).as_secs(), 15);
    }

    #[test]
    fn saves_and_loads() {
        let folder = std::env::temp_dir().join(format!("rust-mayhem-past-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let file = folder.join("history.json");
        assert_eq!(History::load(&file).unwrap(), History::default());
        let mut history = History::default();
        history.begin(100);
        history.record(&cutscene(1000), 101);
        history.record(&seen(1, "Rare Crate", None), 102);
        history.save(&file).unwrap();
        assert_eq!(History::load(&file).unwrap(), history);
        std::fs::write(&file, "{ damaged").unwrap();
        assert!(History::load(&file).is_err());
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
