//! Finds the game's big outlined letters on any background, one glyph at a time.
//!
//! Every such letter is bright and has a dark outline, so it is a bright patch with
//! something darker all around it. The scene behind it is not.

use crate::frame::{Frame, Region};
use image::{GrayImage, Luma, imageops};

/// One separate patch of ink, in pixels of `Lettering::ink`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Glyph {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

impl Glyph {
    pub fn bottom(&self) -> u32 {
        self.y + self.h
    }
}

pub struct Lettering {
    /// 255 = letter, 0 = anything else.
    pub ink: GrayImage,
    /// From left to right.
    pub glyphs: Vec<Glyph>,
    /// Pixels per reference unit.
    pub scale: f32,
}

/// Brighter than this may be part of a letter.
const BRIGHT: u8 = 140;
/// How far around a letter to look for its outline, in pixels.
const RINGS: u32 = 4;

struct Patch {
    l: u32,
    t: u32,
    r: u32,
    b: u32,
    light: u64,
    pixels: u64,
    ring_light: u64,
    ring_pixels: u64,
}

/// `tallest` is the height of the tallest letter to expect, in reference units.
pub fn find(frame: &Frame, area: Region, scale: f32, tallest: f32) -> Lettering {
    let w = ((area.r - area.l) * scale) as u32;
    let h = ((area.b - area.t) * scale) as u32;
    let crop = imageops::resize(&frame.crop(area), w, h, imageops::FilterType::CatmullRom);
    let light = GrayImage::from_fn(w, h, |x, y| {
        Luma([crop.get_pixel(x, y).0.into_iter().max().unwrap_or(0)])
    });

    let at = |x: u32, y: u32| (y * w + x) as usize;
    let neighbors = |x: u32, y: u32| {
        let (left, top) = (x.saturating_sub(1), y.saturating_sub(1));
        let (right, bottom) = ((x + 1).min(w - 1), (y + 1).min(h - 1));
        (top..=bottom).flat_map(move |y| (left..=right).map(move |x| (x, y)))
    };

    // Number every bright patch. 0 means none.
    let mut owner = vec![0u32; (w * h) as usize];
    let mut patches: Vec<Patch> = Vec::new();
    let mut edge = Vec::new();
    let mut open = Vec::new();
    for (x, y, p) in light.enumerate_pixels() {
        if p.0[0] <= BRIGHT || owner[at(x, y)] != 0 {
            continue;
        }
        let number = patches.len() as u32 + 1;
        let mut patch = Patch {
            l: x,
            t: y,
            r: x,
            b: y,
            light: 0,
            pixels: 0,
            ring_light: 0,
            ring_pixels: 0,
        };
        owner[at(x, y)] = number;
        open.push((x, y));
        while let Some((x, y)) = open.pop() {
            patch.l = patch.l.min(x);
            patch.r = patch.r.max(x);
            patch.t = patch.t.min(y);
            patch.b = patch.b.max(y);
            patch.light += u64::from(light.get_pixel(x, y).0[0]);
            patch.pixels += 1;
            let mut on_edge = false;
            for (x, y) in neighbors(x, y) {
                if light.get_pixel(x, y).0[0] <= BRIGHT {
                    on_edge = true;
                } else if owner[at(x, y)] == 0 {
                    owner[at(x, y)] = number;
                    open.push((x, y));
                }
            }
            if on_edge {
                edge.push((x, y));
            }
        }
        patches.push(patch);
    }

    // Grow all patches a bit, and see how bright it is right around each one.
    let mut grown = owner.clone();
    for ring in 1..=RINGS {
        let mut next = Vec::new();
        for (x, y) in edge {
            let number = grown[at(x, y)];
            for (x, y) in neighbors(x, y) {
                if grown[at(x, y)] != 0 {
                    continue;
                }
                grown[at(x, y)] = number;
                next.push((x, y));
                // The first ring is where the letter blends into its outline.
                if ring > 1 {
                    let patch = &mut patches[number as usize - 1];
                    patch.ring_light += u64::from(light.get_pixel(x, y).0[0]);
                    patch.ring_pixels += 1;
                }
            }
        }
        edge = next;
    }

    let is_letter = |p: &Patch| {
        let inside = p.l > 0 && p.t > 0 && p.r < w - 1 && p.b < h - 1;
        let size = (p.b - p.t + 1) as f32;
        let ring = p.ring_light as f32 / p.ring_pixels.max(1) as f32;
        let fits = size <= tallest * scale && size >= 4.0 * scale;
        inside && fits && ring < 0.5 * (p.light as f32 / p.pixels as f32)
    };
    let kept: Vec<bool> = patches.iter().map(is_letter).collect();
    let keep = |number: u32| number != 0 && kept[number as usize - 1];
    let ink = GrayImage::from_fn(w, h, |x, y| {
        // Including the soft edge, which makes the letters easier to read.
        let near = keep(owner[at(x, y)]) || neighbors(x, y).any(|(x, y)| keep(owner[at(x, y)]));
        let v = f32::from(light.get_pixel(x, y).0[0]);
        Luma([if near {
            ((v - 90.0) / 90.0 * 255.0).clamp(0.0, 255.0) as u8
        } else {
            0
        }])
    });
    let mut glyphs: Vec<Glyph> = patches
        .iter()
        .zip(&kept)
        .filter(|(_, kept)| **kept)
        .map(|(p, _)| Glyph {
            x: p.l,
            y: p.t,
            w: p.r - p.l + 1,
            h: p.b - p.t + 1,
        })
        .collect();
    glyphs.sort_by_key(|g| g.x);
    Lettering { ink, glyphs, scale }
}
