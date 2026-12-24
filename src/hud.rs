//! Reads game information: pins and money on the main view, offers in the crate shop.

use crate::config::CRATES;
use crate::frame::{Frame, Point, REF_H, Region, Rgb, pt, region, shop_pt, shop_region};
use crate::ocr::{Ink, Ocr, Word, join, rows};
use crate::parse;
use crate::plan::RESTOCK;
use crate::screen::{Screen, crate_panels_ready, detect, is_claim_button, is_green_button};
use anyhow::Result;
use serde::Serialize;
use std::collections::HashMap;
use std::ops::Range;

const MONEY_GREEN: Rgb = [165, 250, 10];
const GEM_BLUE: Rgb = [90, 180, 255];
/// From the middle of the arrow button to the outline on the left and right side of the pins.
const PINS_LEFT: f32 = 20.3;
const PINS_RIGHT: f32 = 263.3;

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
    /// Showing, with its arrow button here. The rest of the panel can be measured from it.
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
    let width = frame.image.width() as f32;
    // The size of the panel depends on the window and the settings of the game in ways I
    // do not know, so this is only where to begin. The real size is measured below.
    let usual = (frame.image.height() as f32 / 1372.0).sqrt() * 1.285;
    let scales = [1.0, 0.93, 1.08, 0.86, 1.16, 0.8, 1.25, 1.35, 1.46].map(|s| s * usual);
    for scale in scales {
        let (left, right) = (width - 330.0 * scale, width - 255.0 * scale);
        if let Some((x, y)) = find_arrow(frame, left, right, scale)
            && let Some((x, scale)) = measure_pins(frame, x, y, scale)
        {
            return PinsPanel::Open(frame.point_at(x, y).in_panel(scale));
        }
    }
    for scale in scales {
        let (left, right) = (width - 50.0 * scale, width - 12.0 * scale);
        if let Some((x, y)) = find_arrow(frame, left, right, scale) {
            return PinsPanel::Closed(frame.point_at(x, y).in_panel(scale));
        }
    }
    PinsPanel::Missing
}

/// The middle of the topmost arrow button of this size between two sides, in pixels.
fn find_arrow(frame: &Frame, left: f32, right: f32, scale: f32) -> Option<(f32, f32)> {
    let (w, h) = frame.image.dimensions();
    let columns = left.max(0.0) as u32..(right.max(0.0) as u32).min(w);
    let is_arrow = |x: u32, y: u32| {
        // Quickly rules out almost every other place.
        is_arrow_blue(frame.image.get_pixel(x, y).0)
            && is_arrow_button(frame, frame.point_at(x as f32, y as f32).in_panel(scale))
            && has_left_side(frame, x as f32, y as f32, scale)
    };
    // With many pins, the panel is almost as tall as the window.
    let (top, bottom) = ((16.0 * scale) as u32, h * 17 / 20);
    let (first_x, first_y) = (top..bottom)
        .flat_map(|y| columns.clone().map(move |x| (x, y)))
        .find(|&(x, y)| is_arrow(x, y))?;
    // It matches over a few pixels, so aim for the middle of them.
    let size = (12.0 * scale) as u32;
    let (mut sum_x, mut sum_y, mut count) = (0, 0, 0);
    for y in first_y..(first_y + size).min(h) {
        for x in first_x.saturating_sub(size)..(first_x + size).min(w) {
            if is_arrow(x, y) {
                (sum_x, sum_y, count) = (sum_x + x, sum_y + y, count + 1);
            }
        }
    }
    let middle = |sum: u32| sum as f32 / count as f32;
    Some((middle(sum_x), middle(sum_y)))
}

/// Whether there is an arrow button around this pixel. Bright letters on a dark panel and
/// icons can look like the arrow too, but nothing else has such an outline there.
fn has_left_side(frame: &Frame, x: f32, y: f32, scale: f32) -> bool {
    let columns = x - 19.0 * scale..x - 12.0 * scale;
    let rows = y - 6.0 * scale..y + 6.0 * scale;
    !outlines(frame, columns, rows, -1).is_empty()
}

/// Measures the pins next to the arrow at this pixel. Returns where exactly the middle of
/// the arrow is from left to right, and how many pixels a unit has.
fn measure_pins(frame: &Frame, x: f32, y: f32, guess: f32) -> Option<(f32, f32)> {
    let nearest = |side: f32, slack: f32, outside: i32| {
        let expected = x + side * guess;
        let columns = expected - slack * guess..expected + slack * guess;
        let distance = |outline: &f32| (outline - expected).abs();
        outlines(frame, columns, y..y + 45.0 * guess, outside)
            .into_iter()
            .min_by(|a, b| distance(a).total_cmp(&distance(b)))
    };
    let left = nearest(PINS_LEFT, 5.0, -1)?;
    let right = nearest(PINS_RIGHT, 26.0, 1)?;
    let scale = (right - left) / (PINS_RIGHT - PINS_LEFT);
    Some((right - PINS_RIGHT * scale, scale))
}

