//! Safe, bounded Windows application shortcut and user file path resolvers
//! for VeilX Assistant actions (`launcher_add`, `launcher_open`, `shelf_add`).
//!
//! Zero `unsafe` code, zero background polling: executes strictly on-demand with
//! explicit depth limits (`MAX_SCAN_DEPTH = 3`) and symlink cycle skipping.

use std::path::{Path, PathBuf};

use veil_core::fold_turkish_lower;

const MAX_SCAN_DEPTH: usize = 3;
const MAX_VISITED_ENTRIES: usize = 2048;

/// Maps common short app names and Turkish aliases to prioritized search keywords.
fn expand_app_aliases(folded_query: &str) -> Vec<String> {
    let compact: String = folded_query
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == ' ')
        .collect();
    let trimmed = compact.trim();
    match trimmed {
        "vscode" | "vs code" | "code" | "visual studio code" => vec![
            "visual studio code".to_owned(),
            "vscode".to_owned(),
            "code".to_owned(),
        ],
        "chrome" | "google chrome" => vec!["google chrome".to_owned(), "chrome".to_owned()],
        "edge" | "microsoft edge" => vec!["microsoft edge".to_owned(), "edge".to_owned()],
        "notepad" | "not defteri" => vec!["not defteri".to_owned(), "notepad".to_owned()],
        "calc" | "calculator" | "hesap makinesi" => vec![
            "hesap makinesi".to_owned(),
            "calculator".to_owned(),
            "calc".to_owned(),
        ],
        "spotify" => vec!["spotify".to_owned()],
        "discord" => vec!["discord".to_owned()],
        "steam" => vec!["steam".to_owned()],
        "terminal" | "windows terminal" | "wt" => {
            vec!["windows terminal".to_owned(), "terminal".to_owned()]
        }
        "powershell" => vec!["windows powershell".to_owned(), "powershell".to_owned()],
        "paint" | "mspaint" => vec!["paint".to_owned(), "mspaint".to_owned()],
        _ => vec![folded_query.to_owned()],
    }
}

fn builtin_system32_fallback(folded_query: &str) -> Option<PathBuf> {
    let sys_root = std::env::var_os("SystemRoot")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    let sys32 = sys_root.join("System32");
    let exe_name = match folded_query {
        "notepad" | "not defteri" => "notepad.exe",
        "calc" | "calculator" | "hesap makinesi" => "calc.exe",
        "cmd" | "komut istemi" => "cmd.exe",
        "paint" | "mspaint" => "mspaint.exe",
        "powershell" => r"WindowsPowerShell\v1.0\powershell.exe",
        _ => return None,
    };
    let candidate = sys32.join(exe_name);
    candidate.is_file().then_some(candidate)
}

fn is_supported_shortcut_or_exe(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("lnk") || ext.eq_ignore_ascii_case("exe"))
}

fn score_app_candidate(path: &Path, keywords: &[String], query_mentions_uninstall: bool) -> i32 {
    let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
        return 0;
    };
    let stem_folded = fold_turkish_lower(stem);
    if stem_folded.is_empty() {
        return 0;
    }

    let mut best = 0i32;
    for (kw_idx, kw) in keywords.iter().enumerate() {
        let priority_bonus = i32::try_from(keywords.len().saturating_sub(kw_idx)).unwrap_or(0);
        let base = if stem_folded == *kw {
            100 + priority_bonus * 2
        } else if stem_folded.starts_with(kw.as_str()) {
            82 + priority_bonus
        } else if stem_folded.contains(kw.as_str()) {
            64 + priority_bonus
        } else {
            0
        };
        if base > best {
            best = base;
        }
    }

    if best == 0 {
        return 0;
    }

    // Prefer `.lnk` Start Menu / Desktop shortcuts over raw helper `.exe` files when tied.
    if path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("lnk"))
    {
        best += 6;
    }

    if !query_mentions_uninstall
        && (stem_folded.contains("uninstall")
            || stem_folded.contains("kaldir")
            || stem_folded.contains("readme")
            || stem_folded.contains("help"))
    {
        best -= 50;
    }

    best.max(0)
}

