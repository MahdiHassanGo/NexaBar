use objc2_app_kit::NSWorkspace;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
pub struct CleanCandidate {
    pub path: PathBuf,
    pub bytes: u64,
    pub delete_self: bool, // false = clear directory children, keep dir
}

#[derive(Clone, Debug)]
pub struct CleanCategory {
    pub id: &'static str,
    pub title: &'static str,
    pub subtitle: &'static str,
    pub default_enabled: bool,
    pub bytes: u64,
    pub item_count: usize,
    pub skipped_note: Option<String>,
    pub candidates: Vec<CleanCandidate>,
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME").map(PathBuf::from).filter(|p| p.is_absolute())
}

fn running_app_names_lower() -> HashSet<String> {
    let mut set = HashSet::new();
    let ws = NSWorkspace::sharedWorkspace();
    for app in ws.runningApplications().iter() {
        if let Some(name) = app.localizedName() {
            set.insert(name.to_string().to_lowercase());
        }
        if let Some(bid) = app.bundleIdentifier() {
            set.insert(bid.to_string().to_lowercase());
        }
    }
    set
}

/// Mole `should_protect_path` + `SAFETY_WHITELIST_PATTERNS` rules:
/// Never clean credentials, Chromium extension stores/ScriptCache, AI data,
/// live tool runtimes/models, or critical macOS UI caches.
pub fn is_protected_path(path: &Path) -> bool {
    let raw = path.to_string_lossy();
    let lower = raw.trim_end_matches('/').to_ascii_lowercase();
    if lower.is_empty() || lower == "/" {
        return true;
    }

    // Credentials & shell histories
    if lower.contains("/.ssh")
        || lower.contains("/.gnupg")
        || lower.contains("/.aws")
        || lower.contains("/.prometheus/data")
        || lower.contains("/.jupyter/runtime")
        || lower.contains("/.yarn/berry/cache")
        || lower.ends_with("/.gitconfig.lock")
        || lower.contains("/.gitconfig.bak")
        || lower.contains("_history.bak")
    {
        return true;
    }

    // AI tool state & local model stores
    if lower.contains("/.claude")
        || lower.contains("/.codex")
        || lower.contains("/.grok")
        || lower.contains("/.gemini/antigravity")
        || lower.contains("/library/caches/llama.cpp")
        || lower.contains("/library/caches/buzz")
        || lower.contains("/library/caches/codex")
    {
        return true;
    }

    // Chromium extension settings/rules/MV3 ScriptCache & Database
    for ext_dir in [
        "/local extension settings",
        "/sync extension settings",
        "/managed extension settings",
        "/extension state",
        "/extension rules",
        "/extension scripts",
        "/service worker/scriptcache",
        "/service worker/database",
    ] {
        if lower.contains(ext_dir) {
            return true;
        }
    }

    // Browser runners / virtualenvs / live package links / OrbStack
    for protected in [
        "/library/caches/com.apple.fontregistry",
        "/library/caches/com.apple.spotlight",
        "/library/caches/cloudkit",
        "/library/caches/com.apple.systempreferences",
        "/library/caches/com.apple.settings",
        "/library/caches/com.apple.controlcenter",
        "/library/caches/com.apple.finder",
        "/library/caches/com.apple.dock",
        "/library/caches/kitty",
        "/library/caches/pypoetry/virtualenvs",
        "/library/caches/org.r-project.r/r/renv",
        "/library/caches/pnpm/dlx",
        "/library/caches/pdm/packages",
        "/library/caches/pdm/plugins",
        "/library/caches/ms-playwright",
        "/library/caches/camoufox",
        "/library/caches/cypress",
        "/.cache/puppeteer",
        "/dev.orbstack",
        "/.orbstack",
    ] {
        if lower.contains(protected) {
            return true;
        }
    }

    false
}

/// Recursive directory/file byte size without following symlinks.
fn measure_no_follow(path: &Path, depth: usize) -> (u64, usize) {
    if depth > 24 || is_protected_path(path) {
        return (0, 0);
    }
    let Ok(meta) = fs::symlink_metadata(path) else {
        return (0, 0);
    };
    if meta.file_type().is_symlink() {
        return (0, 0);
    }
    if meta.is_file() {
        return (meta.len(), 1);
    }
    if !meta.is_dir() {
        return (0, 0);
    }

    let Ok(entries) = fs::read_dir(path) else {
        return (0, 0);
    };
    let mut total_bytes = 0u64;
    let mut count = 0usize;
    for entry in entries.flatten() {
        let child = entry.path();
        let (b, c) = measure_no_follow(&child, depth + 1);
        total_bytes = total_bytes.saturating_add(b);
        count = count.saturating_add(c);
    }
    (total_bytes, count)
}

