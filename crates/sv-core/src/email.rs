//! "Prepare for email": smaller JPEG copies of pictures, in a `_email` folder next to them.

use crate::decode::{self, Bitmap};
use crate::edit;
use crate::save::{self, SaveFormat};
use crate::thumbs::BuildProgress;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

/// Pictures wider or taller than this are made smaller to fit inside it.
pub const MAX_WIDTH: u32 = 1920;
pub const MAX_HEIGHT: u32 = 1080;
/// JPEG quality of the copies.
pub const QUALITY: u8 = 70;
/// The folder, next to the pictures, the copies go into.
pub const FOLDER: &str = "_email";

/// The size a picture of `width` × `height` gets: unchanged when it fits inside
/// 1920 × 1080, otherwise made just small enough to fit, keeping its shape.
pub fn target_size(width: u32, height: u32) -> (u32, u32) {
    if width <= MAX_WIDTH && height <= MAX_HEIGHT {
        return (width, height);
    }
    let scale = (MAX_WIDTH as f64 / width as f64).min(MAX_HEIGHT as f64 / height as f64);
    (((width as f64 * scale).round() as u32).max(1), ((height as f64 * scale).round() as u32).max(1))
}

/// Where the copy of `path` goes: `<its folder>\_email\<its name>.jpg`.
pub fn output_path(path: &Path) -> Option<PathBuf> {
    let stem = path.file_stem()?;
    let mut name = stem.to_os_string();
    name.push(".jpg");
    Some(path.parent()?.join(FOLDER).join(name))
}

/// Make the email copy of one picture and return where it went. An older copy of the
/// same name is replaced.
pub fn prepare(path: &Path) -> Result<PathBuf, String> {
    let out = output_path(path).ok_or("the file has no name")?;
    let loaded = decode::load(path, 0).map_err(|e| e.to_string())?;
    let first: Bitmap = loaded.frames.into_iter().next().ok_or("the file holds no picture")?.bitmap;
    let (width, height) = target_size(first.width, first.height);
    let picture = if (width, height) == (first.width, first.height) { first } else { edit::resize(&first, width, height) };
    // Upright already (EXIF orientation applied on loading), and without the
    // original's information, which also keeps the file small.
    let bytes = save::encode(&picture, SaveFormat::Jpeg, QUALITY, None).map_err(|e| e.to_string())?;
    if let Some(folder) = out.parent() {
        std::fs::create_dir_all(folder).map_err(|e| e.to_string())?;
    }
    std::fs::write(&out, bytes).map_err(|e| e.to_string())?;
    Ok(out)
}

/// Prepare all of `paths`, several at a time. `progress.made` counts the copies made;
/// the first few failures are returned.
pub fn prepare_all(paths: &[PathBuf], progress: &BuildProgress) -> Vec<(PathBuf, String)> {
    use rayon::prelude::*;
    progress.total.store(paths.len(), Ordering::Relaxed);
    let failures = std::sync::Mutex::new(Vec::new());
    paths.par_iter().for_each(|path| {
        if progress.stop.load(Ordering::Relaxed) {
            return;
        }
        match prepare(path) {
            Ok(_) => {
                progress.made.fetch_add(1, Ordering::Relaxed);
            }
            Err(e) => failures.lock().unwrap().push((path.clone(), e)),
        }
        progress.done.fetch_add(1, Ordering::Relaxed);
    });
    failures.into_inner().unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes() {
        assert_eq!(target_size(1280, 720), (1280, 720));
        assert_eq!(target_size(1920, 1080), (1920, 1080));
        assert_eq!(target_size(4000, 3000), (1440, 1080));
        assert_eq!(target_size(3000, 4000), (810, 1080));
        assert_eq!(target_size(6000, 1000), (1920, 320));
        assert_eq!(output_path(Path::new("/a/b/IMG_1.HEIC")), Some(PathBuf::from("/a/b/_email/IMG_1.jpg")));
    }

    #[test]
    fn prepares_a_smaller_copy() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("big.png");
        image::RgbImage::from_pixel(4000, 3000, image::Rgb([30, 120, 200])).save(&path).unwrap();
        let out = prepare(&path).unwrap();
        assert_eq!(out, dir.path().join("_email").join("big.jpg"));
        let copy = image::open(&out).unwrap();
        assert_eq!((copy.width(), copy.height()), (1440, 1080));
    }
}
