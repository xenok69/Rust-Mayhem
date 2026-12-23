//! Walking routes: recorded once from real key presses, then replayed.
//!
//! A route only works from the spawn point with the same camera, so both
//! recording and replaying start with a character reset and a fixed zoom.

use crate::input::{Input, Key, finish_key_down};
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Step {
    /// Milliseconds since the first key press.
    pub at_ms: u64,
    pub key: Key,
    pub down: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Route {
    pub respawn_ms: u64,
    pub steps: Vec<Step>,
}

/// Zooming all the way in and then out a little always ends at the same distance.
const ZOOM_IN_MS: u64 = 4000;
const ZOOM_OUT_MS: u64 = 250;

fn go_to_start(input: &mut Input, respawn_ms: u64) -> Result<()> {
    input.reset_character(respawn_ms)?;
    input.hold(Key::I, ZOOM_IN_MS)?;
    input.wait(150)?;
    input.hold(Key::O, ZOOM_OUT_MS)?;
    input.wait(300)
}

/// The walk to the crate shop that comes with the program, for players who recorded none.
const BUILT_IN: (&str, &str) = ("crates", include_str!("../routes/crates.json"));

/// Whether there is a route with this name, recorded or built in.
pub fn exists(name: &str) -> bool {
    name == BUILT_IN.0 || path(name).is_ok_and(|path| path.is_file())
}

pub fn path(name: &str) -> Result<PathBuf> {
    let valid = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
    if name.is_empty() || !name.chars().all(valid) {
        bail!("a route name may only contain letters, digits, - and _");
    }
    Ok(Path::new("routes").join(format!("{name}.json")))
}

impl Route {
    pub fn load(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("no route at {}", path.display()))?;
        Self::parse(&text)
    }

    /// The recorded route with this name if there is one, else the built-in one.
    pub fn named(name: &str) -> Result<Self> {
        let path = path(name)?;
        if name == BUILT_IN.0 && !path.exists() {
            return Self::parse(BUILT_IN.1);
        }
        Self::load(&path)
    }

    fn parse(text: &str) -> Result<Self> {
        let route: Self = serde_json::from_str(text)?;
        route.validate()?;
        Ok(route)
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder)?;
        }
        std::fs::write(path, serde_json::to_string_pretty(self)?)?;
        Ok(())
    }

    /// Route files may be edited by hand, so check them before moving.
    fn validate(&self) -> Result<()> {
        if !self.steps.is_sorted_by_key(|s| s.at_ms) {
            bail!("the route's steps are not in time order");
        }
        if let Some(step) = self.steps.iter().find(|s| !Key::WALKING.contains(&s.key)) {
            bail!("{:?} is not allowed in a route", step.key);
        }
        let ctrl_presses = self.steps.iter().filter(|s| s.key == Key::Ctrl && s.down);
        if ctrl_presses.count() % 2 != 0 {
            bail!("the route presses Ctrl an odd number of times, which leaves shift lock on");
        }
        Ok(())
    }

    pub fn record(input: &mut Input, respawn_ms: u64) -> Result<Self> {
        go_to_start(input, respawn_ms)?;
        println!("Walk now. Don't touch the camera. Press F9 when you have arrived.");
        let mut steps: Vec<Step> = Vec::new();
        let mut held: Vec<Key> = Vec::new();
        let mut start: Option<Instant> = None;
        while !finish_key_down() {
            for key in Key::WALKING {
                let down = key.is_down();
                if down == held.contains(&key) {
                    continue;
                }
                let start = *start.get_or_insert_with(Instant::now);
                let at_ms = start.elapsed().as_millis() as u64;
                steps.push(Step { at_ms, key, down });
                if down {
                    held.push(key);
                } else {
                    held.retain(|k| *k != key);
                }
            }
            input.wait(1)?;
        }
        let Some(start) = start else {
            bail!("no walking keys were pressed");
        };
        let at_ms = start.elapsed().as_millis() as u64;
        steps.extend(held.into_iter().map(|key| Step {
            at_ms,
            key,
            down: false,
        }));
        Ok(Self { respawn_ms, steps })
    }

    pub fn play(&self, input: &mut Input) -> Result<()> {
        go_to_start(input, self.respawn_ms)?;
        // Timed from one start point, so small delays do not add up.
        let start = Instant::now();
        let mut looked = start;
        for step in &self.steps {
            let due = start + Duration::from_millis(step.at_ms);
            // A new world can load at any time. Looking takes about 80 ms, so only do that
            // where the route has a pause or a long step.
            let spare = due.saturating_duration_since(Instant::now());
            if spare > Duration::from_millis(200) && looked.elapsed() > Duration::from_secs(1) {
                input.look()?;
                looked = Instant::now();
            }
            input.wait_until(due)?;
            input.key(step.key, step.down)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn step(at_ms: u64, key: Key, down: bool) -> Step {
        Step { at_ms, key, down }
    }

    #[test]
    fn the_built_in_route_is_valid() {
        let route = Route::parse(BUILT_IN.1).unwrap();
        assert!(!route.steps.is_empty());
        assert!(exists(BUILT_IN.0));
        assert!(!exists("never-recorded"));
        assert!(Route::named("never-recorded").is_err());
    }

    #[test]
    fn round_trips_as_json() {
        let route = Route {
            respawn_ms: 6000,
            steps: vec![step(0, Key::W, true), step(1500, Key::W, false)],
        };
        let text = serde_json::to_string(&route).unwrap();
        assert_eq!(serde_json::from_str::<Route>(&text).unwrap(), route);
    }

    #[test]
    fn saved_routes_are_valid_and_release_every_key() {
        for file in std::fs::read_dir("routes").into_iter().flatten() {
            let path = file.unwrap().path();
            let route = Route::load(&path).unwrap();
            let mut held = Vec::new();
            for step in route.steps {
                assert_ne!(step.down, held.contains(&step.key), "{path:?} {step:?}");
                if step.down {
                    held.push(step.key);
                } else {
                    held.retain(|k| *k != step.key);
                }
            }
            assert!(held.is_empty(), "{path:?} leaves {held:?} pressed");
        }
    }

    #[test]
    fn rejects_bad_routes() {
        let unsorted = vec![step(5, Key::W, true), step(1, Key::W, false)];
        assert!(
            Route {
                respawn_ms: 0,
                steps: unsorted
            }
            .validate()
            .is_err()
        );
        let menu_key = vec![step(0, Key::Enter, true)];
        assert!(
            Route {
                respawn_ms: 0,
                steps: menu_key
            }
            .validate()
            .is_err()
        );
        let shift_lock_left_on = vec![step(0, Key::Ctrl, true), step(80, Key::Ctrl, false)];
        assert!(
            Route {
                respawn_ms: 0,
                steps: shift_lock_left_on
            }
            .validate()
            .is_err()
        );
        assert!(path("../evil").is_err());
        assert!(path("crates").is_ok());
    }
}
