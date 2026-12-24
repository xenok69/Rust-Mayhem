//! What the player wants the macro to do. Saved as `config.json`.

use crate::hud::Pin;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::Path;

/// Every crate in the game, in the order the app lists them.
pub const CRATES: [&str; 8] = [
    "Exclusive Crate",
    "Pandora's Crate",
    "Mythical Crate",
    "Legendary Crate",
    "Epic Crate",
    "Rare Crate",
    "Uncommon Crate",
    "Common Crate",
];

/// Crates that cost real money. The macro never buys these, whatever the settings say.
pub const ROBUX_CRATES: [&str; 1] = ["Exclusive Crate"];

/// The only crate whose alerts may ping @everyone. Nobody else cares about the others, or
/// about upgrades. Same as in main.js.
pub const EVERYONE_CRATE: &str = "Pandora's Crate";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub upgrades_enabled: bool,
    /// Highest priority first.
    pub goals: Vec<Goal>,
    pub crates_enabled: bool,
    /// All of `CRATES`, then any others seen in the shop. New ones start with `buy: false`.
    pub crates: Vec<CrateRule>,
    /// Never spend below this many gems.
    pub gem_reserve: f64,
    /// Most crates to buy in one visit to the shop.
    pub max_crates_per_visit: u32,
    /// Name of the recorded walk to the crate shop, including pressing E.
    pub crate_route: String,
    /// Show what the macro is doing in a small window above the game.
    pub overlay: bool,
    /// Link to the private server to open when Roblox is not running. Empty means never.
    pub private_server: String,
    pub discord: DiscordConfig,
}

/// The lowest rarities that may ping. Pings for common blocks would only annoy people.
pub const PING_ME_LEAST: u64 = 1_000_000;
pub const PING_EVERYONE_LEAST: u64 = 100_000_000;

/// What to send to Discord. Everything below `webhook` only counts while it is `enabled`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DiscordConfig {
    pub enabled: bool,
    /// Anyone who has this link can post in the channel.
    pub webhook: String,
    pub starts: bool,
    pub problems: bool,
    pub upgrades: bool,
    pub crates: bool,
    pub unboxings: bool,
    pub cutscenes: bool,
    /// Keep only the latest message each about crates, upgrades and the status.
    pub live_status: bool,
    /// Who `ping_me_from` pings.
    pub user_id: String,
    /// Ping for blocks at least this rare: 1000 means 1 in 1000. `None` means never.
    pub ping_me_from: Option<u64>,
    pub ping_everyone_from: Option<u64>,
}

impl Default for DiscordConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            webhook: String::new(),
            starts: true,
            problems: true,
            upgrades: true,
            crates: true,
            unboxings: true,
            cutscenes: true,
            live_status: true,
            user_id: String::new(),
            ping_me_from: None,
            ping_everyone_from: None,
        }
    }
}

/// An extra Discord message with a screenshot, and who it pings.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Alert {
    #[default]
    Off,
    /// Pings nobody.
    Message,
    /// Pings `user_id`.
    Me,
    Everyone,
}

