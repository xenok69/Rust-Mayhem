//! Screenshots of problems, saved in the `debug` folder. Only the latest few are kept.

use image::RgbImage;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const FOLDER: &str = "debug";
const KEPT: usize = 10;

/// Saves a picture and deletes the oldest ones. Returns where it is.
pub fn save(image: &RgbImage) -> Option<String> {
    let time = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
    let file = format!("{FOLDER}/{time}.png");
    std::fs::create_dir_all(FOLDER).ok()?;
    image.save(&file).ok()?;
    delete_old();
    Some(file)
}

/// Deletes all but the latest pictures. Failing is fine, because the next time tries again.
pub fn delete_old() {
    delete_all_but(KEPT, Path::new(FOLDER));
}

/// Only touches pictures that `save` made, which have the time as their name.
fn delete_all_but(kept: usize, folder: &Path) {
    let Ok(files) = std::fs::read_dir(folder) else {
        return;
    };
    let mut pictures: Vec<(u64, PathBuf)> = files
        .filter_map(|file| {
            let path = file.ok()?.path();
            let is_picture = path.extension()? == "png";
            let time = path.file_stem()?.to_str()?.parse().ok()?;
            is_picture.then_some((time, path))
        })
        .collect();
    pictures.sort();
    let old = pictures.len().saturating_sub(kept);
    for (_, path) in &pictures[..old] {
        let _ = std::fs::remove_file(path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_the_latest_pictures_and_everything_else() {
        let folder = std::env::temp_dir().join(format!("rust-mayhem-debug-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        for name in [
            "9.png",
            "10.png",
            "11.png",
            "12.png",
            "missed-1.png",
            "5.txt",
        ] {
            std::fs::write(folder.join(name), "").unwrap();
        }
        delete_all_but(2, &folder);
        let files = std::fs::read_dir(&folder).unwrap();
        let mut left: Vec<_> = files.map(|f| f.unwrap().file_name()).collect();
        left.sort();
        assert_eq!(left, ["11.png", "12.png", "5.txt", "missed-1.png"]);
        std::fs::remove_dir_all(&folder).unwrap();
        delete_all_but(2, &folder); // A missing folder is fine.
    }
}
