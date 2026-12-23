//! Reads game information: pins and money on the main view, offers in the crate shop.

use crate::config::CRATES;
use crate::frame::{Frame, Point, REF_H, Region, Rgb, pt, region, shop_pt, shop_region};
use crate::ocr::{Ink, Ocr, Word, join, rows};
use crate::parse;
use crate::screen::{Screen, crate_panels_ready, detect, is_claim_button, is_green_button};
use anyhow::Result;
use serde::Serialize;
use std::collections::HashMap;

const MONEY_GREEN: Rgb = [165, 250, 10];
const GEM_BLUE: Rgb = [90, 180, 255];
/// The arrow button next to the pins, when they are showing and when they are tucked away.
/// The second one is not always equally far from the edge of the screen.
// The last ones are for fullscreen, where the panel is a little wider.
const ARROW_OPEN_X: [f32; 5] = [1708.0, 1705.0, 1711.0, 1701.0, 1698.0];
const ARROW_CLOSED_X: [f32; 5] = [1978.0, 1975.0, 1981.0, 1972.0, 1984.0];

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Requirement {
    pub name: String,
    /// Decided by the game's own green/red text, not by OCR.
    pub ready: bool,
    /// (have, need). `None` when the number could not be read reliably.
    pub amount: Option<(f64, f64)>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Pin {
    pub name: String,
    /// The "5 / 6 ready" line, if it was readable. "Ready to buy!" counts as all of them.
    pub header: Option<(u32, u32)>,
    pub requirements: Vec<Requirement>,
}

impl Pin {
    /// True when the rows found agree with the game's own "x / y ready" line.
    pub fn consistent(&self) -> bool {
        let ready = self.requirements.iter().filter(|r| r.ready).count() as u32;
        self.header == Some((ready, self.requirements.len() as u32))
    }

    pub fn can_buy(&self) -> bool {
        self.consistent()
            && !self.requirements.is_empty()
            && self.requirements.iter().all(|r| r.ready)
    }
}

fn is_ready_green([r, g, b]: Rgb) -> bool {
    g > 150 && g > r && b < 140
}

fn is_missing_red([r, g, b]: Rgb) -> bool {
    r > 150 && g < 110 && b < 120
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PinsPanel {
    /// Showing, with its arrow button here.
    Open(Point),
    /// Tucked away behind its arrow button. Clicking that shows the pins.
    Closed(Point),
    /// No arrow: nothing is pinned, something covers it, or this is not the main view.
    Missing,
}

/// The arrow's height depends on how many pins there are, so look along the whole side.
pub fn pins_panel(frame: &Frame) -> PinsPanel {
    if detect(frame) != Screen::World {
        return PinsPanel::Missing;
    }
    let find_at = |x| {
        let y = (60..900).find(|&y| is_arrow_button(frame, pt(x, y as f32)))?;
        // The arrow matches over a few rows, so aim for the middle of them.
        let rows = (y..900).take_while(|&y| is_arrow_button(frame, pt(x, y as f32)));
        Some(pt(x, y as f32 + (rows.count() - 1) as f32 / 2.0))
    };
    let find = |columns: &[f32]| columns.iter().find_map(|&x| find_at(x));
    if let Some(arrow) = find(&ARROW_OPEN_X) {
        PinsPanel::Open(arrow)
    } else if let Some(arrow) = find(&ARROW_CLOSED_X) {
        PinsPanel::Closed(arrow)
    } else {
        PinsPanel::Missing
    }
}

/// A light blue triangle on a dark square with a black outline.
fn is_arrow_button(frame: &Frame, p: Point) -> bool {
    let around = |l, t, r, b| region(p.x + l, p.y + t, p.x + r, p.y + b);
    let is_arrow = |[r, g, b]: Rgb| b > 170 && g > 140 && b >= r;
    // The arrow tilts a little, so only part of the middle has to match.
    if frame.fraction(around(-5.0, -5.0, 5.0, 5.0), is_arrow) < 0.35 {
        return false;
    }
    // The right side may be cut off by the edge of the screen.
    let outline = [
        around(-20.0, -4.0, -12.0, 4.0),
        around(-4.0, -20.0, 4.0, -12.0),
        around(-4.0, 12.0, 4.0, 20.0),
    ];
    let is_black = |c: Rgb| c.iter().all(|&c| c < 45);
    // The button is see-through: almost black at night, gray in front of a bright sky.
    // So its inside only has to be even and not as bright as the arrow.
    let inside = [
        (-9.0, 0.0),
        (0.0, -9.0),
        (0.0, 9.0),
        (-9.0, -9.0),
        (9.0, -9.0),
        (-9.0, 9.0),
        (9.0, 9.0),
    ];
    let shades = inside.map(|(x, y)| {
        let [r, g, b] = frame.sample(pt(p.x + x, p.y + y));
        r.max(g).max(b)
    });
    let darkest = shades.into_iter().fold(255, u8::min);
    let brightest = shades.into_iter().fold(0, u8::max);
    brightest < 165
        && brightest - darkest < 60
        && outline
            .iter()
            .all(|&side| frame.fraction(side, is_black) > 0.2)
}

/// Whether the game's player list is showing. It can cover the pins and their arrow.
pub fn leaderboard_open(ocr: &Ocr, frame: &Frame) -> Result<bool> {
    let area = region(1640.0, 20.0, 2000.0, 330.0);
    for ink in [Ink::OnDark, Ink::White] {
        let is_header = |row: &Vec<Word>| {
            let text = join(row).to_lowercase();
            text.contains("people") && text.contains("money")
        };
        if rows(ocr.words(frame, area, ink)?).iter().any(is_header) {
            return Ok(true);
        }
    }
    Ok(false)
}

pub fn pins(ocr: &Ocr, frame: &Frame) -> Result<Vec<Pin>> {
    let pins = located_pins(ocr, frame)?;
    Ok(pins.into_iter().map(|(pin, _)| pin).collect())
}

/// The pins, each with a point on its title. Clicking that shows it in the upgrade tree.
pub fn located_pins(ocr: &Ocr, frame: &Frame) -> Result<Vec<(Pin, Point)>> {
    let PinsPanel::Open(arrow) = pins_panel(frame) else {
        return Ok(Vec::new());
    };
    // The arrow sits at the top of the panel, and the panel is centered on the screen.
    // Its left edge depends on the size of the window, so measure from the arrow.
    let top = arrow.y - 12.0;
    let area = region(arrow.x + 30.0, top, 1970.0, (REF_H - top).max(top + 60.0));
    let mut pins: Vec<(Pin, Point)> = Vec::new();
    let mut expect_title = false;
    // Quests, milestones and other things can be pinned too. Their rows must not be
    // added to the upgrade above them.
    let mut in_upgrade = false;
    let mut all_ready = false;
    for row in rows(ocr.words(frame, area, Ink::OnDark)?) {
        let text = join(&row);
        let y = area.t + row[0].y + row[0].h / 2.0;
        if expect_title {
            if let Some((pin, point)) = pins.last_mut() {
                pin.name = text;
                *point = pt(1800.0, y);
            }
            expect_title = false;
        } else if is_indented(&row) {
            all_ready = is_ready_header(&text);
            in_upgrade = all_ready || is_upgrade_header(&text);
            if in_upgrade {
                let pin = Pin {
                    name: String::new(),
                    header: header_counts(&text),
                    requirements: Vec::new(),
                };
                pins.push((pin, pt(0.0, 0.0)));
                expect_title = true;
            }
        } else if in_upgrade
            && let Some((pin, _)) = pins.last_mut()
            && let Some(requirement) = requirement(ocr, frame, &row, y)?
        {
            pin.requirements.push(requirement);
            if all_ready {
                let count = pin.requirements.len() as u32;
                pin.header = Some((count, count));
            }
        }
    }
    // Without a title there is nothing to click or to compare with the goals.
    pins.retain(|(pin, _)| !pin.name.is_empty());
    Ok(pins)
}

/// Headers and titles start next to the pin's icon, further right than requirements.
fn is_indented(row: &[Word]) -> bool {
    let is_word = |w: &&Word| w.text.chars().filter(|c| c.is_alphabetic()).count() > 1;
    row.iter()
        .find(is_word)
        .is_some_and(|w| w.x > 40.0 && w.x < 80.0)
}

/// "Ready to buy!", which replaces the other line once everything is there.
fn is_ready_header(text: &str) -> bool {
    let text = text.to_lowercase();
    text.contains("ready") && text.contains("buy")
}

/// "Upgrade 5 / 9 ready", unlike "Milestones Insane".
fn is_upgrade_header(text: &str) -> bool {
    let text = text.to_lowercase();
    let is_label = |word: &str| strsim::normalized_levenshtein(word, "upgrade") > 0.7;
    text.split_whitespace().take(2).any(is_label) && text.contains("ready")
}

fn header_counts(text: &str) -> Option<(u32, u32)> {
    let digits: String = text
        .chars()
        .filter(|c| c.is_ascii_digit() || *c == '/')
        .collect();
    let (a, b) = digits.split_once('/')?;
    Some((a.parse().ok()?, b.parse().ok()?))
}

fn requirement(ocr: &Ocr, frame: &Frame, row: &[Word], y: f32) -> Result<Option<Requirement>> {
    let name: Vec<Word> = row
        .iter()
        .filter(|w| w.x < 100.0 && w.text.chars().any(char::is_alphabetic))
        .cloned()
        .collect();
    if name.is_empty() {
        return Ok(None);
    }
    let area = region(1845.0, y - 11.0, 1962.0, y + 11.0);
    let green = frame.fraction(area, is_ready_green);
    let red = frame.fraction(area, is_missing_red);
    if green.max(red) < 0.01 {
        return Ok(None);
    }
    let ready = green > red;
    // A ready row starts with a tick, which is not part of the number.
    let readings = ocr.short_text(frame, area, Ink::OnDark, ready)?;
    let amount = agreed(&readings)
        .and_then(|text| parse::have_need(&text))
        .filter(|(have, need)| (have >= need) == ready);
    Ok(Some(Requirement {
        name: parse::known_name(&join(&name)),
        ready,
        amount,
    }))
}

/// The most common reading, if at least two copies agree on it.
fn agreed(readings: &[String]) -> Option<String> {
    let mut votes: HashMap<&str, usize> = HashMap::new();
    for r in readings {
        *votes.entry(r).or_default() += 1;
    }
    let (text, count) = votes.into_iter().max_by_key(|(_, n)| *n)?;
    (count >= 2).then(|| text.to_string())
}

fn number(ocr: &Ocr, frame: &Frame, area: Region, ink: Ink) -> Result<Option<f64>> {
    let text = ocr.text(frame, area, ink)?;
    Ok(text.split_whitespace().rev().find_map(parse::amount))
}

/// Reads a currency two ways, because scenery behind the text can spoil either one.
/// Returns nothing if the readings contradict each other.
fn currency(ocr: &Ocr, frame: &Frame, area: Region, color: Rgb) -> Result<Option<f64>> {
    let mut found = None;
    for ink in [Ink::OnDark, Ink::Color(color)] {
        let text = ocr.text(frame, area, ink)?;
        let value = text.split_whitespace().find_map(parse::amount);
        match (found, value) {
            (Some(a), Some(b)) if a != b => return Ok(None),
            (None, _) => found = value,
            _ => {}
        }
    }
    Ok(found)
}

/// The shop centers money and gems together, so the gems move sideways. This looks
/// at the whole bar and picks the blue number, which can never cut off a digit.
pub fn shop_gems(ocr: &Ocr, frame: &Frame) -> Result<Option<f64>> {
    const BAR: Region = shop_region(560.0, 45.0, 1500.0, 118.0);
    let is_blue = |[r, g, b]: Rgb| b > 200 && g > 140 && r < 130;
    let mut found = None;
    for ink in [Ink::OnDark, Ink::Color(GEM_BLUE)] {
        let value = ocr
            .words(frame, BAR, ink)?
            .iter()
            .filter(|w| {
                let (l, t) = (BAR.l + w.x, BAR.t + w.y);
                frame.fraction(shop_region(l, t, l + w.w, t + w.h), is_blue) > 0.2
            })
            // The gem icon on the left is blue too, and is sometimes read as a "4".
            .filter(|w| w.text.len() > 1)
            .max_by(|a, b| a.x.total_cmp(&b.x))
            .and_then(|w| parse::amount(&w.text));
        match (found, value) {
            (Some(a), Some(b)) if a != b => return Ok(None),
            (None, _) => found = value,
            _ => {}
        }
    }
    Ok(found)
}

/// Money and gems on the main view.
pub fn wallet(ocr: &Ocr, frame: &Frame) -> Result<(Option<f64>, Option<f64>)> {
    Ok((
        currency(ocr, frame, region(92.0, 575.0, 330.0, 625.0), MONEY_GREEN)?,
        currency(ocr, frame, region(82.0, 645.0, 260.0, 692.0), GEM_BLUE)?,
    ))
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CrateOffer {
    pub name: String,
    pub open_seconds: Option<u32>,
    pub price: Option<f64>,
    /// Whether the green gem Buy button is showing.
    pub buyable: bool,
    /// (current, total)
    pub page: Option<(u32, u32)>,
    pub restock_seconds: Option<u32>,
    pub gems: Option<f64>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum CratePage {
    Offer(CrateOffer),
    /// Bought and still opening, or queued until another one is done. The time is until
    /// it can be claimed; None means I could not read it.
    Opening {
        name: String,
        seconds_left: Option<u32>,
    },
    /// The worker inside can be claimed.
    Ready {
        name: String,
    },
    /// Needs an upgrade before it sells anything.
    Locked,
    /// The panels are still sliding, or this kind of page is new to me.
    NotReady,
}

/// The "2 / 6" at the bottom of the shop.
pub fn page_number(ocr: &Ocr, frame: &Frame) -> Result<Option<(u32, u32)>> {
    let text = ocr.text(frame, shop_region(935.0, 962.0, 1065.0, 1018.0), Ink::White)?;
    Ok(header_counts(&text).filter(|(page, total)| (1..=*total).contains(page)))
}

/// "5 min" is so short that OCR misses it at some sizes, so try a few.
fn open_seconds(ocr: &Ocr, frame: &Frame) -> Result<Option<u32>> {
    for scale in [3.0, 2.0, 4.0, 1.5] {
        let area = shop_region(1670.0, 405.0, 1900.0, 462.0);
        let words = ocr.words_scaled(frame, area, Ink::White, scale)?;
        if let Some(seconds) = parse::duration(&join(&words)) {
            return Ok(Some(seconds));
        }
    }
    Ok(None)
}

pub fn restock_seconds(ocr: &Ocr, frame: &Frame) -> Result<Option<u32>> {
    let text = ocr.text(frame, shop_region(260.0, 185.0, 374.0, 230.0), Ink::White)?;
    Ok(parse::clock(&text))
}

/// The name of the crate, and how far down it is. OCR misses the first word at some sizes,
/// so try a few until it is a crate I know.
fn crate_title(ocr: &Ocr, frame: &Frame) -> Result<Option<(String, f32)>> {
    // The right panel changes height with its contents, so its title moves too.
    let area = shop_region(1490.0, 305.0, 1925.0, 445.0);
    let mut unknown = None;
    for scale in [3.0, 2.0, 4.0, 1.5] {
        let title = rows(ocr.words_scaled(frame, area, Ink::OnDark, scale)?)
            .iter()
            .map(|row| (join(row), area.t + row[0].y + row[0].h / 2.0))
            .find(|(text, _)| text.ends_with("Crate"));
        let Some((text, y)) = title else {
            continue;
        };
        let name = parse::known_crate(&text);
        if CRATES.contains(&name.as_str()) {
            return Ok(Some((name, y)));
        }
        unknown.get_or_insert((name, y));
    }
    Ok(unknown)
}

pub fn crate_page(ocr: &Ocr, frame: &Frame) -> Result<CratePage> {
    if crate_panels_ready(frame) {
        let Some((name, title_y)) = crate_title(ocr, frame)? else {
            return Ok(CratePage::NotReady);
        };
        if is_claim_button(frame) {
            let button = shop_region(1540.0, 592.0, 1755.0, 655.0);
            let text = ocr.text(frame, button, Ink::White)?.to_lowercase();
            return Ok(if text.contains("claim") {
                CratePage::Ready { name }
            } else {
                CratePage::NotReady
            });
        }
        let offer = crate_offer(ocr, frame)?;
        if offer.buyable {
            return Ok(CratePage::Offer(CrateOffer { name, ..offer }));
        }
        // Always one line below the title. A queued crate says "Queued" in front of it.
        let line = shop_region(1490.0, title_y + 60.0, 1925.0, title_y + 122.0);
        let timer = ocr.text(frame, line, Ink::White)?;
        return Ok(CratePage::Opening {
            name,
            seconds_left: timer.split_whitespace().find_map(parse::clock),
        });
    }
    let title = ocr.text(frame, shop_region(835.0, 370.0, 1280.0, 460.0), Ink::White)?;
    if title.to_lowercase().contains("locked") {
        return Ok(CratePage::Locked);
    }
    Ok(CratePage::NotReady)
}

pub fn crate_offer(ocr: &Ocr, frame: &Frame) -> Result<CrateOffer> {
    let text = |l, t, r, b, ink| ocr.text(frame, shop_region(l, t, r, b), ink);
    Ok(CrateOffer {
        name: text(1490.0, 312.0, 1925.0, 368.0, Ink::OnDark)?,
        open_seconds: open_seconds(ocr, frame)?,
        price: number(
            ocr,
            frame,
            shop_region(1600.0, 605.0, 1890.0, 658.0),
            Ink::White,
        )?,
        buyable: [1540.0, 1880.0]
            .iter()
            .all(|&x| is_green_button(frame.sample(shop_pt(x, 632.0)))),
        page: page_number(ocr, frame)?,
        restock_seconds: restock_seconds(ocr, frame)?,
        gems: shop_gems(ocr, frame)?,
    })
}