impl Alert {
    /// Still sends the message, but without the ping.
    fn spare_everyone(&mut self) {
        if *self == Self::Everyone {
            *self = Self::Message;
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Goal {
    pub name: String,
    pub enabled: bool,
    #[serde(default)]
    pub bought: Alert,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CrateRule {
    pub name: String,
    pub buy: bool,
    /// When the shop sells it, whether or not the macro buys it.
    #[serde(default)]
    pub in_stock: Alert,
    #[serde(default)]
    pub bought: Alert,
}

/// Names to add to and remove from the list of upgrades.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct GoalChanges {
    pub add: Vec<String>,
    pub remove: Vec<String>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            upgrades_enabled: true,
            goals: Vec::new(),
            crates_enabled: true,
            crates: all_crates(&[]),
            gem_reserve: 0.0,
            max_crates_per_visit: 5,
            crate_route: "crates".into(),
            overlay: true,
            private_server: String::new(),
            discord: DiscordConfig::default(),
        }
    }
}

/// The full list of crates, with the player's choices from `saved`.
fn all_crates(saved: &[CrateRule]) -> Vec<CrateRule> {
    let known = CRATES.iter().map(|&name| {
        let choices = saved.iter().find(|c| c.name == name);
        let choices = choices.filter(|_| !ROBUX_CRATES.contains(&name));
        CrateRule {
            name: name.into(),
            ..choices.cloned().unwrap_or_default()
        }
    });
    let others = saved.iter().filter(|c| !CRATES.contains(&c.name.as_str()));
    known.chain(others.cloned()).collect()
}

/// Writes next to the real file and then swaps it in, so a crash cannot damage it.
pub(crate) fn write_json(path: &Path, value: &impl Serialize) -> Result<()> {
    let temporary = path.with_extension("json.tmp");
    std::fs::write(&temporary, serde_json::to_string_pretty(value)?)?;
    std::fs::rename(&temporary, path)?;
    Ok(())
}

impl Config {
    /// A missing file gives the defaults; a damaged one is an error, not a silent reset.
    pub fn load(path: &Path) -> Result<Self> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let text = std::fs::read_to_string(path)?;
        let mut config: Self = serde_json::from_str(&text)
            .with_context(|| format!("{} is damaged", path.display()))?;
        config.crates = all_crates(&config.crates);
        // The app does not offer these, but the file can be changed by hand.
        for goal in &mut config.goals {
            goal.bought.spare_everyone();
        }
        for rule in &mut config.crates {
            if rule.name != EVERYONE_CRATE {
                rule.in_stock.spare_everyone();
                rule.bought.spare_everyone();
            }
        }
        Ok(config)
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        write_json(path, self)
    }

    /// What has to change so that the list matches the pins in the game.
    pub fn goal_changes(&self, pins: &[Pin]) -> GoalChanges {
        let is_goal = |pin: &&Pin| self.goals.iter().any(|g| g.name == pin.name);
        let is_pinned = |goal: &&Goal| pins.iter().any(|p| p.name == goal.name);
        // Removing loses the player's order, so only do that after a flawless reading.
        let certain = !pins.is_empty() && pins.iter().all(Pin::consistent);
        let unpinned = self.goals.iter().filter(|g| certain && !is_pinned(g));
        GoalChanges {
            add: (pins.iter().filter(|p| !is_goal(p)))
                .map(|p| p.name.clone())
                .collect(),
            remove: unpinned.map(|g| g.name.clone()).collect(),
        }
    }

    /// New goals go to the end. The others keep the player's order.
    pub fn change_goals(&mut self, changes: &GoalChanges) {
        self.goals.retain(|g| !changes.remove.contains(&g.name));
        for name in &changes.add {
            if !self.goals.iter().any(|g| g.name == *name) {
                self.goals.push(Goal {
                    name: name.clone(),
                    enabled: true,
                    ..Goal::default()
                });
            }
        }
    }

