use std::collections::{HashMap, HashSet};
use std::path::Path;

use image::imageops::FilterType;
use image::ImageReader;
use slint::{Image, Rgba8Pixel, SharedPixelBuffer};
use tracing::debug;

/// Square physical pixel dimensions for Shelf image thumbnails (`cover` crop ready).
pub const MAX_SHELF_THUMB_SIZE: u32 = 96;

/// Hard size cap (15 MiB) above which Shelf image decoding is skipped safely.
pub const MAX_SHELF_IMAGE_BYTES: u64 = 15 * 1024 * 1024;

/// Maximum pixel width for the Phase 2 Photo widget card (`image-fit: cover` ready).
pub const MAX_WIDGET_PHOTO_WIDTH: u32 = 480;

/// Maximum pixel height cap to prevent pathological tall images from using excessive memory.
pub const MAX_WIDGET_PHOTO_HEIGHT: u32 = 960;

/// Hard size cap (20 MiB) above which Photo widget decoding is skipped safely.
pub const MAX_WIDGET_PHOTO_BYTES: u64 = 20 * 1024 * 1024;

/// Safely decodes a local image file for the Photo widget, scaling down to at most
/// `480px` width while preserving the original aspect ratio.
pub fn decode_widget_photo_rgba(path: &Path) -> Option<(u32, u32, Vec<u8>)> {
    let meta = match std::fs::metadata(path) {
        Ok(meta) => meta,
        Err(err) => {
            debug!(path = %path.display(), error = %err, "failed to stat widget photo file");
            return None;
        }
    };
    if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_WIDGET_PHOTO_BYTES {
        debug!(
            path = %path.display(),
            bytes = meta.len(),
            "skipping widget photo load due to file type or size cap"
        );
        return None;
    }

    let reader = match ImageReader::open(path) {
        Ok(r) => match r.with_guessed_format() {
            Ok(guessed) => guessed,
            Err(err) => {
                debug!(path = %path.display(), error = %err, "failed to guess widget photo format");
                return None;
            }
        },
        Err(err) => {
            debug!(path = %path.display(), error = %err, "failed to open widget photo file");
            return None;
        }
    };

    let img = match reader.decode() {
        Ok(decoded) => decoded,
        Err(err) => {
            debug!(path = %path.display(), error = %err, "failed to decode widget photo file");
            return None;
        }
    };

    let scaled = if img.width() > MAX_WIDGET_PHOTO_WIDTH || img.height() > MAX_WIDGET_PHOTO_HEIGHT {
        img.resize(
            MAX_WIDGET_PHOTO_WIDTH,
            MAX_WIDGET_PHOTO_HEIGHT,
            FilterType::Triangle,
        )
    } else {
        img
    };

    let rgba = scaled.to_rgba8();
    let width = rgba.width();
    let height = rgba.height();
    if width == 0 || height == 0 {
        return None;
    }
    Some((width, height, rgba.into_raw()))
}

/// Decodes a local Photo widget file into an in-memory `slint::Image`.
pub fn load_widget_photo_image(path: &Path) -> Option<Image> {
    let (width, height, rgba) = decode_widget_photo_rgba(path)?;
    let buffer = SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(&rgba, width, height);
    Some(Image::from_rgba8(buffer))
}

/// Safely decodes an on-disk image file up to [`MAX_SHELF_IMAGE_BYTES`] into a
/// `96×96` aspect-ratio-preserving (`cover` crop) RGBA8 thumbnail buffer.
pub fn decode_shelf_thumbnail_rgba(path: &Path) -> Option<(u32, u32, Vec<u8>)> {
    let meta = match std::fs::metadata(path) {
        Ok(meta) => meta,
        Err(err) => {
            debug!(path = %path.display(), error = %err, "failed to stat shelf image file");
            return None;
        }
    };
    if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_SHELF_IMAGE_BYTES {
        debug!(
            path = %path.display(),
            bytes = meta.len(),
            "skipping shelf thumbnail generation due to file type or size cap"
        );
        return None;
    }

    let reader = match ImageReader::open(path) {
        Ok(r) => match r.with_guessed_format() {
            Ok(guessed) => guessed,
            Err(err) => {
                debug!(path = %path.display(), error = %err, "failed to guess shelf image format");
                return None;
            }
        },
        Err(err) => {
            debug!(path = %path.display(), error = %err, "failed to open shelf image file");
            return None;
        }
    };

    let img = match reader.decode() {
        Ok(decoded) => decoded,
        Err(err) => {
            debug!(path = %path.display(), error = %err, "failed to decode shelf image file");
            return None;
        }
    };

    let thumb = img
        .resize_to_fill(MAX_SHELF_THUMB_SIZE, MAX_SHELF_THUMB_SIZE, FilterType::Triangle)
        .to_rgba8();
    let width = thumb.width();
    let height = thumb.height();
    if width == 0 || height == 0 {
        return None;
    }
    Some((width, height, thumb.into_raw()))
}

/// UI-thread cache mapping Shelf image paths to their once-generated `96×96` `slint::Image`.
#[derive(Default)]
pub struct ShelfThumbCache {
    entries: HashMap<String, Option<Image>>,
}

impl ShelfThumbCache {
    /// Creates an empty Shelf thumbnail cache.
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the number of cached entries currently held in memory.
    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns `true` when `key` has already been attempted (hit or negative cache).
    pub fn contains(&self, key: &str) -> bool {
        self.entries.contains_key(key)
    }

    /// Returns an already-cached thumbnail without performing any disk I/O.
    pub fn get_cached(&self, key: &str) -> Option<Image> {
        self.entries.get(key).and_then(Clone::clone)
    }