fn collect_children(root: &Path, out: &mut Vec<CleanCandidate>) -> usize {
    if is_protected_path(root) {
        return 0;
    }
    let Ok(meta) = fs::symlink_metadata(root) else {
        return 0;
    };
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return 0;
    }
    let Ok(entries) = fs::read_dir(root) else {
        return 0;
    };
    let mut files = 0usize;
    for entry in entries.flatten() {
        let p = entry.path();
        if is_protected_path(&p) {
            continue;
        }
        let (bytes, count) = measure_no_follow(&p, 0);
        if bytes > 0 || count > 0 {
            out.push(CleanCandidate {
                path: p,
                bytes,
                delete_self: true,
            });
            files += count.max(1);
        }
    }
    files
}

fn collect_matching_subdirs(
    parent: &Path,
    child_subpaths: &[&str],
    out: &mut Vec<CleanCandidate>,
) -> usize {
    let Ok(entries) = fs::read_dir(parent) else {
        return 0;
    };
    let mut files = 0usize;
    for entry in entries.flatten() {
        let profile_dir = entry.path();
        let Ok(meta) = fs::symlink_metadata(&profile_dir) else {
            continue;
        };
        if meta.file_type().is_symlink() || !meta.is_dir() {
            continue;
        }
        for sub in child_subpaths {
            let target = profile_dir.join(sub);
            files += collect_children(&target, out);
        }
    }
    files
}

fn is_browser_running(running: &HashSet<String>, needles: &[&str]) -> bool {
    running.iter().any(|r| needles.iter().any(|n| r.contains(n)))
}

