//! Reads the upgrade tree by color: every node sits on a fixed hex grid.

use crate::frame::{Frame, Point, Region, Rgb, close, pt, region};
use crate::hud::Pin;
use crate::ocr::{Ink, Ocr, join, rows};
use anyhow::Result;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NodeState {
    Owned,
    /// Owned node of the lighter "biome" style (Rain, Hell, Void, ...).
    OwnedBiome,
    /// Yellow node that leads to another tree.
    SubTree,
    /// Revealed but not bought yet.
    Available,
    /// Shown as "?".
    Hidden,
}

/// `q` counts columns right of Start, `r` counts half rows below it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Node {
    pub q: i32,
    pub r: i32,
    pub state: NodeState,
}

const START: Point = pt(998.0, 531.0);
/// The middle of the screen, where the tree opens on Start or on a clicked pin.
pub const CENTER: Point = pt(1000.0, 537.0);
const COLUMN: f32 = 81.5;
const HALF_ROW: f32 = 47.0;

impl Node {
    pub fn point(&self) -> Point {
        position(self.q, self.r)
    }
}

pub fn position(q: i32, r: i32) -> Point {
    pt(START.x + q as f32 * COLUMN, START.y + r as f32 * HALF_ROW)
}

fn classify(color: Rgb) -> Option<NodeState> {
    [
        ([120, 167, 245], NodeState::Owned),
        ([163, 198, 240], NodeState::OwnedBiome),
        ([233, 222, 137], NodeState::SubTree),
        ([141, 156, 201], NodeState::Available),
        ([53, 72, 120], NodeState::Hidden),
    ]
    .into_iter()
    .find(|(c, _)| close(color, *c, 14))
    .map(|(_, state)| state)
}

/// Finds the visible nodes. Rows hidden behind the currency bar or the bottom
/// buttons are skipped.
pub fn scan(frame: &Frame) -> Vec<Node> {
    let mut nodes = Vec::new();
    for r in -8..=7 {
        for q in -12..=12 {
            if (q + r) % 2 != 0 {
                continue;
            }
            let p = position(q, r);
            // Both sides must agree, which rejects background and half-covered nodes.
            let left = classify(frame.sample(pt(p.x - 32.0, p.y - 5.0)));
            let right = classify(frame.sample(pt(p.x + 32.0, p.y - 5.0)));
            if let (Some(a), Some(b)) = (left, right)
                && a == b
            {
                nodes.push(Node { q, r, state: a });
            }
        }
    }
    nodes
}

/// How far the tree is zoomed in, measured from the node in the middle of the screen.
/// 1 is the zoom that `scan` works with. `None` if no node is there.
fn centered_zoom(frame: &Frame) -> Option<f32> {
    const HALF_WIDTH: f32 = 43.5;
    // White, or green when the upgrade is affordable. The fill is too blue to match.
    let is_outline = |[r, g, b]: Rgb| r.max(g) > 170 && b <= r.saturating_add(25);
    let is_background = |c: Rgb| c.iter().all(|&c| c < 75);
    // The outline is where a bright line is followed by the background. Letters and icons
    // have a blue edge instead.
    let edge = |side: f32| {
        (20..300).map(|d| d as f32).find(|d| {
            let at = |from: f32, to: f32| {
                let (a, b) = (CENTER.x + side * (d + from), CENTER.x + side * (d + to));
                region(a.min(b), CENTER.y - 1.0, a.max(b), CENTER.y + 1.0)
            };
            frame.fraction(at(-0.5, 0.5), is_outline) > 0.3
                && frame.fraction(at(3.5, 5.0), is_background) > 0.9
        })
    };
    let (left, right) = (edge(-1.0)?, edge(1.0)?);
    ((left - right).abs() < 8.0).then(|| (left + right) / 2.0 / HALF_WIDTH)
}

/// The state of the node in the middle of the screen, where the game puts an upgrade when
/// its pin is clicked. `None` means there is no node, or one with a look I do not know.
pub fn centered(frame: &Frame) -> Option<NodeState> {
    let zoom = centered_zoom(frame)?;
    // The node can be a few pixels to the side.
    [0.0, 4.0, -4.0].into_iter().find_map(|shift| {
        let at = |x: f32| {
            let p = pt(CENTER.x + (shift + x) * zoom, CENTER.y - 5.0 * zoom);
            classify(frame.sample(p))
        };
        at(-32.0).filter(|&left| at(32.0) == Some(left))
    })
}

