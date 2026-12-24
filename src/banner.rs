//! Reads the big texts of the game: "... JUST SPAWNED FOR ... [1/6,666,666]" in a cutscene,
//! the worker that comes out of a crate, and the biome on a loading screen.

use crate::frame::{Frame, Region, region};
use crate::lettering::{self, Glyph, Lettering};
use crate::ocr::{Ink, Ocr, Word, as_digit, join, rows};
use crate::parse;
use anyhow::Result;
use serde::Serialize;
use std::fmt;

/// What one look at the banner of a cutscene showed. A shine keeps moving over the text and
/// hides a part of it, so any of this can be missing.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Banner {
    pub block: Option<String>,
    /// 6666666 for "[1/6,666,666]".
    pub rarity: Option<u64>,
}

/// The worker that came out of a crate: "Camper", "Rare", 6 for "1 in 6".
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Worker {
    pub name: String,
    pub tier: Option<String>,
    pub chance: u64,
}

/// "Camper (Rare, 1 in 6)"
impl fmt::Display for Worker {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{} (", self.name)?;
        if let Some(tier) = &self.tier {
            write!(f, "{tier}, ")?;
        }
        write!(f, "1 in {})", with_commas(self.chance))
    }
}

const BANNER: Region = region(0.0, 890.0, 2000.0, 1055.0);
const WORKER: Region = region(500.0, 850.0, 1500.0, 1015.0);
/// The biome in the middle of a loading screen, next to its icon.
const BIOME: Region = region(300.0, 330.0, 1900.0, 560.0);
/// "Loading Overworld (915/915)"
const LOADING: Region = region(400.0, 1000.0, 1600.0, 1060.0);

/// `None` if there is no such text.
pub fn banner(ocr: &Ocr, frame: &Frame) -> Result<Option<Banner>> {
    let letters = lettering::find(frame, BANNER, 1.5, 70.0);
    let rarity = match rarity_glyphs(&letters) {
        Some(digits) => agreed(ocr.digits(&letters, &digits)?).and_then(|d| d.parse().ok()),
        None => None,
    };
    let mut block = block_name(ocr.letters(&letters)?);
    if block.is_none() {
        // The shine covers the outline, but not always the text itself.
        block = block_name(ocr.words_scaled(frame, BANNER, Ink::OnDark, 1.0)?);
    }
    let found = block.is_some() || rarity.is_some();
    Ok(found.then_some(Banner { block, rarity }))
}

/// The words in front of "JUST SPAWNED FOR".
fn block_name(words: Vec<Word>) -> Option<String> {
    let like = |word: &Word, wanted: &str, least: f64| {
        strsim::normalized_levenshtein(&word.text.to_uppercase(), wanted) >= least
    };
    rows(words).iter().find_map(|row| {
        let spawned = row.iter().position(|w| like(w, "SPAWNED", 0.7))?;
        // "JUST" is often misread as "OUST" or "3UST".
        let just = spawned.checked_sub(1)?;
        if !like(&row[just], "JUST", 0.5)
            || !row.get(spawned + 1).is_some_and(|w| like(w, "FOR", 0.6))
        {
            return None;
        }
        // A wide gap means that a word in between was not recognized.
        if row[..=just]
            .windows(2)
            .any(|w| w[1].x - (w[0].x + w[0].w) > 45.0)
        {
            return None;
        }
        let name = join(&row[..just]);
        (name.chars().filter(|c| c.is_alphabetic()).count() >= 3).then(|| parse::known_name(&name))
    })
}

/// The digits after "[1/", if the brackets, the slash and the commas are all where they
/// belong. A missing or merged digit would leave a group that is not three digits long.
fn rarity_glyphs(letters: &Lettering) -> Option<Vec<Glyph>> {
    // All capitals and digits are equally high, and brackets are higher.
    let mut heights: Vec<u32> = letters.glyphs.iter().map(|g| g.h).collect();
    heights.sort_unstable();
    let normal = *heights.get(heights.len() / 2)? as f32;
    let is_bracket = |g: &Glyph| g.h as f32 > 1.2 * normal && (g.w as f32) < 0.45 * g.h as f32;
    let close = letters.glyphs.iter().rposition(is_bracket)?;
    let open = letters.glyphs[..close].iter().rposition(is_bracket)?;
    let [one, slash, number @ ..] = &letters.glyphs[open + 1..close] else {
        return None;
    };
    let is_digit = |g: &Glyph| (0.85..1.15).contains(&(g.h as f32 / normal));
    let is_comma = |g: &Glyph| (g.h as f32) < 0.6 * normal && g.bottom() > one.bottom();
    if !is_digit(one) || slash.h as f32 <= 1.1 * normal {
        return None;
    }
    let mut groups: Vec<usize> = vec![0];
    for glyph in number {
        if is_digit(glyph) {
            *groups.last_mut()? += 1;
        } else if is_comma(glyph) {
            groups.push(0);
        } else {
            return None;
        }
    }
    let whole = (1..=3).contains(&groups[0]) && groups[1..].iter().all(|&n| n == 3);
    whole.then(|| number.iter().copied().filter(is_digit).collect())
}

/// The reading that most attempts agree on. At least two have to.
fn agreed(readings: Vec<String>) -> Option<String> {
    let count = |r: &String| readings.iter().filter(|other| *other == r).count();
    let best = readings.iter().max_by_key(|r| count(r))?;
    (count(best) >= 2 && 2 * count(best) > readings.len()).then(|| best.clone())
}