    /// Inserts a thumbnail decoded on a background worker thread (or `None` as a negative cache).
    pub fn insert_rgba(&mut self, key: String, decoded: Option<(u32, u32, Vec<u8>)>) {
        let img = decoded.map(|(width, height, rgba)| {
            let buffer = SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(&rgba, width, height);
            Image::from_rgba8(buffer)
        });
        self.entries.insert(key, img);
    }

    /// Returns the cached thumbnail for `path` or decodes/scales it from disk once.
    ///
    /// Corrupt, unreadable, or >15 MB images cache `None` so later shelf snapshots
    /// do not re-attempt disk I/O for the same broken file.
    #[cfg(test)]
    pub fn get_or_load(&mut self, path: &Path) -> Option<Image> {
        let key = path.to_string_lossy().into_owned();
        if let Some(cached) = self.entries.get(&key) {
            return cached.clone();
        }

        let loaded = decode_shelf_thumbnail_rgba(path).map(|(width, height, rgba)| {
            let buffer = SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(&rgba, width, height);
            Image::from_rgba8(buffer)
        });
        self.entries.insert(key, loaded.clone());
        loaded
    }

    /// Evicts cached paths no longer present on the active shelf.
    pub fn retain_paths(&mut self, active_paths: &HashSet<&str>) {
        self.entries
            .retain(|path, _| active_paths.contains(path.as_str()));
    }
}

#[cfg(test)]
mod tests {
    use std::fs::File;
    use std::io::{BufWriter, Write};
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    use image::codecs::png::PngEncoder;
    use image::{ExtendedColorType, ImageEncoder};

    use super::*;

    static SHELF_THUMB_SEQ: AtomicU64 = AtomicU64::new(0);

    fn temp_path(label: &str, ext: &str) -> PathBuf {
        let seq = SHELF_THUMB_SEQ.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!(
            "veilx_shelf_thumb_{}_{}_{label}.{ext}",
            std::process::id(),
            seq
        ))
    }

    fn write_test_png(width: u32, height: u32, label: &str) -> Result<PathBuf, Box<dyn std::error::Error>> {
        let path = temp_path(label, "png");
        let rgba = vec![180_u8; (width as usize) * (height as usize) * 4];
        let file = File::create(&path)?;
        let mut writer = BufWriter::new(file);
        let encoder = PngEncoder::new(&mut writer);
        encoder.write_image(&rgba, width, height, ExtendedColorType::Rgba8)?;
        Ok(path)
    }

    #[test]
    fn decodes_valid_image_to_96x96_and_rejects_corrupt_or_oversized(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let wide = write_test_png(320, 120, "wide")?;
        let (w, h, bytes) = decode_shelf_thumbnail_rgba(&wide)
            .ok_or_else(|| std::io::Error::other("expected valid 96x96 thumbnail"))?;
        assert_eq!((w, h), (MAX_SHELF_THUMB_SIZE, MAX_SHELF_THUMB_SIZE));
        assert_eq!(bytes.len(), (96 * 96 * 4) as usize);

        let corrupt = temp_path("corrupt", "png");
        {
            let mut f = File::create(&corrupt)?;
            f.write_all(b"not a valid png image payload")?;
        }
        assert!(decode_shelf_thumbnail_rgba(&corrupt).is_none());

        let huge = temp_path("huge", "png");
        {
            let f = File::create(&huge)?;
            f.set_len(MAX_SHELF_IMAGE_BYTES + 1024)?;
        }
        assert!(decode_shelf_thumbnail_rgba(&huge).is_none());

        let _ = std::fs::remove_file(&wide);
        let _ = std::fs::remove_file(&corrupt);
        let _ = std::fs::remove_file(&huge);
        Ok(())
    }

    #[test]
    fn cache_loads_once_and_evicts_removed_paths() -> Result<(), Box<dyn std::error::Error>> {
        let p1 = write_test_png(140, 140, "c1")?;
        let p2 = write_test_png(140, 140, "c2")?;

        let mut cache = ShelfThumbCache::new();
        assert!(cache.get_or_load(&p1).is_some());
        assert!(cache.get_or_load(&p2).is_some());
        assert_eq!(cache.len(), 2);

        let _ = std::fs::remove_file(&p1);
        // Deleting p1 on disk still hits the cached in-memory thumbnail.
        assert!(cache.get_or_load(&p1).is_some());

        let p2_key = p2.to_string_lossy().into_owned();
        let active = HashSet::from([p2_key.as_str()]);
        cache.retain_paths(&active);
        assert_eq!(cache.len(), 1);

        let _ = std::fs::remove_file(&p2);
        Ok(())
    }

    #[test]
    fn widget_photo_scales_down_to_max_480_preserving_aspect_ratio(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let wide = write_test_png(960, 480, "widget_wide")?;
        let (w, h, bytes) = decode_widget_photo_rgba(&wide)
            .ok_or_else(|| std::io::Error::other("expected valid widget photo"))?;
        assert_eq!((w, h), (480, 240));
        assert_eq!(bytes.len(), (480 * 240 * 4) as usize);

        let small = write_test_png(200, 120, "widget_small")?;
        let (sw, sh, _) = decode_widget_photo_rgba(&small)
            .ok_or_else(|| std::io::Error::other("expected valid small widget photo"))?;
        assert_eq!((sw, sh), (200, 120));

        let _ = std::fs::remove_file(&wide);
        let _ = std::fs::remove_file(&small);
        Ok(())
    }
}
