#![forbid(unsafe_code)]

//! Pure OS-independent update metadata, semver comparison, download URL allowlist,
//! and SHA-256 manifest parsing for VeilX's on-demand GitHub Releases updater.

use std::fmt;

/// Official GitHub Releases latest API endpoint for VeilX.
pub const GITHUB_RELEASES_API_URL: &str =
    "https://api.github.com/repos/criyus/VeilX/releases/latest";

/// Fallback GitHub Releases web page URL.
pub const GITHUB_RELEASES_PAGE_URL: &str = "https://github.com/criyus/VeilX/releases";

const ALLOWED_DOWNLOAD_PREFIXES: &[&str] = &[
    "https://github.com/criyus/VeilX/",
    "https://objects.githubusercontent.com/",
    "https://release-assets.githubusercontent.com/",
];

const ALLOWED_PAGE_PREFIX: &str = "https://github.com/criyus/VeilX/";

/// Parsed semantic version (`major.minor.patch`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SemVer {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
}

impl SemVer {
    /// Parses a version string such as `"0.3.0"`, `"v0.3.1"`, or `"v1.2.3-rc1"`.
    pub fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        let stripped = trimmed
            .strip_prefix('v')
            .or_else(|| trimmed.strip_prefix('V'))
            .unwrap_or(trimmed);
        // Drop optional pre-release (`-...`) or build metadata (`+...`) suffix.
        let core = stripped.split(['-', '+']).next()?;
        let mut parts = core.split('.');
        let major = parts.next()?.parse::<u64>().ok()?;
        let minor = parts.next()?.parse::<u64>().ok()?;
        let patch = parts.next()?.parse::<u64>().ok()?;
        if parts.next().is_some() {
            return None;
        }
        Some(Self {
            major,
            minor,
            patch,
        })
    }
}

impl fmt::Display for SemVer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

/// Returns `true` strictly when both versions parse and `remote > current`.
pub fn is_newer_version(current: &str, remote: &str) -> bool {
    match (SemVer::parse(current), SemVer::parse(remote)) {
        (Some(cur), Some(rem)) => rem > cur,
        _ => false,
    }
}

/// Returns `true` only for HTTPS URLs pointing directly to VeilX's GitHub repository
/// release downloads or GitHub's official release asset CDN hosts.
pub fn is_allowed_release_download_url(url: &str) -> bool {
    let trimmed = url.trim();
    if trimmed.is_empty()
        || trimmed.chars().any(char::is_whitespace)
        || trimmed.contains("..")
    {
        return false;
    }
    ALLOWED_DOWNLOAD_PREFIXES
        .iter()
        .any(|prefix| trimmed.starts_with(prefix))
}

/// Returns `true` only for HTTPS URLs within `https://github.com/criyus/VeilX/`.
pub fn is_allowed_release_page_url(url: &str) -> bool {
    let trimmed = url.trim();
    !trimmed.is_empty()
        && !trimmed.chars().any(char::is_whitespace)
        && trimmed.starts_with(ALLOWED_PAGE_PREFIX)
}

/// Returns `true` if `s` is a valid 64-character hexadecimal SHA-256 digest.
pub fn is_valid_sha256_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Parses a `SHA256SUMS.txt` or single-file `.sha256` manifest and extracts the
/// lowercase 64-character SHA-256 hex digest matching `asset_name`.
pub fn parse_sha256_for_asset(manifest: &str, asset_name: &str) -> Option<String> {
    let target_lower = asset_name.trim().to_ascii_lowercase();
    let mut single_digest_candidate: Option<String> = None;
    let mut non_empty_lines = 0usize;

    for raw_line in manifest.lines() {
        let line = raw_line.trim().trim_start_matches('\u{feff}');
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        non_empty_lines += 1;

        let mut tokens = line.split_whitespace();
        let first = tokens.next()?;
        if !is_valid_sha256_hex(first) {
            continue;
        }

        if let Some(rest_name) = tokens.next() {
            let cleaned = rest_name
                .trim_start_matches('*')
                .rsplit(['/', '\\'])
                .next()
                .unwrap_or(rest_name)
                .to_ascii_lowercase();
            if cleaned == target_lower {
                return Some(first.to_ascii_lowercase());
            }
        } else {
            single_digest_candidate = Some(first.to_ascii_lowercase());
        }
    }

    if non_empty_lines == 1 {
        single_digest_candidate
    } else {
        None
    }
}

