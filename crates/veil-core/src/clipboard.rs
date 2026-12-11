use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::shelf::{middle_truncate_filename, ShelfFileKind};

/// Maximum character count for a single-line clipboard entry preview.
pub const MAX_PREVIEW_CHARS: usize = 80;

/// Content type discriminator for an entry stored in local clipboard history.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClipboardKind {
    #[default]
    Text,
    Image,
    Files,
}

/// Visual card category derived from a [`ClipboardItem`] for the filtered horizontal card UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClipboardCardKind {
    Text,
    Link,
    Image,
    Color,
    Files,
}

/// Classifies a [`ClipboardItem`] into its visual card category (`Text`, `Link`, `Image`, `Color`, `Files`).
pub fn classify_item(item: &ClipboardItem) -> ClipboardCardKind {
    match item.kind {
        ClipboardKind::Image => return ClipboardCardKind::Image,
        ClipboardKind::Files => return ClipboardCardKind::Files,
        ClipboardKind::Text => {}
    }

    let trimmed = item.content.trim();
    if is_strict_hex_color(trimmed) {
        return ClipboardCardKind::Color;
    }
    if item.is_url || is_single_line_link(trimmed) {
        return ClipboardCardKind::Link;
    }

    ClipboardCardKind::Text
}

fn is_strict_hex_color(trimmed: &str) -> bool {
    let bytes = trimmed.as_bytes();
    bytes.len() == 7 && bytes[0] == b'#' && bytes[1..].iter().all(u8::is_ascii_hexdigit)
}

fn is_single_line_link(trimmed: &str) -> bool {
    if trimmed.is_empty() || trimmed.chars().any(char::is_whitespace) {
        return false;
    }
    if ClipboardItem::detect_is_url(trimmed) {
        return true;
    }

    // Also match clean single-line domains such as `notchpixel.com/download` or `www.example.org`.
    let candidate = trimmed
        .split(['/', '?', '#'])
        .next()
        .unwrap_or_default();
    let host = candidate.split(':').next().unwrap_or_default();
    if host.is_empty() || host.starts_with('.') || host.ends_with('.') || host.contains("..") {
        return false;
    }

    let mut parts = host.split('.');
    let Some(first) = parts.next() else {
        return false;
    };
    let rest: Vec<&str> = parts.collect();
    if rest.is_empty() {
        return false;
    }

    let valid_label = |label: &str| -> bool {
        !label.is_empty()
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    };

    if !valid_label(first) || !rest.iter().all(|seg| valid_label(seg)) {
        return false;
    }

    let Some(tld) = rest.last() else {
        return false;
    };
    tld.len() >= 2 && tld.bytes().all(|b| b.is_ascii_alphabetic())
}

/// Extracts a clean display domain from a URL or bare domain string
/// (e.g. `"https://notchpixel.com/download"` -> `"notchpixel.com"`).
pub fn extract_link_domain(text: &str) -> String {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return String::new();
    }

    let lower = trimmed.to_ascii_lowercase();
    let without_scheme = lower
        .strip_prefix("https://")
        .or_else(|| lower.strip_prefix("http://"))
        .unwrap_or(lower.as_str());

    let authority = without_scheme
        .split(['/', '?', '#'])
        .next()
        .unwrap_or_default();
    let host_and_port = authority
        .rsplit('@')
        .next()
        .unwrap_or(authority);
    let host = host_and_port
        .split(':')
        .next()
        .unwrap_or(host_and_port);
    let cleaned = host.strip_prefix("www.").unwrap_or(host);
    cleaned.to_owned()
}

/// Formats a compact Turkish relative age label (`şimdi`, `2d`, `1s`, `3g`) from Unix timestamps in ms.
pub fn format_relative_age(updated_at_ms: i64, now_ms: i64) -> String {
    let diff_ms = now_ms.saturating_sub(updated_at_ms);
    if diff_ms <= 0 {
        return "şimdi".to_owned();
    }
    let secs = diff_ms / 1_000;
    if secs < 60 {
        "şimdi".to_owned()
    } else if secs < 3_600 {
        format!("{}d", secs / 60)
    } else if secs < 86_400 {
        format!("{}s", secs / 3_600)
    } else {
        format!("{}g", secs / 86_400)
    }
}