fn resolve_app_in_roots(query: &str, roots: &[PathBuf]) -> Option<PathBuf> {
    let trimmed = query.trim().trim_matches('"').trim_matches('\'');
    if trimmed.is_empty() {
        return None;
    }

    // Direct path fast-path when the user or model supplied a real `.exe`/`.lnk`.
    let direct = PathBuf::from(trimmed);
    if direct.is_file() && is_supported_shortcut_or_exe(&direct) {
        return Some(direct);
    }

    let folded = fold_turkish_lower(trimmed);
    if folded.is_empty() {
        return None;
    }
    let keywords = expand_app_aliases(&folded);
    let query_mentions_uninstall = folded.contains("uninstall") || folded.contains("kaldir");

    let mut best_match: Option<(i32, usize, PathBuf)> = None;
    let mut visited = 0usize;

    for root in roots {
        if !root.is_dir() {
            continue;
        }
        let mut stack: Vec<(PathBuf, usize)> = vec![(root.clone(), 0)];
        while let Some((dir, depth)) = stack.pop() {
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                visited = visited.saturating_add(1);
                if visited > MAX_VISITED_ENTRIES {
                    break;
                }
                let Ok(ft) = entry.file_type() else {
                    continue;
                };
                // Skip symlinks / junction reparse points to prevent directory cycles.
                if ft.is_symlink() {
                    continue;
                }
                let path = entry.path();
                if ft.is_dir() {
                    if depth < MAX_SCAN_DEPTH {
                        stack.push((path, depth + 1));
                    }
                    continue;
                }
                if !ft.is_file() || !is_supported_shortcut_or_exe(&path) {
                    continue;
                }
                let score = score_app_candidate(&path, &keywords, query_mentions_uninstall);
                if score > 0 {
                    let name_len = path
                        .file_stem()
                        .map(|s| s.len())
                        .unwrap_or(usize::MAX);
                    let replace = match &best_match {
                        None => true,
                        Some((best_score, best_len, _)) => {
                            score > *best_score || (score == *best_score && name_len < *best_len)
                        }
                    };
                    if replace {
                        best_match = Some((score, name_len, path));
                    }
                }
            }
            if visited > MAX_VISITED_ENTRIES {
                break;
            }
        }
    }

    best_match
        .map(|(_, _, p)| p)
        .or_else(|| builtin_system32_fallback(&folded))
}

/// Resolves a user application name or alias (e.g. `"vscode"`, `"Discord"`, `"Chrome"`)
/// into a real `.lnk` or `.exe` path by scanning Start Menu Programs (user & system)
/// and Desktop with `max_depth = 3` and symlink cycle protection.
pub fn resolve_app_shortcut(query: &str) -> Option<PathBuf> {
    let mut roots: Vec<PathBuf> = Vec::with_capacity(4);
    if let Some(appdata) = std::env::var_os("APPDATA") {
        roots.push(
            PathBuf::from(appdata)
                .join("Microsoft")
                .join("Windows")
                .join("Start Menu")
                .join("Programs"),
        );
    }
    if let Some(program_data) = std::env::var_os("ProgramData") {
        roots.push(
            PathBuf::from(program_data)
                .join("Microsoft")
                .join("Windows")
                .join("Start Menu")
                .join("Programs"),
        );
    }
    if let Some(user_profile) = std::env::var_os("USERPROFILE") {
        roots.push(PathBuf::from(user_profile).join("Desktop"));
    }
    if let Some(public_dir) = std::env::var_os("PUBLIC") {
        roots.push(PathBuf::from(public_dir).join("Desktop"));
    }

    resolve_app_in_roots(query, &roots)
}

fn map_well_known_folder<'a>(segment_folded: &str) -> Option<&'a str> {
    match segment_folded {
        "masaustu" | "masaustum" | "desktop" => Some("Desktop"),
        "indirilenler" | "downloads" => Some("Downloads"),
        "belgeler" | "belgelerim" | "documents" => Some("Documents"),
        "resimler" | "resimlerim" | "pictures" | "fotograflar" => Some("Pictures"),
        "videolar" | "videos" => Some("Videos"),
        "muzik" | "muzikler" | "music" => Some("Music"),
        _ => None,
    }
}

