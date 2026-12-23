//! A captured game frame, addressed in a fixed reference space.
//!
//! Every position in this project is written in the coordinates of the original
//! 2000x1064 screenshots and scaled to whatever size the window really is.
//!
//! Most of the game is laid out over the whole window. The crate shop starts below Roblox's
//! top bar instead, which has the same height in pixels in every window. So the smaller the
//! window, the further down the shop begins. Its positions are made with `shop_pt` and
//! `shop_region`, which take care of that.

use anyhow::{Context, Result};
use image::RgbImage;
use std::path::Path;

pub const REF_W: f32 = 2000.0;
pub const REF_H: f32 = 1064.0;

/// The height of Roblox's top bar in pixels.
const TOP_BAR: f32 = 58.0;
/// The original screenshots were made in a window of this width, and then made smaller.
const ORIGINAL_W: f32 = 2560.0;
/// The top bar in reference coordinates.
const REF_TOP_BAR: f32 = TOP_BAR * REF_W / ORIGINAL_W;

/// What a position is relative to.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Layout {
    Window,
    BelowTopBar,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Point {
    pub x: f32,
    pub y: f32,
    layout: Layout,
}

pub const fn pt(x: f32, y: f32) -> Point {
    let layout = Layout::Window;
    Point { x, y, layout }
}

/// A point in the crate shop.
pub const fn shop_pt(x: f32, y: f32) -> Point {
    let layout = Layout::BelowTopBar;
    Point { x, y, layout }
}

/// Left, top, right, bottom in reference coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Region {
    pub l: f32,
    pub t: f32,
    pub r: f32,
    pub b: f32,
    layout: Layout,
}

pub const fn region(l: f32, t: f32, r: f32, b: f32) -> Region {
    let layout = Layout::Window;
    Region { l, t, r, b, layout }
}

/// An area in the crate shop.
pub const fn shop_region(l: f32, t: f32, r: f32, b: f32) -> Region {
    let layout = Layout::BelowTopBar;
    Region { l, t, r, b, layout }
}

impl Region {
    /// The area that reaches this far to each side of a point.
    pub fn around(p: Point, x: f32, y: f32) -> Self {
        Self {
            l: p.x - x,
            t: p.y - y,
            r: p.x + x,
            b: p.y + y,
            layout: p.layout,
        }
    }

    pub fn contains(&self, p: Point) -> bool {
        p.x >= self.l && p.x <= self.r && p.y >= self.t && p.y <= self.b
    }
}

pub type Rgb = [u8; 3];

pub fn close(a: Rgb, b: Rgb, tolerance: u8) -> bool {
    a.iter().zip(b).all(|(x, y)| x.abs_diff(y) <= tolerance)
}

#[derive(Clone)]
pub struct Frame {
    pub image: RgbImage,
    /// The height of the top bar in this picture.
    top_bar: f32,
}

impl Frame {
    pub fn new(image: RgbImage) -> Self {
        let top_bar = TOP_BAR;
        Self { image, top_bar }
    }

    /// For a picture that was made smaller after it was taken in a window of the original
    /// size, such as the first screenshots.
    pub fn shrunk(image: RgbImage) -> Self {
        let top_bar = TOP_BAR * image.width() as f32 / ORIGINAL_W;
        Self { image, top_bar }
    }

    pub fn open(path: &Path) -> Result<Self> {
        let image = image::open(path).with_context(|| format!("opening {}", path.display()))?;
        Ok(Self::new(image.to_rgb8()))
    }

    pub fn scale_x(&self) -> f32 {
        self.image.width() as f32 / REF_W
    }

    fn pixel_y(&self, y: f32, layout: Layout) -> f32 {
        let height = self.image.height() as f32;
        match layout {
            Layout::Window => y * height / REF_H,
            Layout::BelowTopBar => {
                let scale = (height - self.top_bar) / (REF_H - REF_TOP_BAR);
                self.top_bar + (y - REF_TOP_BAR) * scale
            }
        }
    }

    pub fn to_pixels(&self, p: Point) -> (i32, i32) {
        (
            (p.x * self.scale_x()).round() as i32,
            self.pixel_y(p.y, p.layout).round() as i32,
        )
    }

    fn bounds(&self, r: Region) -> (u32, u32, u32, u32) {
        let (w, h) = self.image.dimensions();
        let l = ((r.l * self.scale_x()).max(0.0) as u32).min(w - 1);
        let t = (self.pixel_y(r.t, r.layout).max(0.0) as u32).min(h - 1);
        let right = ((r.r * self.scale_x()).ceil().max(0.0) as u32).clamp(l + 1, w);
        let bottom = (self.pixel_y(r.b, r.layout).ceil().max(0.0) as u32).clamp(t + 1, h);
        (l, t, right, bottom)
    }

    pub fn crop(&self, r: Region) -> RgbImage {
        let (l, t, right, bottom) = self.bounds(r);
        image::imageops::crop_imm(&self.image, l, t, right - l, bottom - t).to_image()
    }

    /// Average color of a small square, so one odd pixel cannot fool a check.
    pub fn sample(&self, p: Point) -> Rgb {
        let (l, t, r, b) = self.bounds(Region::around(p, 3.0, 3.0));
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