/// A single text or image item stored in VeilX's local clipboard history.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClipboardItem {
    pub id: i64,
    #[serde(default)]
    pub kind: ClipboardKind,
    pub content: String,
    pub preview: String,
    pub is_url: bool,
    pub pinned: bool,
    pub created_at_unix_ms: i64,
    /// Path to a local disk PNG file when `kind == ClipboardKind::Image`.
    #[serde(default)]
    pub image_path: Option<String>,
    /// Pixel width when `kind == ClipboardKind::Image`.
    #[serde(default)]
    pub image_width: Option<u32>,
    /// Pixel height when `kind == ClipboardKind::Image`.
    #[serde(default)]
    pub image_height: Option<u32>,
    /// Copied filesystem paths when `kind == ClipboardKind::Files`.
    #[serde(default)]
    pub files: Vec<PathBuf>,
    /// Primary file or folder name when `kind == ClipboardKind::Files`.
    #[serde(default)]
    pub primary_file_name: Option<String>,
    /// Classified icon category of the primary copied file/folder.
    #[serde(default)]
    pub primary_file_kind: Option<ShelfFileKind>,
    /// Uppercase extension badge (`PDF`, `ZIP`, `DIR`, etc.) of the primary copied file/folder.
    #[serde(default)]
    pub primary_ext_badge: Option<String>,
    /// `true` when the primary copied item is a directory.
    #[serde(default)]
    pub primary_is_dir: bool,
    /// Total byte size across copied files when available.
    #[serde(default)]
    pub files_total_bytes: Option<u64>,
}

impl ClipboardItem {
    /// Formats a clean preview label for a file/folder clipboard entry.
    pub fn make_files_preview(primary_name: &str, count: usize) -> String {
        let short = middle_truncate_filename(primary_name, 36);
        if count > 1 {
            format!("{short} (+{} dosya)", count - 1)
        } else {
            short
        }
    }

    /// Formats a clean preview label for an image clipboard entry (e.g. `"Görsel · 1920×1080"`).
    pub fn make_image_preview(width: u32, height: u32) -> String {
        format!("Görsel · {width}×{height}")
    }
    /// Builds a clean single-line preview from `content` by collapsing line breaks/tabs
    /// into single spaces and truncating safely on Unicode scalar boundaries at ~80 chars.
    pub fn make_preview(content: &str) -> String {
        let mut collapsed = String::with_capacity(content.len().min(MAX_PREVIEW_CHARS * 2));
        let mut prev_was_space = false;

        for ch in content.trim().chars() {
            if ch.is_whitespace() {
                if !prev_was_space {
                    collapsed.push(' ');
                    prev_was_space = true;
                }
            } else {
                collapsed.push(ch);
                prev_was_space = false;
            }
        }

        let mut chars = collapsed.chars();
        let mut out = String::with_capacity(collapsed.len().min(MAX_PREVIEW_CHARS + 3));
        for _ in 0..MAX_PREVIEW_CHARS {
            match chars.next() {
                Some(ch) => out.push(ch),
                None => return out,
            }
        }

        if chars.next().is_some() {
            // Trim trailing char and replace with ellipsis so total length stays <= MAX_PREVIEW_CHARS.
            out.pop();
            let trimmed = out.trim_end().to_owned();
            format!("{trimmed}…")
        } else {
            out
        }
    }

