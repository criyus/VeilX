use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// Coarse file category used for Shelf and Clipboard file card icon styling and thumbnail gating.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShelfFileKind {
    Image,
    Video,
    Audio,
    Pdf,
    Archive,
    Document,
    Code,
    Other,
    Folder,
}

/// Metadata for a single file or directory held on the temporary drag-and-drop shelf.
///
/// Dropping files onto the shelf never copies file contents on disk; only the path
/// and lightweight metadata are stored.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShelfItem {
    /// Unique identifier assigned to this shelf entry.
    pub id: u64,
    /// Original filesystem path of the dropped item.
    pub path: PathBuf,
    /// Display file name (final path component, or full path fallback).
    pub file_name: String,
    /// File size in bytes (`0` for directories or unavailable metadata).
    pub size_bytes: u64,
    /// `true` when `path` refers to a directory.
    pub is_dir: bool,
}

/// Classifies a shelf or clipboard file/folder entry into a [`ShelfFileKind`] and uppercase
/// badge string. Directories always map to `(ShelfFileKind::Folder, "DIR")`.
pub fn classify_shelf_item(file_name: &str, is_dir: bool) -> (ShelfFileKind, String) {
    if is_dir {
        return (ShelfFileKind::Folder, "DIR".to_owned());
    }
    classify_shelf_extension(file_name)
}

/// Classifies a shelf item's file name into a [`ShelfFileKind`] and uppercase badge
/// string (at most 4 characters, or `"FILE"` when there is no extension).
pub fn classify_shelf_extension(file_name: &str) -> (ShelfFileKind, String) {
    let ext = extract_extension(file_name);
    let Some(ext_raw) = ext else {
        return (ShelfFileKind::Other, "FILE".to_owned());
    };

    let lower = ext_raw.to_ascii_lowercase();
    let kind = match lower.as_str() {
        "png" | "jpg" | "jpeg" | "webp" | "bmp" | "gif" => ShelfFileKind::Image,
        "mp4" | "mkv" | "mov" | "webm" | "avi" => ShelfFileKind::Video,
        "mp3" | "wav" | "flac" | "ogg" | "m4a" | "aac" => ShelfFileKind::Audio,
        "pdf" => ShelfFileKind::Pdf,
        "zip" | "rar" | "7z" | "tar" | "gz" => ShelfFileKind::Archive,
        "doc" | "docx" | "xls" | "xlsx" | "ppt" | "pptx" | "txt" | "md" | "csv" => {
            ShelfFileKind::Document
        }
        "rs" | "py" | "js" | "ts" | "tsx" | "html" | "css" | "json" | "toml" | "yaml" | "cpp"
        | "c" | "lua" => ShelfFileKind::Code,
        _ => ShelfFileKind::Other,
    };

    let badge: String = ext_raw.to_uppercase().chars().take(4).collect();
    let badge = if badge.is_empty() {
        "FILE".to_owned()
    } else {
        badge
    };
    (kind, badge)
}

/// Shortens long file names in the middle while preserving the file extension
/// cleanly across arbitrary UTF-8 boundaries.
pub fn middle_truncate_filename(name: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let total_chars = name.chars().count();
    if total_chars <= max_chars {
        return name.to_owned();
    }

    if let Some(dot_idx) = name.rfind('.') {
        // Ignore leading dot (e.g. `.env`) and trailing dot (`file.`).
        if dot_idx > 0 && dot_idx + 1 < name.len() {
            let dot_ext = &name[dot_idx..];
            let ext_body = &name[dot_idx + 1..];
            let ext_chars = ext_body.chars().count();
            let dot_ext_chars = dot_ext.chars().count();
            if (1..=6).contains(&ext_chars)
                && !ext_body.chars().any(char::is_whitespace)
                && dot_ext_chars + 2 <= max_chars
            {
                let stem = &name[..dot_idx];
                let keep_stem = max_chars - dot_ext_chars - 1;
                let prefix: String = stem.chars().take(keep_stem).collect();
                return format!("{prefix}…{dot_ext}");
            }
        }
    }

    if max_chars == 1 {
        return "…".to_owned();
    }
    let keep = max_chars - 1;
    let left = keep.div_ceil(2);
    let right = keep / 2;
    let prefix: String = name.chars().take(left).collect();
    let suffix: String = name
        .chars()
        .skip(total_chars.saturating_sub(right))
        .collect();
    format!("{prefix}…{suffix}")
}