pub fn scan_all() -> Vec<CleanCategory> {
    let Some(home) = home_dir() else {
        return Vec::new();
    };
    let running = running_app_names_lower();

    // 1. User Caches & Logs
    let mut user_cands = Vec::new();
    let mut user_items = 0usize;
    user_items += collect_children(&home.join("Library/Caches"), &mut user_cands);
    user_items += collect_children(&home.join("Library/Logs"), &mut user_cands);
    // Avoid double counting Chromium / Xcode roots covered by dedicated categories
    let dedicated_prefixes = [
        home.join("Library/Caches/com.apple.Safari"),
        home.join("Library/Caches/Google/Chrome"),
        home.join("Library/Caches/BraveSoftware"),
        home.join("Library/Caches/Arc"),
        home.join("Library/Caches/Microsoft Edge"),
        home.join("Library/Caches/Vivaldi"),
        home.join("Library/Caches/Firefox"),
        home.join("Library/Caches/com.apple.dt.Xcode"),
        home.join("Library/Caches/Homebrew"),
        home.join("Library/Caches/Yarn"),
        home.join("Library/Caches/pnpm"),
        home.join("Library/Caches/pip"),
        home.join("Library/Caches/go-build"),
        home.join("Library/Caches/com.apple.amp.itunesswupdate"),
    ];
    user_cands.retain(|c| !dedicated_prefixes.iter().any(|p| c.path.starts_with(p)));
    let user_bytes: u64 = user_cands.iter().map(|c| c.bytes).sum();

    // 2. Browser Caches (skip running browsers to avoid corrupting live HTTP cache)
    let mut browser_cands = Vec::new();
    let mut browser_items = 0usize;
    let mut skipped_browsers = Vec::new();

    if !is_browser_running(&running, &["safari", "com.apple.safari"]) {
        browser_items += collect_children(&home.join("Library/Caches/com.apple.Safari"), &mut browser_cands);
    } else if home.join("Library/Caches/com.apple.Safari").exists() {
        skipped_browsers.push("Safari");
    }

    let chromium_specs: [(&str, &[&str], &str, &str); 5] = [
        ("Chrome", &["google chrome", "com.google.chrome"], "Library/Caches/Google/Chrome", "Library/Application Support/Google/Chrome"),
        ("Brave", &["brave browser", "com.brave.browser"], "Library/Caches/BraveSoftware/Brave-Browser", "Library/Application Support/BraveSoftware/Brave-Browser"),
        ("Arc", &["arc", "company.thebrowser.browser"], "Library/Caches/Arc", "Library/Application Support/Arc/User Data"),
        ("Edge", &["microsoft edge", "com.microsoft.edgemac"], "Library/Caches/Microsoft Edge", "Library/Application Support/Microsoft Edge"),
        ("Vivaldi", &["vivaldi", "com.vivaldi.vivaldi"], "Library/Caches/Vivaldi", "Library/Application Support/Vivaldi"),
    ];
    let chromium_profile_leaves = [
        "Code Cache",
        "GPUCache",
        "DawnCache",
        "GraphiteDawnCache",
        "ShaderCache",
        "Service Worker/CacheStorage",
    ];
    for (label, procs, cache_rel, support_rel) in chromium_specs {
        let cache_dir = home.join(cache_rel);
        let support_dir = home.join(support_rel);
        if is_browser_running(&running, procs) {
            if cache_dir.exists() || support_dir.exists() {
                skipped_browsers.push(label);
            }
            continue;
        }
        browser_items += collect_children(&cache_dir, &mut browser_cands);
        browser_items += collect_matching_subdirs(&support_dir, &chromium_profile_leaves, &mut browser_cands);
    }

    if !is_browser_running(&running, &["firefox", "org.mozilla.firefox"]) {
        browser_items += collect_children(&home.join("Library/Caches/Firefox"), &mut browser_cands);
        browser_items += collect_matching_subdirs(
            &home.join("Library/Application Support/Firefox/Profiles"),
            &["cache2"],
            &mut browser_cands,
        );
    } else if home.join("Library/Caches/Firefox").exists() {
        skipped_browsers.push("Firefox");
    }
    let browser_bytes: u64 = browser_cands.iter().map(|c| c.bytes).sum();
    let browser_skip_note = if skipped_browsers.is_empty() {
        None
    } else {
        Some(format!("Skipped running: {}", skipped_browsers.join(", ")))
    };

    // 3. Developer Tools & Caches
    let mut dev_cands = Vec::new();
    let mut dev_items = 0usize;
    let dev_roots = [
        "Library/Developer/Xcode/DerivedData",
        "Library/Developer/Xcode/Archives",
        "Library/Caches/com.apple.dt.Xcode",
        ".cargo/registry/cache",
        ".rustup/downloads",
        ".npm/_cacache",
        "Library/Caches/Yarn",
        "Library/Caches/pnpm",
        ".bun/install/cache",
        ".turbo/cache",
        ".vite/cache",
        ".cache/pip",
        "Library/Caches/pip",
        ".cache/uv",
        ".cache/ruff",
        ".cache/mypy",
        ".pytest_cache",
        "Library/Caches/Homebrew",
        "Library/Caches/go-build",
        ".gradle/caches",
    ];
    for rel in dev_roots {
        dev_items += collect_children(&home.join(rel), &mut dev_cands);
    }
    let dev_bytes: u64 = dev_cands.iter().map(|c| c.bytes).sum();

    // 4. App Support Logs & Firmware Updates
    let mut app_cands = Vec::new();
    let mut app_items = 0usize;
    app_items += collect_children(&home.join("Library/Application Support/CrashReporter"), &mut app_cands);
    app_items += collect_matching_subdirs(
        &home.join("Library/Application Support"),
        &["logs", "Logs", "Crashpad/completed"],
        &mut app_cands,
    );
    app_items += collect_children(&home.join("Library/iTunes/iPhone Software Updates"), &mut app_cands);
    app_items += collect_children(&home.join("Library/Caches/com.apple.amp.itunesswupdate"), &mut app_cands);
    let app_bytes: u64 = app_cands.iter().map(|c| c.bytes).sum();

    // 5. Trash (opt-in by default to prevent accidental loss)
    let mut trash_cands = Vec::new();
    let trash_items = collect_children(&home.join(".Trash"), &mut trash_cands);
    let trash_bytes: u64 = trash_cands.iter().map(|c| c.bytes).sum();

    vec![
        CleanCategory {
            id: "user_caches",
            title: "User Caches & Logs",
            subtitle: "~/Library/Caches & ~/Library/Logs (safe items)",
            default_enabled: true,
            bytes: user_bytes,
            item_count: user_items,
            skipped_note: None,
            candidates: user_cands,
        },
        CleanCategory {
            id: "browsers",
            title: "Browser Caches",
            subtitle: "Safari, Chrome, Brave, Arc, Edge, Firefox caches",
            default_enabled: true,
            bytes: browser_bytes,
            item_count: browser_items,
            skipped_note: browser_skip_note,
            candidates: browser_cands,
        },
        CleanCategory {
            id: "dev",
            title: "Developer Caches",
            subtitle: "Xcode, Cargo, npm, Yarn, pnpm, pip/uv, Homebrew",
            default_enabled: true,
            bytes: dev_bytes,
            item_count: dev_items,
            skipped_note: None,
            candidates: dev_cands,
        },
        CleanCategory {
            id: "app_logs",
            title: "App Logs & Firmware",
            subtitle: "Crash reports, app logs & old iOS firmware files",
            default_enabled: true,
            bytes: app_bytes,
            item_count: app_items,
            skipped_note: None,
            candidates: app_cands,
        },
        CleanCategory {
            id: "trash",
            title: "Trash",
            subtitle: "~/.Trash (unchecked by default for safety)",
            default_enabled: false,
            bytes: trash_bytes,
            item_count: trash_items,
            skipped_note: None,
            candidates: trash_cands,
        },
    ]
}