    /// Remembers a crate type. Returns true if it was new.
    pub fn add_crate(&mut self, name: &str) -> bool {
        let new = !name.is_empty() && !self.crates.iter().any(|c| c.name == name);
        if new {
            self.crates.push(CrateRule {
                name: name.into(),
                ..CrateRule::default()
            });
        }
        new
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hud::Requirement;

    #[test]
    fn saves_replaces_and_loads() {
        let folder = std::env::temp_dir().join(format!("rust-mayhem-test-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let file = folder.join("config.json");
        assert_eq!(Config::load(&file).unwrap(), Config::default());

        let mut config = Config::default();
        config.save(&file).unwrap();
        config.change_goals(&config.goal_changes(&[pin("Heaven")]));
        config.save(&file).unwrap();
        assert_eq!(Config::load(&file).unwrap(), config);

        // Only the alerts for one crate may ping everyone.
        config.goals[0].bought = Alert::Everyone;
        for rule in &mut config.crates {
            (rule.in_stock, rule.bought) = (Alert::Everyone, Alert::Everyone);
        }
        config.save(&file).unwrap();
        let loaded = Config::load(&file).unwrap();
        assert_eq!(loaded.goals[0].bought, Alert::Message);
        for rule in &loaded.crates {
            let expected = match rule.name.as_str() {
                "Pandora's Crate" => Alert::Everyone,
                "Exclusive Crate" => Alert::Off,
                _ => Alert::Message,
            };
            assert_eq!((rule.in_stock, rule.bought), (expected, expected));
        }

        std::fs::write(&file, "{ damaged").unwrap();
        assert!(Config::load(&file).is_err());
        std::fs::remove_dir_all(&folder).unwrap();
    }

    fn pin(name: &str) -> Pin {
        let money = Requirement {
            name: "Money".into(),
            ready: true,
            amount: None,
        };
        Pin {
            name: name.into(),
            header: Some((1, 1)),
            requirements: vec![money],
        }
    }

    fn goals(config: &Config) -> Vec<(&str, bool)> {
        let goals = config.goals.iter();
        goals.map(|g| (g.name.as_str(), g.enabled)).collect()
    }

    #[test]
    fn matches_the_goals_to_the_pins() {
        let mut config = Config::default();
        config.change_goals(&config.goal_changes(&[pin("A"), pin("B"), pin("C")]));
        config.goals.swap(0, 1);
        config.goals[0].enabled = false;
        assert_eq!(goals(&config), [("B", false), ("A", true), ("C", true)]);

        // A was bought and D is new. The order and the switches stay.
        let pins = [pin("D"), pin("C"), pin("B")];
        config.change_goals(&config.goal_changes(&pins));
        assert_eq!(goals(&config), [("B", false), ("C", true), ("D", true)]);
        assert_eq!(config.goal_changes(&pins), GoalChanges::default());

        // Nothing is removed if the reading is empty or doubtful.
        assert_eq!(config.goal_changes(&[]), GoalChanges::default());
        let mut doubtful = pin("B");
        doubtful.header = Some((1, 2));
        assert_eq!(config.goal_changes(&[doubtful]), GoalChanges::default());
    }

    #[test]
    fn always_lists_every_crate() {
        let names = |config: &Config| -> Vec<String> {
            config.crates.iter().map(|c| c.name.clone()).collect()
        };
        let mut config = Config::default();
        assert_eq!(names(&config), CRATES);
        assert!(config.crates.iter().all(|c| !c.buy));
        assert!(!config.add_crate("Rare Crate"));
        assert!(config.add_crate("Brand New Crate"));

        // An older file with a short list keeps its choices, but never the Robux crate.
        let rule = |name: &str, buy| CrateRule {
            name: name.into(),
            buy,
            in_stock: Alert::Me,
            ..CrateRule::default()
        };
        let saved = [
            rule("Common Crate", false),
            rule("Brand New Crate", true),
            rule("Rare Crate", true),
            rule("Exclusive Crate", true),
        ];
        let wanted: Vec<_> = all_crates(&saved)
            .into_iter()
            .filter(|c| c.buy)
            .map(|c| c.name)
            .collect();
        assert_eq!(wanted, ["Rare Crate", "Brand New Crate"]);
        assert_eq!(all_crates(&saved).len(), CRATES.len() + 1);
        let alerts = |name: &str| {
            let all = all_crates(&saved);
            all.iter().find(|c| c.name == name).unwrap().in_stock
        };
        assert_eq!(alerts("Rare Crate"), Alert::Me);
        assert_eq!(alerts("Epic Crate"), Alert::Off);
        assert_eq!(alerts("Exclusive Crate"), Alert::Off);
    }

    #[test]
    fn reads_files_from_before_there_were_alerts() {
        let old = r#"{ "goals": [{ "name": "Heaven", "enabled": true }],
                       "crates": [{ "name": "Rare Crate", "buy": true }] }"#;
        let config: Config = serde_json::from_str(old).unwrap();
        assert_eq!(config.goals[0].bought, Alert::Off);
        assert_eq!(config.crates[0].in_stock, Alert::Off);
        assert_eq!(config.private_server, "");
        let text = serde_json::to_string(&Alert::Everyone).unwrap();
        assert_eq!(text, r#""everyone""#, "main.js uses these names");
    }
}