/// Parsed metadata for the latest GitHub release of VeilX.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseInfo {
    /// Raw tag name from GitHub (e.g. `"v0.3.1"`).
    pub tag_name: String,
    /// Normalized semver string without leading `v` (e.g. `"0.3.1"`).
    pub version: String,
    /// Markdown release notes body from GitHub.
    pub body: String,
    /// Web URL to the release page on GitHub.
    pub html_url: String,
    /// Matched Windows installer asset filename (e.g. `"VeilX-Setup-0.3.1.exe"`).
    pub installer_name: Option<String>,
    /// Direct download URL for the installer `.exe` (verified against allowlist).
    pub installer_url: Option<String>,
    /// Optional direct download URL for `SHA256SUMS.txt` or `.sha256` manifest.
    pub checksum_url: Option<String>,
}

/// Result of an on-demand update check against GitHub Releases.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateCheckOutcome {
    /// Current installation is already up to date (or newer than latest release).
    UpToDate { latest: Option<ReleaseInfo> },
    /// A newer semver release is available on GitHub.
    UpdateAvailable(ReleaseInfo),
    /// Network, HTTP 404/rate-limit, or parse error with a Turkish user-facing message.
    Failed(String),
}

/// Visual block classification for parsed GitHub Release notes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReleaseNoteKind {
    Heading1,
    Heading2,
    Divider,
    Bullet,
    SubBullet,
    CodeLine,
    Paragraph,
}

impl ReleaseNoteKind {
    /// Stable integer index matching `ReleaseNoteLine.kind` in Slint.
    pub const fn to_index(self) -> i32 {
        match self {
            Self::Heading1 => 0,
            Self::Heading2 => 1,
            Self::Divider => 2,
            Self::Bullet => 3,
            Self::SubBullet => 4,
            Self::CodeLine => 5,
            Self::Paragraph => 6,
        }
    }
}

/// Single structured line/block produced by [`parse_release_notes`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseNoteBlock {
    pub kind: ReleaseNoteKind,
    /// Optional bold prefix extracted from `**Lead:** body` or `**Lead** (body)` bullets.
    pub lead: String,
    /// Cleaned display text with raw Markdown tokens removed.
    pub text: String,
}

fn strip_markdown_links(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;

    while let Some(open_bracket) = rest.find('[') {
        out.push_str(&rest[..open_bracket]);
        let after_open = &rest[open_bracket + 1..];
        let Some(close_bracket) = after_open.find(']') else {
            out.push('[');
            rest = after_open;
            continue;
        };
        let label = &after_open[..close_bracket];
        let after_close = &after_open[close_bracket + 1..];
        if let Some(after_paren) = after_close.strip_prefix('(') {
            if let Some(close_paren) = after_paren.find(')') {
                out.push_str(label);
                rest = &after_paren[close_paren + 1..];
                continue;
            }
        }
        out.push('[');
        out.push_str(label);
        out.push(']');
        rest = after_close;
    }

    out.push_str(rest);
    out
}

/// Strips inline Markdown formatting (`**`, `__`, `` ` ``) and simplifies `[label](url)` links.
pub fn clean_inline_markdown(input: &str) -> String {
    let unlinked = strip_markdown_links(input);
    let no_bold = unlinked.replace("**", "").replace("__", "");
    let no_code = no_bold.replace('`', "");
    no_code.trim().to_owned()
}

fn split_bold_lead(raw_item: &str) -> (String, String) {
    let trimmed = raw_item.trim();
    if let Some(after_open) = trimmed.strip_prefix("**") {
        if let Some(close_idx) = after_open.find("**") {
            let bold_part = &after_open[..close_idx];
            let remainder = &after_open[close_idx + 2..];
            let (lead_raw, body_raw) = if let Some(after_colon) = remainder.strip_prefix(':') {
                (format!("{bold_part}:"), after_colon)
            } else {
                (bold_part.to_owned(), remainder)
            };
            let lead = clean_inline_markdown(&lead_raw);
            let body = clean_inline_markdown(body_raw);
            if !lead.is_empty() {
                return (lead, body);
            }
        }
    }
    (String::new(), clean_inline_markdown(trimmed))
}