fn fuzzy_match_child_in_dir(dir: &Path, target: &str) -> Option<PathBuf> {
    if !dir.is_dir() {
        return None;
    }
    let exact = dir.join(target);
    if exact.exists() {
        return Some(exact);
    }

    let needle = fold_turkish_lower(target);
    if needle.is_empty() {
        return None;
    }

    let entries = std::fs::read_dir(dir).ok()?;
    let mut best: Option<(i32, usize, PathBuf)> = None;

    for entry in entries.flatten() {
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        let name_folded = fold_turkish_lower(&name_str);
        let stem_folded = Path::new(name_str.as_ref())
            .file_stem()
            .and_then(|s| s.to_str())
            .map(fold_turkish_lower)
            .unwrap_or_default();

        let score = if name_folded == needle {
            100
        } else if stem_folded == needle {
            95
        } else if name_folded.starts_with(&needle) || stem_folded.starts_with(&needle) {
            80
        } else if name_folded.contains(&needle) {
            60
        } else {
            0
        };

        if score > 0 {
            let path = entry.path();
            if path.exists() {
                let len = name_str.len();
                let replace = match &best {
                    None => true,
                    Some((best_score, best_len, _)) => {
                        score > *best_score || (score == *best_score && len < *best_len)
                    }
                };
                if replace {
                    best = Some((score, len, path));
                }
            }
        }
    }

    best.map(|(_, _, p)| p)
}

fn resolve_segments_fuzzy(base: &Path, segments: &[&str]) -> Option<PathBuf> {
    let mut current = base.to_path_buf();
    for seg in segments {
        let trimmed = seg.trim();
        if trimmed.is_empty() || trimmed == "." {
            continue;
        }
        if trimmed == ".." {
            return None;
        }
        current = fuzzy_match_child_in_dir(&current, trimmed)?;
    }
    current.exists().then_some(current)
}

fn resolve_user_path_with_profile(raw: &str, user_profile: Option<&Path>) -> Option<PathBuf> {
    let cleaned = raw.trim().trim_matches('"').trim_matches('\'');
    if cleaned.is_empty() {
        return None;
    }

    let normalized = cleaned.replace('/', "\\");
    let direct = PathBuf::from(&normalized);
    if direct.exists() {
        return Some(direct);
    }

    // If a full drive path was passed with slightly wrong casing/Turkish characters in the leaf,
    // attempt a fuzzy match inside its existing parent directory.
    if direct.is_absolute() {
        if let (Some(parent), Some(leaf)) = (
            direct.parent(),
            direct.file_name().and_then(|n| n.to_str()),
        ) {
            if let Some(found) = fuzzy_match_child_in_dir(parent, leaf) {
                return Some(found);
            }
        }
        return None;
    }

    let profile = user_profile?;
    let trimmed_rel = normalized
        .strip_prefix("~\\")
        .or_else(|| normalized.strip_prefix('~'))
        .unwrap_or(&normalized);

    let raw_segments: Vec<&str> = trimmed_rel
        .split('\\')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if raw_segments.is_empty() {
        return None;
    }

    // Check if the first segment maps to a known Turkish/English user folder.
    let first_folded = fold_turkish_lower(raw_segments[0]);
    if let Some(folder_name) = map_well_known_folder(&first_folded) {
        let base = profile.join(folder_name);
        if raw_segments.len() == 1 {
            return base.exists().then_some(base);
        }
        return resolve_segments_fuzzy(&base, &raw_segments[1..]);
    }

    // Support natural Turkish phrasing like "masaüstündeki rapor.pdf" or "indirilenlerdeki cv".
    if raw_segments.len() == 1 {
        let tokens: Vec<&str> = raw_segments[0].split_whitespace().collect();
        if tokens.len() >= 2 {
            let head = fold_turkish_lower(tokens[0]);
            let folder_opt = if head.starts_with("masaustu") || head.starts_with("desktop") {
                Some("Desktop")
            } else if head.starts_with("indirilen") || head.starts_with("download") {
                Some("Downloads")
            } else if head.starts_with("belge") || head.starts_with("document") {
                Some("Documents")
            } else if head.starts_with("resim") || head.starts_with("picture") {
                Some("Pictures")
            } else {
                None
            };
            if let Some(folder_name) = folder_opt {
                let remainder = tokens[1..].join(" ");
                let base = profile.join(folder_name);
                if let Some(found) = fuzzy_match_child_in_dir(&base, &remainder) {
                    return Some(found);
                }
            }
        }
    }

    // Try relative to `%USERPROFILE%` first, then search Desktop -> Downloads -> Documents -> Pictures.
    if let Some(found) = resolve_segments_fuzzy(profile, &raw_segments) {
        return Some(found);
    }
    for folder in ["Desktop", "Downloads", "Documents", "Pictures"] {
        let base = profile.join(folder);
        if let Some(found) = resolve_segments_fuzzy(&base, &raw_segments) {
            return Some(found);
        }
    }

    None
}

