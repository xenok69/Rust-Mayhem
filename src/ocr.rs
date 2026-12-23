//! Text recognition with the OCR engine built into Windows.

use crate::frame::{Frame, Region, Rgb};
use crate::lettering::{Glyph, Lettering};
use anyhow::{Context, Result};
use image::{GrayImage, Luma, imageops};
use windows::Globalization::Language;
use windows::Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap};
use windows::Media::Ocr::OcrEngine;
use windows::Storage::Streams::DataWriter;
use windows::core::HSTRING;

/// The macro reads the game with this language, whatever language Windows is in.
pub const LANGUAGE: &str = "en-US";

/// How to separate the text from what is behind it.
#[derive(Debug, Clone, Copy)]
pub enum Ink {
    /// Text of any color on a dark panel.
    OnDark,
    /// White text on a colored button or on the scene.
    White,
    /// Text of one known color.
    Color(Rgb),
}

/// One word, positioned in reference units relative to the region's top left.
#[derive(Debug, Clone)]
pub struct Word {
    pub text: String,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

/// Cheap to clone, because all copies share one engine.
#[derive(Clone)]
pub struct Ocr {
    engine: OcrEngine,
}

impl Ocr {
    pub fn new() -> Result<Self> {
        let language = Language::CreateLanguage(&HSTRING::from(LANGUAGE))?;
        let engine = OcrEngine::TryCreateFromLanguage(&language)
            .context("the English (US) language pack is not installed")?;
        Ok(Self { engine })
    }

    /// Whether the language pack is installed.
    pub fn is_available() -> bool {
        Self::new().is_ok()
    }

    pub fn words(&self, frame: &Frame, area: Region, ink: Ink) -> Result<Vec<Word>> {
        // Three output pixels per reference unit keeps the text at a readable size.
        self.words_scaled(frame, area, ink, 3.0)
    }

    pub fn words_scaled(
        &self,
        frame: &Frame,
        area: Region,
        ink: Ink,
        scale: f32,
    ) -> Result<Vec<Word>> {
        const PAD: u32 = 24;
        let w = ((area.r - area.l) * scale) as u32;
        let h = ((area.b - area.t) * scale) as u32;
        let crop = imageops::resize(&frame.crop(area), w, h, imageops::FilterType::CatmullRom);

        let mut page = GrayImage::from_pixel(w + 2 * PAD, h + 2 * PAD, Luma([255]));
        for (x, y, p) in crop.enumerate_pixels() {
            page.put_pixel(x + PAD, y + PAD, Luma([255 - ink_level(p.0, ink)]));
        }

        self.recognize(&page, scale, PAD)
    }

    /// Reads one short number such as "3 / 1". The engine ignores text that short,
    /// so the number is repeated side by side; each entry is one reading of it.
    pub fn short_text(
        &self,
        frame: &Frame,
        area: Region,
        ink: Ink,
        skip_first_glyph: bool,
    ) -> Result<Vec<String>> {
        const COPIES: u32 = 4;
        const PAD: u32 = 24;
        let scale = 3.0;
        let w = ((area.r - area.l) * scale) as u32;
        let h = ((area.b - area.t) * scale) as u32;
        let crop = imageops::resize(&frame.crop(area), w, h, imageops::FilterType::CatmullRom);
        let line = GrayImage::from_fn(w, h, |x, y| {
            Luma([255 - ink_level(crop.get_pixel(x, y).0, ink)])
        });

        let has_ink = |x: u32| (0..h).any(|y| line.get_pixel(x, y).0[0] < 110);
        let Some(mut left) = (0..w).find(|&x| has_ink(x)) else {
            return Ok(Vec::new());
        };
        if skip_first_glyph {
            let Some(gap) = (left..w).find(|&x| !has_ink(x)) else {
                return Ok(Vec::new());
            };
            let Some(next) = (gap..w).find(|&x| has_ink(x)) else {
                return Ok(Vec::new());
            };
            left = next;
        }
        let right = (left..w).rev().find(|&x| has_ink(x)).unwrap_or(left);
        let left = left.saturating_sub(2);
        let glyphs = imageops::crop_imm(&line, left, 0, (right + 3).min(w) - left, h).to_image();

        let step = glyphs.width() + h;
        let mut page = GrayImage::from_pixel(step * COPIES + 2 * PAD, h + 2 * PAD, Luma([255]));
        for i in 0..COPIES {
            imageops::replace(&mut page, &glyphs, (PAD + i * step) as i64, PAD as i64);
        }
        let mut readings = vec![String::new(); COPIES as usize];
        for word in self.recognize(&page, 1.0, PAD)? {
            let i = ((word.x + word.w / 2.0).max(0.0) as u32 / step).min(COPIES - 1);
            readings[i as usize].push_str(&word.text);
        }
        readings.retain(|r| !r.is_empty());
        Ok(readings)
    }

    /// Reads outlined letters that were already separated from the scene.
    pub fn letters(&self, letters: &Lettering) -> Result<Vec<Word>> {
        const PAD: u32 = 24;
        let (w, h) = letters.ink.dimensions();
        let mut page = GrayImage::from_pixel(w + 2 * PAD, h + 2 * PAD, Luma([255]));
        for (x, y, p) in letters.ink.enumerate_pixels() {
            page.put_pixel(x + PAD, y + PAD, Luma([255 - p.0[0]]));
        }
        self.recognize(&page, letters.scale, PAD)
    }