fn extract_extension(file_name: &str) -> Option<&str> {
    let dot_idx = file_name.rfind('.')?;
    if dot_idx == 0 || dot_idx + 1 >= file_name.len() {
        return None;
    }
    let ext = &file_name[dot_idx + 1..];
    if ext.chars().any(|ch| ch.is_whitespace() || ch == '/' || ch == '\\') {
        return None;
    }
    Some(ext)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_all_shelf_extensions_and_caps_badge_length() {
        assert_eq!(
            classify_shelf_extension("photo.png"),
            (ShelfFileKind::Image, "PNG".to_owned())
        );
        assert_eq!(
            classify_shelf_extension("clip.MP4"),
            (ShelfFileKind::Video, "MP4".to_owned())
        );
        assert_eq!(
            classify_shelf_extension("track.flac"),
            (ShelfFileKind::Audio, "FLAC".to_owned())
        );
        assert_eq!(
            classify_shelf_extension("Invoice-2026.pdf"),
            (ShelfFileKind::Pdf, "PDF".to_owned())
        );
        assert_eq!(
            classify_shelf_extension("bundle.7z"),
            (ShelfFileKind::Archive, "7Z".to_owned())
        );
        assert_eq!(
            classify_shelf_extension("notes.docx"),
            (ShelfFileKind::Document, "DOCX".to_owned())
        );
        assert_eq!(
            classify_shelf_extension("main.rs"),
            (ShelfFileKind::Code, "RS".to_owned())
        );
        assert_eq!(
            classify_shelf_extension("settings.json"),
            (ShelfFileKind::Code, "JSON".to_owned())
        );
        assert_eq!(
            classify_shelf_extension("installer.exe"),
            (ShelfFileKind::Other, "EXE".to_owned())
        );
        assert_eq!(
            classify_shelf_extension("archive.customlongext"),
            (ShelfFileKind::Other, "CUST".to_owned())
        );
        assert_eq!(
            classify_shelf_extension("README"),
            (ShelfFileKind::Other, "FILE".to_owned())
        );
        assert_eq!(
            classify_shelf_extension(".gitignore"),
            (ShelfFileKind::Other, "FILE".to_owned())
        );
    }

    #[test]
    fn classifies_folders_as_folder_kind_with_dir_badge() {
        assert_eq!(
            classify_shelf_item("Projects", true),
            (ShelfFileKind::Folder, "DIR".to_owned())
        );
        assert_eq!(
            classify_shelf_item("release.v1.0", true),
            (ShelfFileKind::Folder, "DIR".to_owned())
        );
        assert_eq!(
            classify_shelf_item("report.pdf", false),
            (ShelfFileKind::Pdf, "PDF".to_owned())
        );
    }

    #[test]
    fn middle_truncates_preserving_extension_and_utf8_boundaries() {
        assert_eq!(middle_truncate_filename("short.png", 12), "short.png");
        assert_eq!(middle_truncate_filename("Sunset_photo.png", 10), "Sunse….png");
        assert_eq!(
            middle_truncate_filename("Invoice-2026.pdf", 10),
            "Invoi….pdf"
        );
        assert_eq!(
            middle_truncate_filename("ÇokUzunDosyaİsmi.docx", 11),
            "ÇokUz….docx"
        );
        assert_eq!(middle_truncate_filename("ExtensionlessLongFile", 11), "Exten…gFile");
        assert_eq!(middle_truncate_filename("abc", 0), "");
        assert_eq!(middle_truncate_filename("abcd", 1), "…");
    }
}