/// Resolves a user-supplied file/folder path (supporting Turkish & English shortcuts such as
/// `Masaüstü`, `İndirilenler`, `Belgeler`, `Resimler`, full paths, and case/Turkish-character
/// tolerant matching in the parent folder) and verifies that the target exists on disk.
pub fn resolve_user_path(raw: &str) -> Option<PathBuf> {
    let profile = std::env::var_os("USERPROFILE").map(PathBuf::from);
    resolve_user_path_with_profile(raw, profile.as_deref())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_temp_root(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "veil_win32_resolver_{tag}_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::create_dir_all(&dir);
        dir
    }

    #[test]
    fn resolves_app_shortcuts_by_alias_and_avoids_uninstallers() {
        let root = make_temp_root("apps");
        let vscode_dir = root.join("Visual Studio Code");
        let _ = std::fs::create_dir_all(&vscode_dir);
        let vscode_lnk = vscode_dir.join("Visual Studio Code.lnk");
        let vscode_uninst = vscode_dir.join("Uninstall Visual Studio Code.lnk");
        let _ = std::fs::write(&vscode_lnk, b"");
        let _ = std::fs::write(&vscode_uninst, b"");

        let discord_lnk = root.join("Discord.lnk");
        let _ = std::fs::write(&discord_lnk, b"");

        let roots = vec![root.clone()];
        assert_eq!(resolve_app_in_roots("vscode", &roots), Some(vscode_lnk.clone()));
        assert_eq!(resolve_app_in_roots("VS Code", &roots), Some(vscode_lnk));
        assert_eq!(resolve_app_in_roots("discord", &roots), Some(discord_lnk));
        assert_eq!(resolve_app_in_roots("nonexistent-xyz-app-999", &roots), None);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn resolves_turkish_user_folders_and_fuzzy_filenames() {
        let profile = make_temp_root("profile");
        let desktop = profile.join("Desktop");
        let downloads = profile.join("Downloads");
        let _ = std::fs::create_dir_all(&desktop);
        let _ = std::fs::create_dir_all(&downloads);

        let report = desktop.join("Aylık Rapor.pdf");
        let archive = downloads.join("sunum_taslak.zip");
        let _ = std::fs::write(&report, b"pdf");
        let _ = std::fs::write(&archive, b"zip");

        assert_eq!(
            resolve_user_path_with_profile("Masaüstü/aylik rapor", Some(&profile)),
            Some(report.clone())
        );
        assert_eq!(
            resolve_user_path_with_profile("desktop\\Aylık Rapor.pdf", Some(&profile)),
            Some(report.clone())
        );
        assert_eq!(
            resolve_user_path_with_profile("İndirilenler/sunum", Some(&profile)),
            Some(archive)
        );
        assert_eq!(
            resolve_user_path_with_profile("aylik rapor", Some(&profile)),
            Some(report)
        );
        assert_eq!(
            resolve_user_path_with_profile("Masaüstü/olmayan_dosya_999.txt", Some(&profile)),
            None
        );

        let _ = std::fs::remove_dir_all(&profile);
    }
}