    /// Reads a row of digits, given as separate glyphs. The engine is bad at long numbers,
    /// so each row is laid out again with more space, several times below each other.
    /// Every entry is one reading that has a digit for each glyph.
    pub fn digits(&self, letters: &Lettering, glyphs: &[Glyph]) -> Result<Vec<String>> {
        const PAD: u32 = 24;
        const SPACES: [u32; 3] = [4, 8, 14];
        let Some(tall) = glyphs.iter().map(|g| g.h).max() else {
            return Ok(Vec::new());
        };
        let mut readings = Vec::new();
        for space in SPACES {
            let width: u32 = glyphs.iter().map(|g| g.w + space).sum();
            let mut page = GrayImage::from_pixel(width + 2 * PAD, tall + 2 * PAD, Luma([255]));
            let mut left = PAD;
            for g in glyphs {
                for (x, y) in (0..g.h).flat_map(|y| (0..g.w).map(move |x| (x, y))) {
                    let ink = letters.ink.get_pixel(g.x + x, g.y + y).0[0];
                    page.put_pixel(left + x, PAD + tall - g.h + y, Luma([255 - ink]));
                }
                left += g.w + space;
            }
            for zoom in [1, 2] {
                let page = imageops::resize(
                    &page,
                    page.width() * zoom,
                    page.height() * zoom,
                    imageops::FilterType::CatmullRom,
                );
                let words = self.recognize(&page, 1.0, 0)?;
                let text: String = words.iter().map(|w| w.text.as_str()).collect();
                let digits: Option<String> = text.chars().map(as_digit).collect();
                readings.extend(digits.filter(|d| d.len() == glyphs.len()));
            }
        }
        Ok(readings)
    }

    fn recognize(&self, page: &GrayImage, scale: f32, pad: u32) -> Result<Vec<Word>> {
        let writer = DataWriter::new()?;
        writer.WriteBytes(page.as_raw())?;
        let bitmap = SoftwareBitmap::CreateCopyFromBuffer(
            &writer.DetachBuffer()?,
            BitmapPixelFormat::Gray8,
            page.width() as i32,
            page.height() as i32,
        )?;
        let result = self.engine.RecognizeAsync(&bitmap)?.join()?;

        let mut words = Vec::new();
        for line in result.Lines()? {
            for word in line.Words()? {
                let b = word.BoundingRect()?;
                words.push(Word {
                    text: word.Text()?.to_string_lossy(),
                    x: (b.X - pad as f32) / scale,
                    y: (b.Y - pad as f32) / scale,
                    w: b.Width / scale,
                    h: b.Height / scale,
                });
            }
        }
        Ok(words)
    }

    /// All text in a region as one string, in reading order.
    pub fn text(&self, frame: &Frame, area: Region, ink: Ink) -> Result<String> {
        let rows = rows(self.words(frame, area, ink)?);
        Ok(rows.iter().map(|r| join(r)).collect::<Vec<_>>().join(" "))
    }
}

/// A digit, or a letter that the engine confuses with one.
pub fn as_digit(c: char) -> Option<char> {
    Some(match c {
        '0'..='9' => c,
        'O' | 'o' | 'D' | 'Q' => '0',
        'I' | 'l' | 'i' | '|' | '!' => '1',
        'Z' | 'z' => '2',
        'S' | 's' => '5',
        'G' | 'b' => '6',
        'B' => '8',
        _ => return None,
    })
}

/// 0 = background, 255 = text.
fn ink_level([r, g, b]: Rgb, ink: Ink) -> u8 {
    let stretch = |v: f32, lo: f32, hi: f32| ((v - lo) / (hi - lo) * 255.0).clamp(0.0, 255.0) as u8;
    match ink {
        Ink::OnDark => stretch(r.max(g).max(b) as f32, 90.0, 210.0),
        Ink::White => stretch(r.min(g).min(b) as f32, 150.0, 235.0),
        Ink::Color(c) => {
            let distance = [r, g, b]
                .iter()
                .zip(c)
                .map(|(a, b)| a.abs_diff(b) as f32)
                .fold(0.0, f32::max);
            255 - stretch(distance, 40.0, 110.0)
        }
    }
}

/// Groups words into visual rows, top to bottom and left to right.
pub fn rows(mut words: Vec<Word>) -> Vec<Vec<Word>> {
    let mid = |w: &Word| w.y + w.h / 2.0;
    words.sort_by(|a, b| mid(a).total_cmp(&mid(b)));
    let mut rows: Vec<Vec<Word>> = Vec::new();
    for word in words {
        match rows.last_mut() {
            Some(row) if (mid(&word) - mid(&row[0])).abs() < 8.0 => row.push(word),
            _ => rows.push(vec![word]),
        }
    }
    for row in &mut rows {
        row.sort_by(|a, b| a.x.total_cmp(&b.x));
    }
    rows
}

pub fn join(words: &[Word]) -> String {
    words
        .iter()
        .map(|w| w.text.as_str())
        .collect::<Vec<_>>()
        .join(" ")
}