/// `None` unless both the name and the "1 in 6" below it are there.
pub fn worker(ocr: &Ocr, frame: &Frame) -> Result<Option<Worker>> {
    for scale in [1.5, 1.0] {
        let letters = lettering::find(frame, WORKER, scale, 95.0);
        if letters.glyphs.is_empty() {
            return Ok(None);
        }
        let rows = rows(ocr.letters(&letters)?);
        let found = rows.windows(2).find_map(|pair| {
            let (tier, chance) = chance(&join(&pair[1]))?;
            let (first, last) = (pair[0].first()?, pair[0].last()?);
            // The name is in the middle of the screen, and in bigger letters.
            let middle = (first.x + last.x + last.w) / 2.0;
            let centered = (middle - (WORKER.r - WORKER.l) / 2.0).abs() < 60.0;
            let name = join(&pair[0]);
            let readable = name.chars().filter(|c| c.is_alphabetic()).count() >= 2;
            (centered && readable).then_some(Worker { name, tier, chance })
        });
        if found.is_some() {
            return Ok(found);
        }
    }
    Ok(None)
}

/// The biome that is loading. Only makes sense on a loading screen, which says it twice.
pub fn biome(ocr: &Ocr, frame: &Frame) -> Result<Option<String>> {
    let read = |area, scale, tallest| -> Result<String> {
        let letters = lettering::find(frame, area, scale, tallest);
        if letters.glyphs.is_empty() {
            return Ok(String::new());
        }
        // Big letters, so everything is in one row. The largest one is not the icon.
        let rows = rows(ocr.letters(&letters)?);
        let texts = rows.iter().map(|row| join(row));
        Ok(texts.max_by_key(String::len).unwrap_or_default())
    };
    let known = |name: String| parse::known_biome(&name);
    let title = letters_only(&read(BIOME, 1.0, 170.0)?).map(known);
    let line = loading_name(&read(LOADING, 1.5, 60.0)?).map(known);
    Ok(match (title, line) {
        // The title is easier to read, but parts of the icon may look like letters.
        (Some(title), Some(line)) => {
            let same = strsim::normalized_levenshtein(&title, &line) >= 0.7;
            Some(if same { title } else { line })
        }
        (title, line) => line.or(title),
    })
}

/// "Loading & Overworld (915/915)" -> "Overworld"
fn loading_name(text: &str) -> Option<String> {
    let (first, rest) = text.split_once(' ')?;
    if strsim::normalized_levenshtein(&first.to_lowercase(), "loading") < 0.7 {
        return None;
    }
    letters_only(rest.split_once('(')?.0)
}

/// Drops what cannot be a part of a name, such as an icon that was read as "&".
fn letters_only(text: &str) -> Option<String> {
    let is_word = |word: &&str| word.chars().any(char::is_alphabetic);
    let words: Vec<_> = text.split_whitespace().filter(is_word).collect();
    let name = words.join(" ");
    (name.chars().filter(|c| c.is_alphabetic()).count() >= 3).then_some(name)
}

/// "Rare 1 in 6" -> ("Rare", 6). Also reads "Rare lin6", as the engine sometimes writes it.
fn chance(text: &str) -> Option<(Option<String>, u64)> {
    let text: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    let (before, number) = text.rsplit_once("in")?;
    let tier = before.strip_suffix(['1', 'l', 'I', 'i', '|'])?;
    let digits = number.chars().filter(|c| !matches!(c, ',' | '.'));
    let digits: String = digits.map(as_digit).collect::<Option<_>>()?;
    let chance = digits.parse().ok().filter(|&n| n > 0)?;
    Some(((!tier.is_empty()).then(|| tier.to_string()), chance))
}

/// 6666666 -> "6,666,666"
pub fn with_commas(number: u64) -> String {
    let digits = number.to_string();
    let mut text = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            text.push(',');
        }
        text.push(c);
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chances() {
        let rare = |n| Some((Some("Rare".to_string()), n));
        assert_eq!(chance("Rare 1 in 6"), rare(6));
        assert_eq!(chance("Rare lin6"), rare(6));
        assert_eq!(chance("Rare 1 in 1,5OO"), rare(1500));
        assert_eq!(chance("1 in 250"), Some((None, 250)));
        assert_eq!(chance("2 / 6"), None);
        assert_eq!(chance("Mining"), None);
        assert_eq!(chance("1 in"), None);
        assert_eq!(chance("Rare 1 in 0"), None);
    }

    #[test]
    fn names_on_the_loading_screen() {
        let name = |text| loading_name(text).unwrap_or_default();
        assert_eq!(name("Loading Overworld (915/915)"), "Overworld");
        assert_eq!(name("Loadinq & Two Words (1/915)"), "Two Words");
        assert_eq!(name("Loading (915/915)"), "");
        assert_eq!(name("Loading Overworld"), "", "may be cut off");
        assert_eq!(name("Glacier is my favorite block."), "");
    }

    #[test]
    fn commas() {
        assert_eq!(with_commas(6), "6");
        assert_eq!(with_commas(1500), "1,500");
        assert_eq!(with_commas(1_000_000_000), "1,000,000,000");
    }

    #[test]
    fn needs_agreeing_readings() {
        let read = |r: &[&str]| agreed(r.iter().map(|r| r.to_string()).collect());
        assert_eq!(read(&["125", "125", "126"]), Some("125".into()));
        assert_eq!(read(&["125"]), None);
        assert_eq!(read(&["125", "125", "126", "126"]), None);
        assert_eq!(read(&[]), None);
    }
}