/// The columns, in pixels, where these rows have a black line with a brighter one next to
/// it. The game draws both around its panels and buttons, on any background. `outside` is 1
/// for a right side and -1 for a left side.
fn outlines(frame: &Frame, columns: Range<f32>, rows: Range<f32>, outside: i32) -> Vec<f32> {
    let (w, h) = frame.image.dimensions();
    let rows = rows.start.max(0.0) as u32..(rows.end as u32).min(h);
    let brightness = |x: i32| {
        let x = x.clamp(0, w as i32 - 1) as u32;
        let brightest = |y| frame.image.get_pixel(x, y).0.into_iter().max().unwrap_or(0);
        let sum: u32 = rows.clone().map(|y| brightest(y) as u32).sum();
        sum / rows.len().max(1) as u32
    };
    let is_outline = |&x: &i32| {
        let line = brightness(x);
        let inside = [1, 2].map(|d| brightness(x - d * outside));
        line < 20 && inside.into_iter().any(|b| b > line + 25)
    };
    (columns.start as i32..=columns.end as i32)
        .filter(is_outline)
        .map(|x| x as f32)
        .collect()
}

fn is_arrow_blue([r, g, b]: Rgb) -> bool {
    b > 170 && g > 140 && b >= r
}

/// A light blue triangle on a dark square with a black outline.
fn is_arrow_button(frame: &Frame, p: Point) -> bool {
    // Quickly rules out a blue sky.
    let corner = frame.sample(p.offset(-9.0, -9.0));
    if corner.iter().any(|&c| c >= 165) {
        return false;
    }
    // The arrow tilts a little, so only part of the middle has to match.
    if frame.fraction(p.area(-5.0, -5.0, 5.0, 5.0), is_arrow_blue) < 0.35 {
        return false;
    }
    // The right side may be cut off by the edge of the screen.
    let outline = [
        p.area(-20.0, -4.0, -12.0, 4.0),
        p.area(-4.0, -20.0, 4.0, -12.0),
        p.area(-4.0, 12.0, 4.0, 20.0),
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
        let [r, g, b] = frame.sample(p.offset(x, y));
        r.max(g).max(b)
    });
    let darkest = shades.into_iter().fold(255, u8::min);
    let brightest = shades.into_iter().fold(0, u8::max);
    brightest < 165
        && brightest - darkest < 60
        && outline
            .iter()
            // In a 1080p window the outline is only two pixels wide.
            .all(|&side| frame.fraction(side, is_black) > 0.12)
}

/// Whether the game's player list is showing. It can cover the pins and their arrow.
pub fn leaderboard_open(ocr: &Ocr, frame: &Frame) -> Result<bool> {
    // It belongs to Roblox and does not get smaller with the window.
    let left = 2000.0 - (346.0 / frame.scale_x()).max(360.0);
    let area = region(left, 20.0, 2000.0, 330.0);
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
    // OCR leaves out a row now and then. The game says how many there are, so try other
    // sizes until that is right for every pin.
    let mut best = Vec::new();
    let mut most = 0;
    for scale in [3.0, 3.5, 2.5, 4.0] {
        let pins = read_pins(ocr, frame, arrow, scale)?;
        let good = pins.iter().filter(|(pin, _)| pin.consistent()).count();
        if good > 0 && good == pins.len() {
            return Ok(pins);
        }
        if best.is_empty() || good > most {
            (best, most) = (pins, good);
        }
    }
    Ok(best)
}