/// Whether the upgrade in the middle of the screen is this pin and not bought yet.
pub fn centered_pin(ocr: &Ocr, frame: &Frame, pin: &Pin) -> Result<bool> {
    let buyable = matches!(centered(frame), None | Some(NodeState::Available));
    match centered_zoom(frame) {
        Some(zoom) if buyable => shows_pin(ocr, frame, CENTER, zoom, pin),
        _ => Ok(false),
    }
}

/// Whether the node at this point has a pushpin and the pin's name or price.
pub fn shows_pin(ocr: &Ocr, frame: &Frame, p: Point, zoom: f32, pin: &Pin) -> Result<bool> {
    if !has_pushpin(frame, p, zoom) {
        return Ok(false);
    }
    if reads_name(ocr, frame, p, zoom, &pin.name)? {
        return Ok(true);
    }
    // Long names are too small to read, but the price below them is not.
    let money = pin.requirements.iter().find(|r| r.name == "Money");
    match money.and_then(|r| r.amount) {
        Some((_, price)) => reads_price(ocr, frame, p, zoom, price),
        None => Ok(false),
    }
}

/// An area around a node, given as offsets at zoom 1.
fn around(p: Point, zoom: f32, l: f32, t: f32, r: f32, b: f32) -> Region {
    region(
        p.x + l * zoom,
        p.y + t * zoom,
        p.x + r * zoom,
        p.y + b * zoom,
    )
}

fn has_pushpin(frame: &Frame, p: Point, zoom: f32) -> bool {
    let corner = around(p, zoom, 14.0, -42.0, 36.0, -18.0);
    frame.fraction(corner, |[r, g, b]| r > 170 && g < 90 && b < 110) > 0.02
}

fn reads_name(ocr: &Ocr, frame: &Frame, p: Point, zoom: f32, name: &str) -> Result<bool> {
    // With some room, because the node can be a few pixels off.
    let area = around(p, zoom, -38.0, -8.0, 38.0, 14.0);
    for scale in [4.0, 6.0] {
        let rows = rows(ocr.words_scaled(frame, area, Ink::White, scale / zoom)?);
        // Exact apart from case: "Luck I" and "Luck II" are different upgrades.
        if rows.iter().any(|r| join(r).eq_ignore_ascii_case(name)) {
            return Ok(true);
        }
    }
    Ok(false)
}

fn reads_price(ocr: &Ocr, frame: &Frame, p: Point, zoom: f32, price: f64) -> Result<bool> {
    let wanted = short_number(price);
    // The node can be a few pixels lower or higher, so try a few lines.
    for shift in [0.0, 5.0, -4.0] {
        let area = around(p, zoom, -24.0, 8.0 + shift, 30.0, 20.0 + shift);
        for ink in [Ink::OnDark, Ink::Color([165, 250, 90])] {
            for scale in [4.0, 6.0, 8.0] {
                let text = join(&ocr.words_scaled(frame, area, ink, scale / zoom)?).to_uppercase();
                // The money icon in front of the price is often read as a dot or a zero.
                if let Some(noise) = text.strip_suffix(&wanted)
                    && !noise.contains(|c: char| c.is_ascii_digit() && c != '0')
                {
                    return Ok(true);
                }
            }
        }
    }
    Ok(false)
}

/// 390000 -> "390K", 19800 -> "19.8K"
fn short_number(value: f64) -> String {
    for (size, suffix) in [(1e12, "T"), (1e9, "B"), (1e6, "M"), (1e3, "K")] {
        if value >= size {
            return format!("{}{suffix}", (value / size * 1000.0).round() / 1000.0);
        }
    }
    value.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_numbers() {
        assert_eq!(short_number(390_000.0), "390K");
        assert_eq!(short_number(19_800.0), "19.8K");
        assert_eq!(short_number(1_250_000.0), "1.25M");
        assert_eq!(short_number(500.0), "500");
    }
}