fn remove_candidate_safe(path: &Path, home: &Path) -> Result<u64, ()> {
    if is_protected_path(path) || !path.starts_with(home) || path == home {
        return Err(());
    }
    let meta = fs::symlink_metadata(path).map_err(|_| ())?;
    if meta.file_type().is_symlink() {
        return Err(());
    }
    let (bytes, _) = measure_no_follow(path, 0);
    if meta.is_dir() {
        fs::remove_dir_all(path).map_err(|_| ())?;
    } else {
        fs::remove_file(path).map_err(|_| ())?;
    }
    Ok(bytes)
}

pub fn clean_selected(
    categories: &[CleanCategory],
    selected: &HashMap<String, bool>,
) -> (u64, usize, usize) {
    let Some(home) = home_dir() else {
        return (0, 0, 0);
    };
    let mut freed_bytes = 0u64;
    let mut removed = 0usize;
    let mut failed = 0usize;

    for cat in categories {
        let on = selected.get(cat.id).copied().unwrap_or(cat.default_enabled);
        if !on {
            continue;
        }
        for cand in &cat.candidates {
            if cand.delete_self {
                match remove_candidate_safe(&cand.path, &home) {
                    Ok(b) => {
                        freed_bytes = freed_bytes.saturating_add(b.max(cand.bytes));
                        removed += 1;
                    }
                    Err(()) => failed += 1,
                }
            }
        }
    }
    (freed_bytes, removed, failed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn protects_critical_paths_and_extensions() {
        assert!(is_protected_path(Path::new("/Users/alice/.ssh/id_ed25519")));
        assert!(is_protected_path(Path::new("/Users/alice/.gnupg/private-keys")));
        assert!(is_protected_path(Path::new("/Users/alice/.gemini/antigravity/brain")));
        assert!(is_protected_path(Path::new("/Users/alice/.claude/plans/p.md")));
        assert!(is_protected_path(Path::new(
            "/Users/alice/Library/Application Support/Google/Chrome/Default/Local Extension Settings/abc"
        )));
        assert!(is_protected_path(Path::new(
            "/Users/alice/Library/Application Support/Google/Chrome/Default/Service Worker/ScriptCache/x"
        )));
        assert!(is_protected_path(Path::new("/Users/alice/Library/Caches/com.apple.Spotlight")));
        assert!(is_protected_path(Path::new("/Users/alice/Library/Caches/llama.cpp/model.gguf")));
        assert!(!is_protected_path(Path::new(
            "/Users/alice/Library/Caches/Google/Chrome/Default/Cache/data_0"
        )));
    }

    #[test]
    fn collect_and_measure_skips_symlinks() {
        let tmp = std::env::temp_dir().join(format!("nexabar_cleaner_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        let cache_dir = tmp.join("caches");
        let outside_dir = tmp.join("outside_secret");
        fs::create_dir_all(&cache_dir).unwrap();
        fs::create_dir_all(&outside_dir).unwrap();
        fs::write(cache_dir.join("temp.bin"), b"12345678").unwrap();
        fs::write(outside_dir.join("keep.txt"), b"must_not_be_deleted").unwrap();
        symlink(&outside_dir, cache_dir.join("linked_secret")).unwrap();

        let mut cands = Vec::new();
        let items = collect_children(&cache_dir, &mut cands);
        assert_eq!(items, 1);
        assert_eq!(cands.len(), 1);
        assert_eq!(cands[0].path, cache_dir.join("temp.bin"));
        assert_eq!(cands[0].bytes, 8);

        // Cleaning the candidate removes temp.bin and preserves linked_secret & outside_dir
        assert!(remove_candidate_safe(&cache_dir.join("linked_secret"), &tmp).is_err());
        assert_eq!(remove_candidate_safe(&cands[0].path, &tmp), Ok(8));
        assert!(outside_dir.join("keep.txt").exists());

        let _ = fs::remove_dir_all(&tmp);
    }
}
