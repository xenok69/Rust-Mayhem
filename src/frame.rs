//! A captured game frame, addressed in a fixed reference space.
//!
//! Every position in this project is written in the coordinates of the original
//! 2000x1064 screenshots and scaled to whatever size the window really is.

use anyhow::{Context, Result};
use image::RgbImage;
use std::path::Path;

pub const REF_W: f32 = 2000.0;
pub const REF_H: f32 = 1064.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Point {
    pub x: f32,
    pub y: f32,
}

pub const fn pt(x: f32, y: f32) -> Point {
    Point { x, y }
}

/// Left, top, right, bottom in reference coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Region {
    pub l: f32,
    pub t: f32,
    pub r: f32,
    pub b: f32,
}

pub const fn region(l: f32, t: f32, r: f32, b: f32) -> Region {
    Region { l, t, r, b }
}

impl Region {
    pub fn contains(&self, p: Point) -> bool {
        p.x >= self.l && p.x <= self.r && p.y >= self.t && p.y <= self.b
    }
}

pub type Rgb = [u8; 3];

pub fn close(a: Rgb, b: Rgb, tolerance: u8) -> bool {
    a.iter().zip(b).all(|(x, y)| x.abs_diff(y) <= tolerance)
}

pub struct Frame {
    pub image: RgbImage,
}

impl Frame {
    pub fn new(image: RgbImage) -> Self {
        Self { image }
    }

    pub fn open(path: &Path) -> Result<Self> {
        let image = image::open(path).with_context(|| format!("opening {}", path.display()))?;
        Ok(Self::new(image.to_rgb8()))
    }

    pub fn scale_x(&self) -> f32 {
        self.image.width() as f32 / REF_W
    }

    pub fn scale_y(&self) -> f32 {
        self.image.height() as f32 / REF_H
    }

    pub fn to_pixels(&self, p: Point) -> (i32, i32) {
        (
            (p.x * self.scale_x()).round() as i32,
            (p.y * self.scale_y()).round() as i32,
        )
    }

    fn bounds(&self, r: Region) -> (u32, u32, u32, u32) {
        let (w, h) = self.image.dimensions();
        let l = ((r.l * self.scale_x()).max(0.0) as u32).min(w - 1);
        let t = ((r.t * self.scale_y()).max(0.0) as u32).min(h - 1);
        let right = ((r.r * self.scale_x()).ceil().max(0.0) as u32).clamp(l + 1, w);
        let bottom = ((r.b * self.scale_y()).ceil().max(0.0) as u32).clamp(t + 1, h);
        (l, t, right, bottom)
    }

    pub fn crop(&self, r: Region) -> RgbImage {
        let (l, t, right, bottom) = self.bounds(r);
        image::imageops::crop_imm(&self.image, l, t, right - l, bottom - t).to_image()
    }

    /// Average color of a small square, so one odd pixel cannot fool a check.
    pub fn sample(&self, p: Point) -> Rgb {
        let (l, t, r, b) = self.bounds(region(p.x - 3.0, p.y - 3.0, p.x + 3.0, p.y + 3.0));
        let mut sum = [0u32; 3];
        for y in t..b {
            for x in l..r {
                for (s, c) in sum.iter_mut().zip(self.image.get_pixel(x, y).0) {
                    *s += c as u32;
                }
            }
        }
        let n = (r - l) * (b - t);
        sum.map(|s| (s / n) as u8)
    }

    /// Share (0..=1) of pixels in a region that satisfy a color test.
    pub fn fraction(&self, area: Region, test: impl Fn(Rgb) -> bool) -> f32 {
        let (l, t, r, b) = self.bounds(area);
        let mut hits = 0u32;
        for y in t..b {
            for x in l..r {
                hits += test(self.image.get_pixel(x, y).0) as u32;
            }
        }
        hits as f32 / ((r - l) * (b - t)) as f32
    }
}
