//! Turns recognized text into numbers and known names.

use crate::config::CRATES;

/// Every biome in the game.
pub const BIOMES: [&str; 7] = [
    "Overworld",
    "Arctic",
    "Golden",
    "Glitch",
    "Heaven",
    "Hell",
    "Void",
];

/// "9.019M" -> 9019000, "1,372" -> 1372
pub fn amount(text: &str) -> Option<f64> {
    let text = text.trim().replace(',', "");
    let (digits, factor) = match text.char_indices().last()? {
        (i, 'K' | 'k') => (&text[..i], 1e3),
        (i, 'M' | 'm') => (&text[..i], 1e6),
        (i, 'B' | 'b') => (&text[..i], 1e9),
        (i, 'T' | 't') => (&text[..i], 1e12),
        _ => (text.as_str(), 1.0),
    };
    if !digits.starts_with(|c: char| c.is_ascii_digit())
        || !digits.chars().all(|c| c.is_ascii_digit() || c == '.')
    {
        return None;
    }
    // The game only shows decimals with a suffix, so the suffix was misread here.
    if factor == 1.0 && digits.contains('.') {
        return None;
    }
    let number = digits.parse::<f64>().ok()?;
    // 1000K would be shown as 1M, so a decimal point was missed here.
    if factor > 1.0 && number >= 1000.0 {
        return None;
    }
    Some(number * factor)
}

/// "107/120" -> (107, 120)
pub fn have_need(text: &str) -> Option<(f64, f64)> {
    let (have, need) = text.split_once('/')?;
    Some((amount(have)?, amount(need)?))
}

/// "08:46" -> 526 seconds
pub fn clock(text: &str) -> Option<u32> {
    let text: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    let mut seconds = 0;
    let mut parts = 0;
    for part in text.split(':') {
        seconds = seconds * 60 + part.parse::<u32>().ok()?;
        parts += 1;
    }
    (parts == 2 || parts == 3).then_some(seconds)
}

/// "5 min" -> 300 seconds, "1h 30 min" -> 5400 seconds
pub fn duration(text: &str) -> Option<u32> {
    let text: String = text.to_lowercase().split_whitespace().collect();
    let (mut total, mut number, mut unit) = (0u32, String::new(), String::new());
    let mut flush = |number: &mut String, unit: &mut String| -> Option<()> {
        let factor = match unit.chars().next()? {
            's' => 1,
            'm' => 60,
            'h' => 3600,
            'd' => 86400,
            _ => return None,
        };
        total += number.parse::<u32>().ok()? * factor;
        number.clear();
        unit.clear();
        Some(())
    };
    for c in text.chars() {
        if c.is_ascii_digit() {
            if !unit.is_empty() {
                flush(&mut number, &mut unit)?;
            }
            number.push(c);
        } else {
            unit.push(c);
        }
    }
    flush(&mut number, &mut unit)?;
    Some(total)
}

/// Corrects small OCR mistakes ("Codly" -> "Godly"). Unknown names pass through.
pub fn known_name(read: &str) -> String {
    let names = include_str!("../data/names.txt").lines().map(str::trim);
    closest(read, names.filter(|name| !name.is_empty()), 0.75)
}

/// The same for crates ("Pandoras Crate" -> "Pandora's Crate").
pub fn known_crate(read: &str) -> String {
    // Stricter, because all of them end in "Crate".
    closest(read, CRATES.into_iter(), 0.8)
}

/// The same for biomes. New ones pass through.
pub fn known_biome(read: &str) -> String {
    closest(read, BIOMES.into_iter(), 0.6)
}

fn closest<'a>(read: &str, names: impl Iterator<Item = &'a str>, least: f64) -> String {
    let read_lower = read.to_lowercase();
    names
        .map(|name| {
            let score = strsim::normalized_levenshtein(&read_lower, &name.to_lowercase());
            (score, name)
        })
        .max_by(|a, b| a.0.total_cmp(&b.0))
        .filter(|(score, _)| *score >= least)
        .map_or_else(|| read.to_string(), |(_, name)| name.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn amounts() {
        assert_eq!(amount("9.019M"), Some(9_019_000.0));
        assert_eq!(amount("150.32K"), Some(150_320.0));
        assert_eq!(amount("1,372"), Some(1372.0));
        assert_eq!(amount(""), None);
        assert_eq!(amount("Buy"), None);
        assert_eq!(amount("152.7419"), None); // 152.74K with a misread K
        assert_eq!(amount("153139K"), None); // 153.139K without its point
        assert_eq!(have_need("9M/160K"), Some((9e6, 160e3)));
        assert_eq!(have_need("/120"), None);
        assert_eq!(have_need("'07/120"), None);
    }

    #[test]
    fn times() {
        assert_eq!(clock("08:46"), Some(526));
        assert_eq!(clock("1:00:05"), Some(3605));
        assert_eq!(clock("46"), None);
        assert_eq!(duration("5 min"), Some(300));
        assert_eq!(duration("1h 30 min"), Some(5400));
        assert_eq!(duration("30 sec"), Some(30));
        assert_eq!(duration("min"), None);
    }

    #[test]
    fn names() {
        assert_eq!(known_name("Clowshroom"), "Glowshroom");
        assert_eq!(known_name("Codly"), "Godly");
        assert_eq!(known_name("Brand New Block"), "Brand New Block");
        // Must not be pulled towards each other.
        assert_eq!(known_name("Lunar"), "Lunar");
        assert_eq!(known_name("Nova"), "Nova");
    }

    #[test]
    fn biome_names() {
        for name in BIOMES {
            assert_eq!(known_biome(name), name);
        }
        assert_eq!(known_biome("Vold"), "Void");
        assert_eq!(known_biome("He11"), "He11"); // Too different to be sure.
        assert_eq!(known_biome("Hel"), "Hell");
        assert_eq!(known_biome("Brand New Biome"), "Brand New Biome");
    }

    #[test]
    fn crate_names() {
        for name in CRATES {
            assert_eq!(known_crate(name), name);
        }
        assert_eq!(known_crate("Pandoras Crate"), "Pandora's Crate");
        assert_eq!(known_crate("Pandora\u{2019}s Crate"), "Pandora's Crate");
        assert_eq!(known_crate("Cornmon Crate"), "Common Crate");
        assert_eq!(known_crate("Lunar Crate"), "Lunar Crate");
    }
}