    /// Returns `true` when `content` looks like a single-line HTTP(S) URL.
    pub fn detect_is_url(content: &str) -> bool {
        let trimmed = content.trim();
        if trimmed.is_empty() || trimmed.chars().any(char::is_whitespace) {
            return false;
        }
        let lower = trimmed.to_ascii_lowercase();
        let rest = if let Some(r) = lower.strip_prefix("https://") {
            r
        } else if let Some(r) = lower.strip_prefix("http://") {
            r
        } else {
            return false;
        };
        !rest.is_empty() && !rest.starts_with('/')
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn make_preview_collapses_newlines_and_truncates_utf8_cleanly() {
        assert_eq!(
            ClipboardItem::make_preview("  merhaba\r\ndünya\t\t  test  "),
            "merhaba dünya test"
        );

        let long_tr = "ğüşiöç ".repeat(20);
        let preview = ClipboardItem::make_preview(&long_tr);
        assert!(preview.ends_with('…'));
        assert!(preview.chars().count() <= MAX_PREVIEW_CHARS);

        let exact_80 = "a".repeat(MAX_PREVIEW_CHARS);
        assert_eq!(ClipboardItem::make_preview(&exact_80), exact_80);

        let over_80 = "a".repeat(MAX_PREVIEW_CHARS + 5);
        let truncated = ClipboardItem::make_preview(&over_80);
        assert_eq!(truncated.chars().count(), MAX_PREVIEW_CHARS);
        assert!(truncated.ends_with('…'));
    }

    #[test]
    fn detect_is_url_matches_http_and_https_only() {
        assert!(ClipboardItem::detect_is_url("https://github.com/opennotch"));
        assert!(ClipboardItem::detect_is_url("  HTTP://localhost:8080/test  "));
        assert!(!ClipboardItem::detect_is_url("https://example.com with spaces"));
        assert!(!ClipboardItem::detect_is_url("ftp://example.com"));
        assert!(!ClipboardItem::detect_is_url("plain text"));
        assert!(!ClipboardItem::detect_is_url("https://"));
    }

    #[test]
    fn image_preview_and_kind_serialize_roundtrip() -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(
            ClipboardItem::make_image_preview(1920, 1080),
            "Görsel · 1920×1080"
        );
        assert_eq!(ClipboardKind::default(), ClipboardKind::Text);

        let image_item = ClipboardItem {
            id: 42,
            kind: ClipboardKind::Image,
            content: String::new(),
            preview: ClipboardItem::make_image_preview(1920, 1080),
            is_url: false,
            pinned: true,
            created_at_unix_ms: 1_700_000_000_000,
            image_path: Some(r"C:\Temp\clipboard_media\abc.png".to_owned()),
            image_width: Some(1920),
            image_height: Some(1080),
            files: Vec::new(),
            primary_file_name: None,
            primary_file_kind: None,
            primary_ext_badge: None,
            primary_is_dir: false,
            files_total_bytes: None,
        };

        let encoded = toml::to_string(&image_item)?;
        assert!(encoded.contains(r#"kind = "image""#));
        let decoded: ClipboardItem = toml::from_str(&encoded)?;
        assert_eq!(decoded, image_item);
        Ok(())
    }

    #[test]
    fn files_kind_classifies_and_formats_preview() {
        let single = ClipboardItem {
            id: 7,
            kind: ClipboardKind::Files,
            content: r"C:\Users\User\Documents\order-2026.pdf".to_owned(),
            preview: ClipboardItem::make_files_preview("order-2026.pdf", 1),
            is_url: false,
            pinned: false,
            created_at_unix_ms: 100,
            image_path: None,
            image_width: None,
            image_height: None,
            files: vec![PathBuf::from(r"C:\Users\User\Documents\order-2026.pdf")],
            primary_file_name: Some("order-2026.pdf".to_owned()),
            primary_file_kind: Some(ShelfFileKind::Pdf),
            primary_ext_badge: Some("PDF".to_owned()),
            primary_is_dir: false,
            files_total_bytes: Some(1_400_000),
        };
        assert_eq!(classify_item(&single), ClipboardCardKind::Files);
        assert_eq!(single.preview, "order-2026.pdf");
        assert_eq!(
            ClipboardItem::make_files_preview("order-2026.pdf", 3),
            "order-2026.pdf (+2 dosya)"
        );
    }

    #[test]
    fn classifies_clipboard_items_extracts_domains_and_formats_relative_age() {
        let make_text = |content: &str| ClipboardItem {
            id: 1,
            kind: ClipboardKind::Text,
            content: content.to_owned(),
            preview: ClipboardItem::make_preview(content),
            is_url: ClipboardItem::detect_is_url(content),
            pinned: false,
            created_at_unix_ms: 0,
            image_path: None,
            image_width: None,
            image_height: None,
            files: Vec::new(),
            primary_file_name: None,
            primary_file_kind: None,
            primary_ext_badge: None,
            primary_is_dir: false,
            files_total_bytes: None,
        };

        let img = ClipboardItem {
            kind: ClipboardKind::Image,
            ..make_text("")
        };
        assert_eq!(classify_item(&img), ClipboardCardKind::Image);

        assert_eq!(classify_item(&make_text("#38BDF8")), ClipboardCardKind::Color);
        assert_eq!(classify_item(&make_text("  #ff00aa  ")), ClipboardCardKind::Color);
        assert_eq!(classify_item(&make_text("#12345")), ClipboardCardKind::Text);

        assert_eq!(
            classify_item(&make_text("https://notchpixel.com/download")),
            ClipboardCardKind::Link
        );
        assert_eq!(
            classify_item(&make_text("notchpixel.com/docs")),
            ClipboardCardKind::Link
        );
        assert_eq!(
            classify_item(&make_text("merhaba dünya")),
            ClipboardCardKind::Text
        );

        assert_eq!(
            extract_link_domain("https://notchpixel.com/download?v=1"),
            "notchpixel.com"
        );
        assert_eq!(
            extract_link_domain("HTTP://www.GitHub.com:443/veilx"),
            "github.com"
        );
        assert_eq!(extract_link_domain("example.org/test"), "example.org");

        let now = 1_700_000_000_000_i64;
        assert_eq!(format_relative_age(now, now), "şimdi");
        assert_eq!(format_relative_age(now + 5_000, now), "şimdi");
        assert_eq!(format_relative_age(now - 35_000, now), "şimdi");
        assert_eq!(format_relative_age(now - 120_000, now), "2d");
        assert_eq!(format_relative_age(now - 3_600_000, now), "1s");
        assert_eq!(format_relative_age(now - 3 * 86_400_000, now), "3g");
    }
}