fn is_horizontal_rule(trimmed: &str) -> bool {
    let compact: String = trimmed.chars().filter(|c| !c.is_whitespace()).collect();
    compact.len() >= 3
        && (compact.bytes().all(|b| b == b'-') || compact.bytes().all(|b| b == b'*'))
}

/// Parses raw GitHub Release Markdown into clean, structured UI blocks without external crates.
pub fn parse_release_notes(raw: &str) -> Vec<ReleaseNoteBlock> {
    let mut blocks = Vec::new();
    let mut in_code_block = false;

    for raw_line in raw.lines() {
        let line = raw_line.trim_end_matches('\r');
        let trimmed = line.trim();

        if trimmed.starts_with("```") {
            in_code_block = !in_code_block;
            continue;
        }

        if in_code_block {
            if trimmed.is_empty() {
                continue;
            }
            blocks.push(ReleaseNoteBlock {
                kind: ReleaseNoteKind::CodeLine,
                lead: String::new(),
                text: line.trim_end().to_owned(),
            });
            continue;
        }

        if trimmed.is_empty() {
            continue;
        }

        if is_horizontal_rule(trimmed) {
            if !matches!(
                blocks.last(),
                Some(ReleaseNoteBlock {
                    kind: ReleaseNoteKind::Divider,
                    ..
                })
            ) {
                blocks.push(ReleaseNoteBlock {
                    kind: ReleaseNoteKind::Divider,
                    lead: String::new(),
                    text: String::new(),
                });
            }
            continue;
        }

        if let Some(h1) = trimmed.strip_prefix("# ") {
            let text = clean_inline_markdown(h1);
            if !text.is_empty() {
                blocks.push(ReleaseNoteBlock {
                    kind: ReleaseNoteKind::Heading1,
                    lead: String::new(),
                    text,
                });
            }
            continue;
        }

        if let Some(h_rest) = trimmed
            .strip_prefix("### ")
            .or_else(|| trimmed.strip_prefix("## "))
            .or_else(|| trimmed.strip_prefix("#### "))
        {
            let text = clean_inline_markdown(h_rest);
            if !text.is_empty() {
                blocks.push(ReleaseNoteBlock {
                    kind: ReleaseNoteKind::Heading2,
                    lead: String::new(),
                    text,
                });
            }
            continue;
        }

        let leading_indent = line
            .chars()
            .take_while(|c| *c == ' ' || *c == '\t')
            .map(|c| if c == '\t' { 4usize } else { 1usize })
            .sum::<usize>();
        if let Some(item_rest) = trimmed
            .strip_prefix("- ")
            .or_else(|| trimmed.strip_prefix("* "))
            .or_else(|| trimmed.strip_prefix("• "))
        {
            let (lead, text) = split_bold_lead(item_rest);
            if !lead.is_empty() || !text.is_empty() {
                blocks.push(ReleaseNoteBlock {
                    kind: if leading_indent >= 2 {
                        ReleaseNoteKind::SubBullet
                    } else {
                        ReleaseNoteKind::Bullet
                    },
                    lead,
                    text,
                });
            }
            continue;
        }

        let cleaned = clean_inline_markdown(trimmed);
        if !cleaned.is_empty() {
            blocks.push(ReleaseNoteBlock {
                kind: ReleaseNoteKind::Paragraph,
                lead: String::new(),
                text: cleaned,
            });
        }
    }

    blocks
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_parses_and_compares_versions() {
        assert_eq!(
            SemVer::parse("0.3.0"),
            Some(SemVer {
                major: 0,
                minor: 3,
                patch: 0
            })
        );
        assert_eq!(
            SemVer::parse("v1.2.3"),
            Some(SemVer {
                major: 1,
                minor: 2,
                patch: 3
            })
        );
        assert_eq!(
            SemVer::parse("V0.4.0-beta.1"),
            Some(SemVer {
                major: 0,
                minor: 4,
                patch: 0
            })
        );
        assert_eq!(SemVer::parse("0.3"), None);
        assert_eq!(SemVer::parse("invalid"), None);

        assert!(is_newer_version("0.3.0", "v0.3.1"));
        assert!(is_newer_version("0.3.0", "v0.4.0"));
        assert!(is_newer_version("0.3.0", "v1.0.0"));
        assert!(!is_newer_version("0.3.0", "v0.3.0"));
        assert!(!is_newer_version("0.3.0", "v0.2.1"));
        assert!(!is_newer_version("0.3.0", "not-a-ver"));
    }

    #[test]
    fn download_url_allowlist_blocks_untrusted_hosts() {
        assert!(is_allowed_release_download_url(
            "https://github.com/criyus/VeilX/releases/download/v0.3.1/VeilX-Setup-0.3.1.exe"
        ));
        assert!(is_allowed_release_download_url(
            "https://objects.githubusercontent.com/github-production-release-asset-2e65be/VeilX.exe"
        ));
        assert!(!is_allowed_release_download_url(
            "http://github.com/criyus/VeilX/releases/download/v0.3.1/VeilX-Setup-0.3.1.exe"
        ));
        assert!(!is_allowed_release_download_url(
            "https://github.com/evil/VeilX/releases/download/v0.3.1/VeilX-Setup-0.3.1.exe"
        ));
        assert!(!is_allowed_release_download_url(
            "https://github.com/criyus/VeilX/../../evil.exe"
        ));
        assert!(!is_allowed_release_download_url(
            "https://example.com/VeilX-Setup-0.3.1.exe"
        ));
    }

    #[test]
    fn sha256_manifest_parser_matches_asset_and_single_digest() {
        let digest = "a".repeat(64);
        let other = "b".repeat(64);
        let sums = format!(
            "{other}  other-file.zip\n{digest} *Output/VeilX-Setup-0.3.1.exe\n"
        );
        assert_eq!(
            parse_sha256_for_asset(&sums, "VeilX-Setup-0.3.1.exe"),
            Some(digest.clone())
        );
        assert_eq!(
            parse_sha256_for_asset(&sums, "missing.exe"),
            None
        );

        let single = format!("  {}  \n", "C".repeat(64));
        assert_eq!(
            parse_sha256_for_asset(&single, "VeilX-Setup-0.3.1.exe"),
            Some("c".repeat(64))
        );
    }

    #[test]
    fn release_notes_parser_handles_headings_bullets_code_links_and_dividers() {
        let md = "\
# VeilX `v0.3.0`

---

## Yenilikler
- **Widget Sistemi:** `2x2` modüler düzen
  - **Saat & Dünya Saati** (slot bazlı)
* Düz madde [GitHub](https://github.com/criyus/VeilX) bağlantısı

```powershell
Get-FileHash .\\VeilX-Setup-0.3.0.exe -Algorithm SHA256
```

Normal __paragraf__ metni.
";
        let blocks = parse_release_notes(md);
        assert_eq!(
            blocks,
            vec![
                ReleaseNoteBlock {
                    kind: ReleaseNoteKind::Heading1,
                    lead: String::new(),
                    text: "VeilX v0.3.0".to_owned(),
                },
                ReleaseNoteBlock {
                    kind: ReleaseNoteKind::Divider,
                    lead: String::new(),
                    text: String::new(),
                },
                ReleaseNoteBlock {
                    kind: ReleaseNoteKind::Heading2,
                    lead: String::new(),
                    text: "Yenilikler".to_owned(),
                },
                ReleaseNoteBlock {
                    kind: ReleaseNoteKind::Bullet,
                    lead: "Widget Sistemi:".to_owned(),
                    text: "2x2 modüler düzen".to_owned(),
                },
                ReleaseNoteBlock {
                    kind: ReleaseNoteKind::SubBullet,
                    lead: "Saat & Dünya Saati".to_owned(),
                    text: "(slot bazlı)".to_owned(),
                },
                ReleaseNoteBlock {
                    kind: ReleaseNoteKind::Bullet,
                    lead: String::new(),
                    text: "Düz madde GitHub bağlantısı".to_owned(),
                },
                ReleaseNoteBlock {
                    kind: ReleaseNoteKind::CodeLine,
                    lead: String::new(),
                    text: "Get-FileHash .\\VeilX-Setup-0.3.0.exe -Algorithm SHA256".to_owned(),
                },
                ReleaseNoteBlock {
                    kind: ReleaseNoteKind::Paragraph,
                    lead: String::new(),
                    text: "Normal paragraf metni.".to_owned(),
                },
            ]
        );
    }
}
