use objc2_app_kit::NSWorkspace;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime};

#[derive(Clone, Debug)]
pub struct CleanCandidate {
    pub path: PathBuf,
    pub bytes: u64,
    pub label: Option<String>,
}

#[derive(Clone, Debug)]
pub struct CleanSection {
    pub title: &'static str,
    pub notes: Vec<String>,
    pub candidates: Vec<CleanCandidate>,
}

pub fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME").map(PathBuf::from).filter(|p| p.is_absolute())
}

pub fn running_app_names_lower() -> HashSet<String> {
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

pub fn is_app_running(running: &HashSet<String>, needles: &[&str]) -> bool {
    running.iter().any(|r| needles.iter().any(|n| r.contains(n)))
}

/// Collect installed .app bundle IDs & lowercase names across standard /Applications roots
/// so orphaned leftover cleanup never touches currently installed software.
pub fn installed_app_signatures() -> HashSet<String> {
    let mut sigs = HashSet::new();
    let mut roots = vec![
        PathBuf::from("/Applications"),
        PathBuf::from("/System/Applications"),
    ];
    if let Some(home) = home_dir() {
        roots.push(home.join("Applications"));
    }

    for root in roots {
        let Ok(entries) = fs::read_dir(&root) else {
            continue;
        };
        for entry in entries.flatten() {
            let p = entry.path();
            if p.extension().and_then(|e| e.to_str()) != Some("app") {
                continue;
            }
            if let Some(stem) = p.file_stem().and_then(|s| s.to_str()) {
                sigs.insert(stem.to_ascii_lowercase());
            }
            let plist = p.join("Contents/Info.plist");
            if let Ok(out) = Command::new("/usr/libexec/PlistBuddy")
                .args(["-c", "Print :CFBundleIdentifier", &plist.to_string_lossy()])
                .output()
            {
                if out.status.success() {
                    let bid = String::from_utf8_lossy(&out.stdout).trim().to_ascii_lowercase();
                    if !bid.is_empty() {
                        sigs.insert(bid);
                    }
                }
            }
        }
    }
    sigs
}

pub fn is_older_than_days(path: &Path, days: u64) -> bool {
    let cutoff = SystemTime::now()
        .checked_sub(Duration::from_secs(days * 86_400))
        .unwrap_or(SystemTime::UNIX_EPOCH);
    fs::symlink_metadata(path)
        .ok()
        .and_then(|m| m.modified().ok())
        .map(|mt| mt < cutoff)
        .unwrap_or(false)
}

/// Strict safety denylist: protects credentials, Chromium extension stores/ScriptCache,
/// AI tool state, live tool runtimes/models, and critical macOS system/UI caches.
pub fn is_protected_path(path: &Path) -> bool {
    let raw = path.to_string_lossy();
    let lower = raw.trim_end_matches('/').to_ascii_lowercase();
    if lower.is_empty() || lower == "/" {
        return true;
    }

    if lower.contains("/.ssh")
        || lower.contains("/.gnupg")
        || lower.contains("/.aws")
        || lower.contains("/keychains")
        || lower.contains("/.prometheus/data")
        || lower.contains("/.jupyter/runtime")
        || lower.contains("/.yarn/berry/cache")
        || lower.ends_with("/.gitconfig.lock")
        || lower.contains("/.gitconfig.bak")
        || lower.contains("_history.bak")
    {
        return true;
    }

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

    for protected in [
        "com.apple.fontregistry",
        "com.apple.spotlight",
        "cloudkit",
        "com.apple.systempreferences",
        "com.apple.settings",
        "com.apple.controlcenter",
        "com.apple.finder",
        "com.apple.dock",
        "com.apple.notes",
        "com.apple.passwords",
        "com.apple.keychain",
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

pub fn measure_no_follow(path: &Path, depth: usize) -> (u64, usize) {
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
        let (b, c) = measure_no_follow(&entry.path(), depth + 1);
        total_bytes = total_bytes.saturating_add(b);
        count = count.saturating_add(c);
    }
    (total_bytes, count)
}

pub fn push_candidate_if_cleanable(path: PathBuf, label: Option<String>, out: &mut Vec<CleanCandidate>) -> usize {
    if is_protected_path(&path) {
        return 0;
    }
    let (bytes, count) = measure_no_follow(&path, 0);
    if bytes > 0 || count > 0 {
        out.push(CleanCandidate { path, bytes, label });
        return count.max(1);
    }
    0
}

pub fn collect_children(root: &Path, out: &mut Vec<CleanCandidate>) -> usize {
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
        files += push_candidate_if_cleanable(entry.path(), None, out);
    }
    files
}

pub fn collect_matching_subdirs(
    parent: &Path,
    child_subpaths: &[&str],
    out: &mut Vec<CleanCandidate>,
) -> usize {
    let Ok(entries) = fs::read_dir(parent) else {
        return 0;
    };
    let mut files = 0usize;
    for entry in entries.flatten() {
        let dir = entry.path();
        let Ok(meta) = fs::symlink_metadata(&dir) else {
            continue;
        };
        if meta.file_type().is_symlink() || !meta.is_dir() {
            continue;
        }
        for sub in child_subpaths {
            files += collect_children(&dir.join(sub), out);
        }
    }
    files
}

pub fn remove_candidate_safe(path: &Path, home: &Path) -> Result<u64, ()> {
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