fn read_pins(ocr: &Ocr, frame: &Frame, arrow: Point, scale: f32) -> Result<Vec<(Pin, Point)>> {
    // The arrow sits at the top of the panel, and the panel is centered on the screen.
    let to_middle = (REF_H / 2.0 - arrow.y) * frame.scale_y() / arrow.scale(frame);
    let bottom = (2.0 * to_middle + 12.0).max(48.0);
    let area = arrow.area(30.0, -12.0, 262.0, bottom);
    let mut pins: Vec<(Pin, Point)> = Vec::new();
    // Where the title of the last header starts. It is the next row that has one.
    let mut expect_title = None;
    // Quests, milestones and other things can be pinned too. Their rows must not be
    // added to the upgrade above them.
    let mut in_upgrade = false;
    let mut all_ready = false;
    for row in rows(ocr.words_scaled(frame, area, Ink::OnDark, scale)?) {
        let text = join(&row);
        // How far the row is below the arrow.
        let y = row[0].y + row[0].h / 2.0 - 12.0;
        if let Some(left) = expect_title {
            let title = without_icon(&row, left);
            if let (Some((pin, point)), false) = (pins.last_mut(), title.is_empty()) {
                pin.name = join(title);
                *point = arrow.offset(92.0, y);
                expect_title = None;
            }
        } else if let Some(left) = indented(&row) {
            all_ready = is_ready_header(&text);
            in_upgrade = all_ready || is_upgrade_header(&text);
            if in_upgrade {
                let pin = Pin {
                    name: String::new(),
                    header: header_counts(&text),
                    requirements: Vec::new(),
                };
                pins.push((pin, pt(0.0, 0.0)));
                expect_title = Some(left);
            }
        } else if in_upgrade
            && let Some((pin, _)) = pins.last_mut()
            && let Some(requirement) = requirement(ocr, frame, &row, arrow.offset(0.0, y))?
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

/// Where a header starts: next to the pin's icon, further right than requirements.
fn indented(row: &[Word]) -> Option<f32> {
    let is_word = |w: &&Word| w.text.chars().filter(|c| c.is_alphabetic()).count() > 1;
    let left = row.iter().find(is_word)?.x;
    (left > 40.0 && left < 80.0).then_some(left)
}

/// The part of a row that starts at `left`. OCR can take the pin's icon for a character, such
/// as the drop of Time Bleed for a "4".
fn without_icon(row: &[Word], left: f32) -> &[Word] {
    let icon = row.iter().take_while(|w| w.x + w.w / 2.0 < left).count();
    &row[icon..]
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

/// `start` is where the arrow would be if it were on this row.
fn requirement(
    ocr: &Ocr,
    frame: &Frame,
    row: &[Word],
    start: Point,
) -> Result<Option<Requirement>> {
    let name: Vec<Word> = row
        .iter()
        .filter(|w| w.x < 100.0 && w.text.chars().any(char::is_alphabetic))
        .cloned()
        .collect();
    if name.is_empty() {
        return Ok(None);
    }
    let area = start.area(137.0, -11.0, 254.0, 11.0);
    let green = frame.fraction(area, is_ready_green);
    let red = frame.fraction(area, is_missing_red);
    if green.max(red) < 0.01 {
        return Ok(None);
    }
    let ready = green > red;
    let mut amount = None;
    // OCR misses numbers like "0 / 1" at some sizes, so try a few.
    for scale in [3.0, 4.0, 2.5, 5.0] {
        // A ready row starts with a tick, which is not part of the number.
        let readings = ocr.short_text(frame, area, Ink::OnDark, ready, scale)?;
        amount = agreed(&readings)
            .and_then(|text| parse::have_need(&text))
            .filter(|(have, need)| (have >= need) == ready);
        if amount.is_some() {
            break;
        }
    }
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

/// Reads a currency two ways, because scenery behind the text can spoil either one. If the
/// readings contradict each other, tries other sizes until both ways agree.
fn currency(ocr: &Ocr, frame: &Frame, area: Region, color: Rgb) -> Result<Option<f64>> {
    let read = |scale| -> Result<[Option<f64>; 2]> {
        let value = |ink| -> Result<Option<f64>> {
            let rows = rows(ocr.words_scaled(frame, area, ink, scale)?);
            let mut words = rows.iter().flatten();
            Ok(words.find_map(|word| parse::amount(&word.text)))
        };
        Ok([value(Ink::OnDark)?, value(Ink::Color(color))?])
    };
    match read(3.0)? {
        [Some(a), Some(b)] if a == b => return Ok(Some(a)),
        [Some(value), None] | [None, Some(value)] => return Ok(Some(value)),
        _ => {}
    }
    for scale in [2.5, 3.5, 4.0] {
        if let [Some(a), Some(b)] = read(scale)?
            && a == b
        {
            return Ok(Some(a));
        }
    }
    Ok(None)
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
        currency(
            ocr,
            frame,
            frame.menu(92.0, 575.0, 330.0, 625.0),
            MONEY_GREEN,
        )?,
        currency(ocr, frame, frame.menu(82.0, 645.0, 260.0, 692.0), GEM_BLUE)?,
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

/// `None` also for a misread time, which is one that the shop cannot show.
pub fn restock_seconds(ocr: &Ocr, frame: &Frame) -> Result<Option<u32>> {
    let text = ocr.text(frame, shop_region(260.0, 185.0, 380.0, 242.0), Ink::White)?;
    Ok(parse::clock(&text).filter(|&seconds| seconds <= RESTOCK))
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

#[cfg(test)]
mod tests {
    use super::*;

    fn row(words: &[(&str, f32, f32)]) -> Vec<Word> {
        let word = |&(text, x, w): &(&str, f32, f32)| Word {
            text: text.into(),
            x,
            y: 0.0,
            w,
            h: 10.0,
        };
        words.iter().map(word).collect()
    }

    #[test]
    fn the_icon_is_not_part_of_the_title() {
        let header = row(&[("Upgrade", 53.0, 52.0), ("4", 110.0, 8.0)]);
        let left = indented(&header).unwrap();
        let title = |words: &[(&str, f32, f32)]| join(without_icon(&row(words), left));
        // What OCR read in a real screenshot. The "4" is the icon.
        let icon = ("4", 9.0, 30.0);
        assert_eq!(
            title(&[icon, ("Time", 53.0, 47.0), ("Bleed", 106.0, 54.0)]),
            "Time Bleed"
        );
        assert_eq!(title(&[icon]), "");
        // A number that belongs to the name stays.
        assert_eq!(
            title(&[("4", 52.5, 8.0), ("Leaves", 64.0, 50.0)]),
            "4 Leaves"
        );
    }
}
