//! Decisions only, no screen or mouse, so every rule can be tested.

use crate::config::{Config, Goal, ROBUX_CRATES};
use crate::hud::{CrateOffer, Pin};
use std::collections::BTreeSet;

#[derive(Debug, Clone, PartialEq)]
pub enum Choice {
    /// Index into the pins.
    Buy(usize),
    /// `goal` is ready, but buying it would use up `item`, which `reserved_for` needs.
    Hold {
        goal: String,
        item: String,
        reserved_for: String,
    },
    Nothing,
}

/// Picks the first goal in priority order that is ready.
///
/// A lower goal may go first only if enough is left over for every higher goal
/// that is still waiting.
pub fn choose_upgrade(goals: &[Goal], pins: &[Pin]) -> Choice {
    let mut waiting: Vec<&Pin> = Vec::new();
    let mut held = Choice::Nothing;
    for goal in goals.iter().filter(|g| g.enabled) {
        let Some(index) = pins.iter().position(|p| p.name == goal.name) else {
            continue;
        };
        let pin = &pins[index];
        if pin.can_buy() {
            match conflict(pin, &waiting) {
                None => return Choice::Buy(index),
                Some((item, reserved_for)) if held == Choice::Nothing => {
                    held = Choice::Hold {
                        goal: goal.name.clone(),
                        item,
                        reserved_for,
                    }
                }
                Some(_) => {}
            }
        }
        waiting.push(pin);
    }
    held
}

/// The first goal that is still waiting, and the first thing it is missing.
pub fn first_missing<'a>(goals: &[Goal], pins: &'a [Pin]) -> Option<(&'a str, &'a str)> {
    goals.iter().filter(|g| g.enabled).find_map(|goal| {
        let pin = pins.iter().find(|p| p.name == goal.name)?;
        let missing = pin.requirements.iter().find(|r| !r.ready)?;
        Some((pin.name.as_str(), missing.name.as_str()))
    })
}

fn conflict(pin: &Pin, waiting: &[&Pin]) -> Option<(String, String)> {
    for ours in &pin.requirements {
        let mut reserved = 0.0;
        for other in waiting {
            let Some(theirs) = other.requirements.iter().find(|r| r.name == ours.name) else {
                continue;
            };
            let clash = Some((ours.name.clone(), other.name.clone()));
            // If a number is unreadable, assume the worst.
            let (Some((have, need)), Some((_, their_need))) = (ours.amount, theirs.amount) else {
                return clash;
            };
            reserved += their_need;
            if have - need < reserved {
                return clash;
            }
        }
    }
    None
}

/// Whether to buy one more of the crate on screen.
pub fn should_buy_crate(config: &Config, offer: &CrateOffer, bought_this_visit: u32) -> bool {
    if ROBUX_CRATES.contains(&offer.name.as_str()) {
        return false;
    }
    let wanted = config.crates.iter().any(|c| c.buy && c.name == offer.name);
    let affordable = match (offer.gems, offer.price) {
        (Some(gems), Some(price)) => price > 0.0 && gems - price >= config.gem_reserve,
        _ => false,
    };
    wanted && offer.buyable && affordable && bought_this_visit < config.max_crates_per_visit
}

/// The crate shop restocks every 10 minutes.
pub const RESTOCK: u32 = 600;

/// Seconds until the next trip to the crate shop, never more than a full restock.
///
/// Normally just after the restock. If crates finish well before that, one extra trip
/// claims them first, which frees their slots in time.
pub fn next_visit(restock: u32, opening: &[u32]) -> u32 {
    const MARGIN: u32 = 5;
    const TRIP: u32 = 90;
    opening
        .iter()
        .filter(|&&left| left + TRIP <= restock)
        .max()
        .unwrap_or(&restock)
        .saturating_add(MARGIN)
        .min(RESTOCK)
}

/// The pages of the crate shop during one visit. The shop skips empty slots, so there can be
/// fewer pages than it says, and they can start and jump anywhere. What always holds is that
/// going on far enough leads back to a page that was already passed.
#[derive(Debug, Default)]
pub struct Tour {
    done: BTreeSet<u32>,
    /// Since the shop was last opened, because it may open on any page.
    passed: BTreeSet<u32>,
}

impl Tour {
    /// Whether this page was dealt with, now or before the shop was opened again.
    pub fn is_done(&self, page: u32) -> bool {
        self.done.contains(&page)
    }

    pub fn pass(&mut self, page: u32) {
        self.done.insert(page);
        self.passed.insert(page);
    }

    pub fn shop_reopened(&mut self) {
        self.passed.clear();
    }

    /// Whether every slot had something in it and was dealt with.
    pub fn saw_all(&self, total: u32) -> bool {
        self.pages() as u32 >= total
    }

