use std::collections::{HashMap, HashSet};
use std::path::Path;

use image::ImageReader;
use slint::{Image, Rgba8Pixel, SharedPixelBuffer};
use tracing::debug;

/// Maximum thumbnail width in physical pixels cached for the Clipboard card UI.
pub const MAX_THUMB_WIDTH: u32 = 160;

/// Maximum thumbnail height in physical pixels cached for the Clipboard card UI.
pub const MAX_THUMB_HEIGHT: u32 = 100;

/// Decodes a PNG file from disk into a compact aspect-ratio-preserving RGBA8 thumbnail
/// bounded within [`MAX_THUMB_WIDTH`] × [`MAX_THUMB_HEIGHT`].
pub fn decode_clipboard_thumbnail_rgba(path: &Path) -> Option<(u32, u32, Vec<u8>)> {
    let reader = match ImageReader::open(path) {
        Ok(r) => match r.with_guessed_format() {
            Ok(guessed) => guessed,
            Err(err) => {
                debug!(path = %path.display(), error = %err, "failed to guess clipboard image format");
                return None;
            }
        },
        Err(err) => {
            debug!(path = %path.display(), error = %err, "failed to open clipboard image file");
            return None;
        }
    };

    let img = match reader.decode() {
        Ok(decoded) => decoded,
        Err(err) => {
            debug!(path = %path.display(), error = %err, "failed to decode clipboard image file");
            return None;
        }
    };

    let thumb = img.thumbnail(MAX_THUMB_WIDTH, MAX_THUMB_HEIGHT).to_rgba8();
    let width = thumb.width();
    let height = thumb.height();
    if width == 0 || height == 0 {
        return None;
    }
    Some((width, height, thumb.into_raw()))
}

/// STA-thread in-memory cache mapping clipboard PNG file paths to small (`<= 160×100`) `slint::Image`s.
#[derive(Default)]
pub struct ClipboardThumbCache {
    entries: HashMap<String, Option<Image>>,
}

impl ClipboardThumbCache {
    /// Creates an empty thumbnail cache.
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the number of cached thumbnails currently held in memory.
    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns `true` when `path` has already been attempted (hit or negative cache).
    pub fn contains(&self, path: &str) -> bool {
        self.entries.contains_key(path)
    }

    /// Returns an already-cached thumbnail without performing any disk I/O.
    pub fn get_cached(&self, path: &str) -> Option<Image> {
        self.entries.get(path).and_then(Clone::clone)
    }

    /// Inserts a thumbnail decoded on a background worker thread (or `None` as a negative cache).
    pub fn insert_rgba(&mut self, path: String, decoded: Option<(u32, u32, Vec<u8>)>) {
        let img = decoded.map(|(width, height, rgba)| {
            let buffer = SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(&rgba, width, height);
            Image::from_rgba8(buffer)
        });
        self.entries.insert(path, img);
    }

    /// Returns a cached thumbnail for `path` or loads/downscales it from disk once.
    #[cfg(test)]
    pub fn get_or_load(&mut self, path: &str) -> Option<Image> {
        if let Some(existing) = self.entries.get(path) {
            return existing.clone();
        }

        let loaded = decode_clipboard_thumbnail_rgba(Path::new(path)).map(|(width, height, rgba)| {
            let buffer = SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(&rgba, width, height);
            Image::from_rgba8(buffer)
        });
        self.entries.insert(path.to_owned(), loaded.clone());
        loaded
    }

    /// Evicts any cached paths not present in the active clipboard list.
    pub fn retain_paths(&mut self, active_paths: &HashSet<&str>) {
        self.entries
            .retain(|path, _| active_paths.contains(path.as_str()));
    }
}

#[cfg(test)]
mod tests {
    use std::fs::File;
    use std::io::BufWriter;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    use image::codecs::png::PngEncoder;
    use image::{ExtendedColorType, ImageEncoder};

    use super::*;

    static THUMB_SEQ: AtomicU64 = AtomicU64::new(0);

    fn write_test_png(width: u32, height: u32, label: &str) -> Result<PathBuf, Box<dyn std::error::Error>> {
        let seq = THUMB_SEQ.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "opennotch_thumb_test_{}_{}_{label}.png",
            std::process::id(),
            seq
        ));
        let rgba = vec![120_u8; (width as usize) * (height as usize) * 4];
        let file = File::create(&path)?;
        let mut writer = BufWriter::new(file);
        let encoder = PngEncoder::new(&mut writer);
        encoder.write_image(&rgba, width, height, ExtendedColorType::Rgba8)?;
        Ok(path)
    }

    #[test]
    fn downscales_wide_and_tall_images_within_160x100_preserving_aspect_ratio(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let p_16_9 = write_test_png(1920, 1080, "16_9")?;
        let (tw, th, bytes) = decode_clipboard_thumbnail_rgba(&p_16_9)
            .ok_or_else(|| std::io::Error::other("failed to decode 1920x1080 PNG"))?;
        assert!(tw <= MAX_THUMB_WIDTH);
        assert!(th <= MAX_THUMB_HEIGHT);
        assert_eq!((tw, th), (160, 90));
        assert_eq!(bytes.len(), (tw as usize) * (th as usize) * 4);

        let p_tall = write_test_png(100, 400, "tall")?;
        let (pw, ph, _) = decode_clipboard_thumbnail_rgba(&p_tall)
            .ok_or_else(|| std::io::Error::other("failed to decode tall PNG"))?;
        assert!(pw <= MAX_THUMB_WIDTH);
        assert!(ph <= MAX_THUMB_HEIGHT);
        assert_eq!((pw, ph), (25, 100));

        let _ = std::fs::remove_file(&p_16_9);
        let _ = std::fs::remove_file(&p_tall);
        Ok(())
    }

    #[test]
    fn cache_loads_once_and_evicts_removed_paths() -> Result<(), Box<dyn std::error::Error>> {
        let p1 = write_test_png(160, 90, "c1")?;
        let p2 = write_test_png(160, 90, "c2")?;
        let s1 = p1.to_string_lossy().into_owned();
        let s2 = p2.to_string_lossy().into_owned();

        let mut cache = ClipboardThumbCache::new();
        assert!(cache.get_or_load(&s1).is_some());
        assert!(cache.get_or_load(&s2).is_some());
        assert_eq!(cache.len(), 2);

        // Removing the underlying file still serves the cached Image without touching disk.
        let _ = std::fs::remove_file(&p1);
        assert!(cache.get_or_load(&s1).is_some());

        // Retaining only s2 evicts s1 from memory cleanly.
        let mut active = HashSet::new();
        active.insert(s2.as_str());
        cache.retain_paths(&active);
        assert_eq!(cache.len(), 1);
        assert!(cache.entries.contains_key(&s2));

        let _ = std::fs::remove_file(&p2);
        Ok(())
    }
}