    /// Whether this next page means that the tour went all the way around.
    pub fn ends_at(&self, next: u32) -> bool {
        self.passed.contains(&next)
    }

    pub fn pages(&self) -> usize {
        self.done.len()
    }
}

/// Whether no slot before this one has a crate in it. Slots that were not seen count as
/// empty.
pub fn is_first_crate(filled: &BTreeSet<u32>, slot: u32) -> bool {
    filled.range(..slot).next().is_none()
}

/// Whether to step back before this attempt to open the shop again. After the expected
/// steps and two tries on the spot, one more step makes up for one the game ignored.
pub fn steps_back(attempt: u32, steps: u32) -> bool {
    attempt < steps || attempt == steps + 2
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::CrateRule;
    use crate::hud::Requirement;

    fn pin(name: &str, needs: &[(&str, f64, f64)]) -> Pin {
        let requirements: Vec<_> = needs
            .iter()
            .map(|&(name, have, need)| Requirement {
                name: name.into(),
                ready: have >= need,
                amount: Some((have, need)),
            })
            .collect();
        let ready = requirements.iter().filter(|r| r.ready).count() as u32;
        Pin {
            name: name.into(),
            header: Some((ready, requirements.len() as u32)),
            requirements,
        }
    }

    fn goals(names: &[&str]) -> Vec<Goal> {
        names
            .iter()
            .map(|n| Goal {
                name: n.to_string(),
                enabled: true,
                ..Goal::default()
            })
            .collect()
    }

    #[test]
    fn follows_the_priority_order() {
        let pins = [
            pin("A", &[("Money", 100.0, 10.0)]),
            pin("B", &[("Money", 100.0, 10.0)]),
        ];
        assert_eq!(choose_upgrade(&goals(&["B", "A"]), &pins), Choice::Buy(1));
        let mut list = goals(&["B", "A"]);
        list[0].enabled = false;
        assert_eq!(choose_upgrade(&list, &pins), Choice::Buy(0));
        assert_eq!(choose_upgrade(&goals(&["C"]), &pins), Choice::Nothing);
    }

    #[test]
    fn a_lower_goal_goes_first_when_nothing_is_shared() {
        let pins = [
            pin("A", &[("Wisp", 0.0, 1.0)]),
            pin("B", &[("Nova", 5.0, 5.0)]),
        ];
        assert_eq!(choose_upgrade(&goals(&["A", "B"]), &pins), Choice::Buy(1));
    }

    #[test]
    fn keeps_blocks_for_higher_goals() {
        let pins = [
            pin("A", &[("Wisp", 3.0, 2.0), ("Moonrock", 0.0, 1.0)]),
            pin("B", &[("Wisp", 3.0, 2.0)]),
        ];
        let hold = Choice::Hold {
            goal: "B".into(),
            item: "Wisp".into(),
            reserved_for: "A".into(),
        };
        assert_eq!(choose_upgrade(&goals(&["A", "B"]), &pins), hold);
        assert_eq!(choose_upgrade(&goals(&["B", "A"]), &pins), Choice::Buy(1));
    }

    #[test]
    fn adds_up_what_several_goals_need() {
        let waiting = |name| pin(name, &[("Wisp", 5.0, 2.0), ("Moonrock", 0.0, 1.0)]);
        let pins = [waiting("A"), waiting("B"), pin("C", &[("Wisp", 5.0, 2.0)])];
        let choice = choose_upgrade(&goals(&["A", "B", "C"]), &pins);
        assert!(matches!(choice, Choice::Hold { .. }), "{choice:?}");
    }

    #[test]
    fn says_what_the_top_goal_is_missing() {
        let pins = [
            pin("A", &[("Money", 9.0, 1.0), ("Helion", 0.0, 1.0)]),
            pin("B", &[("Wisp", 0.0, 1.0)]),
        ];
        let missing = |names| first_missing(&goals(names), &pins);
        assert_eq!(missing(&["B", "A"]), Some(("B", "Wisp")));
        assert_eq!(missing(&["Unpinned", "A"]), Some(("A", "Helion")));
        assert_eq!(missing(&[]), None);
    }

    #[test]
    fn never_buys_from_a_doubtful_reading() {
        let mut doubtful = pin("A", &[("Money", 100.0, 10.0)]);
        doubtful.header = Some((1, 2)); // the game says one row is missing
        assert_eq!(choose_upgrade(&goals(&["A"]), &[doubtful]), Choice::Nothing);
    }

    #[test]
    fn visits_early_only_when_it_is_worth_it() {
        assert_eq!(next_visit(500, &[]), 505);
        // One trip that covers both crates.
        assert_eq!(next_visit(500, &[30, 300]), 305);
        // Too close to the restock, or after it.
        assert_eq!(next_visit(500, &[450]), 505);
        assert_eq!(next_visit(500, &[3600]), 505);
        assert_eq!(next_visit(500, &[30, 3600]), 35);
    }

    #[test]
    fn never_waits_longer_than_a_restock() {
        assert_eq!(next_visit(RESTOCK, &[]), 600);
        assert_eq!(next_visit(1500, &[]), 600);
        assert_eq!(next_visit(1500, &[1200]), 600);
    }

    #[test]
    fn crate_rules() {
        let offer = CrateOffer {
            name: "Uncommon Crate".into(),
            open_seconds: Some(300),
            price: Some(750.0),
            buyable: true,
            page: Some((1, 6)),
            restock_seconds: Some(500),
            gems: Some(2000.0),
        };
        let mut config = Config {
            crates: vec![CrateRule {
                name: "Uncommon Crate".into(),
                buy: true,
                ..CrateRule::default()
            }],
            gem_reserve: 1000.0,
            max_crates_per_visit: 2,
            ..Config::default()
        };
        assert!(should_buy_crate(&config, &offer, 0));
        assert!(!should_buy_crate(&config, &offer, 2), "visit limit");

        let with = |change: fn(&mut CrateOffer)| {
            let mut o = offer.clone();
            change(&mut o);
            o
        };
        assert!(
            !should_buy_crate(&config, &with(|o| o.gems = Some(1700.0)), 0),
            "reserve"
        );
        assert!(
            !should_buy_crate(&config, &with(|o| o.gems = None), 0),
            "unknown gems"
        );
        assert!(
            !should_buy_crate(&config, &with(|o| o.price = None), 0),
            "unknown price"
        );
        assert!(
            !should_buy_crate(&config, &with(|o| o.buyable = false), 0),
            "sold out"
        );
        assert!(!should_buy_crate(
            &config,
            &with(|o| o.name = "Common Crate".into()),
            0
        ));

        // Even if someone switches it on in the file.
        config.crates.push(CrateRule {
            name: "Exclusive Crate".into(),
            buy: true,
            ..CrateRule::default()
        });
        let robux = with(|o| o.name = "Exclusive Crate".into());
        assert!(!should_buy_crate(&config, &robux, 0), "costs Robux");

        config.crates[0].buy = false;
        assert!(!should_buy_crate(&config, &offer, 0), "not selected");
    }

    /// Goes through a shop that only has these pages. Returns the new ones, in order.
    fn walk(tour: &mut Tour, pages: &[u32], start: usize) -> Vec<u32> {
        let mut new = Vec::new();
        for turn in 0.. {
            assert!(turn < 20, "endless loop");
            let page = pages[(start + turn) % pages.len()];
            if turn > 0 && tour.ends_at(page) {
                break;
            }
            if !tour.is_done(page) {
                new.push(page);
            }
            tour.pass(page);
            if tour.saw_all(6) {
                break;
            }
        }
        new
    }

    #[test]
    fn goes_around_the_shop_once_even_with_empty_slots() {
        let tour = |pages: &[u32], start| walk(&mut Tour::default(), pages, start);
        assert_eq!(tour(&[1, 2, 3, 4, 5, 6], 0), [1, 2, 3, 4, 5, 6]);
        assert_eq!(tour(&[1, 2, 4, 5, 6], 0), [1, 2, 4, 5, 6]);
        assert_eq!(tour(&[3, 4, 5, 6], 0), [3, 4, 5, 6], "6 jumps back to 3");
        assert_eq!(tour(&[2, 5, 6], 1), [5, 6, 2], "opens in the middle");
        assert_eq!(tour(&[4], 0), [4]);
    }

    #[test]
    fn finds_the_remaining_pages_after_the_shop_was_reopened() {
        let mut tour = Tour::default();
        tour.pass(1);
        tour.pass(2);
        // Claiming crate 3 emptied its slot, and the shop opens on page 1 again.
        tour.shop_reopened();
        assert_eq!(walk(&mut tour, &[1, 2, 4, 5, 6], 0), [4, 5, 6]);
    }

    #[test]
    fn steps_back_after_claiming_the_first_crate() {
        let mut filled = BTreeSet::from([1, 2, 4]);
        assert!(is_first_crate(&filled, 1));
        assert!(!is_first_crate(&filled, 2), "slot 1 still has a crate");
        filled.remove(&1);
        assert!(is_first_crate(&filled, 2));
        assert!(!is_first_crate(&filled, 4));
        filled.remove(&2);
        assert!(is_first_crate(&filled, 4), "slot 3 is empty as well");

        let attempts = |steps| {
            (0..steps + 5)
                .map(|a| steps_back(a, steps))
                .collect::<Vec<_>>()
        };
        assert_eq!(attempts(1), [true, false, false, true, false, false]);
        assert_eq!(attempts(0), [false, false, true, false, false]);
    }
}
