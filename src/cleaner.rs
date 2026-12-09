use objc2_app_kit::NSWorkspace;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime};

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
    pub requires_admin: bool,
    pub bytes: u64,
    pub item_count: usize,
    pub skipped_note: Option<String>,
    pub candidates: Vec<CleanCandidate>,
}

const SYSTEM_CLEAN_SCRIPT: &str = r#"#!/bin/bash
set -u
FREED=0
REMOVED=0

add_file_size() {
    local f="$1"
    local sz
    sz=$(stat -f%z "$f" 2>/dev/null || echo 0)
    [[ "$sz" =~ ^[0-9]+$ ]] || sz=0
    FREED=$((FREED + sz))
}

clean_old_files() {
    local dir="$1"
    local maxdepth="$2"
    local age_days="$3"
    shift 3
    [ -d "$dir" ] && [ ! -L "$dir" ] || return 0
    while IFS= read -r -d '' f; do
        [ -L "$f" ] && continue
        add_file_size "$f"
        if rm -f "$f" 2>/dev/null; then
            REMOVED=$((REMOVED + 1))
        fi
    done < <(find "$dir" -maxdepth "$maxdepth" -type f -mtime +"$age_days" "$@" -print0 2>/dev/null || true)
}

# Mole clean_deep_system targets (never touches /Library/Updates, /macOS Install Data, or active .PLSQL)
clean_old_files "/Library/Caches" 5 7 \( -name "*.cache" -o -name "*.tmp" -o -name "*.log" \)
clean_old_files "/Library/Logs/DiagnosticReports" 1 7
clean_old_files "/private/var/log" 3 7 -name "*.log"
clean_old_files "/Library/Logs/Adobe" 4 7
clean_old_files "/Library/Logs/CreativeCloud" 4 7
clean_old_files "/private/var/db/DiagnosticPipeline" 3 7
clean_old_files "/private/var/db/powerlog" 3 7 ! -name "*.PLSQL*"
clean_old_files "/private/var/db/reportmemoryexception/MemoryLimitViolations" 2 30

if [ -f "/Library/Logs/adobegc.log" ] && [ ! -L "/Library/Logs/adobegc.log" ]; then
    if find "/Library/Logs/adobegc.log" -mtime +7 -print -quit 2>/dev/null | grep -q .; then
        add_file_size "/Library/Logs/adobegc.log"
        rm -f "/Library/Logs/adobegc.log" 2>/dev/null && REMOVED=$((REMOVED + 1))
    fi
fi

if [ -e "/Library/Caches/com.apple.iconservices.store" ] && [ ! -L "/Library/Caches/com.apple.iconservices.store" ]; then
    kb=$(du -sk "/Library/Caches/com.apple.iconservices.store" 2>/dev/null | awk '{print $1}')
    [[ "${kb:-0}" =~ ^[0-9]+$ ]] && FREED=$((FREED + kb * 1024))
    rm -rf "/Library/Caches/com.apple.iconservices.store" 2>/dev/null && REMOVED=$((REMOVED + 1))
fi

# Stale Metal/GPU shader caches (>1 day untouched) under /private/var/folders/*/*/C/
for gpu_dir in /private/var/folders/*/*/C/*/com.apple.metal /private/var/folders/*/*/C/*/com.apple.metalfe /private/var/folders/*/*/C/*/com.apple.gpuarchiver; do
    [ -d "$gpu_dir" ] && [ ! -L "$gpu_dir" ] || continue
    recent=$(find "$gpu_dir" -type f -mtime -1 -print -quit 2>/dev/null || true)
    [ -z "$recent" ] || continue
    kb=$(du -sk "$gpu_dir" 2>/dev/null | awk '{print $1}')
    [[ "${kb:-0}" =~ ^[0-9]+$ ]] && FREED=$((FREED + kb * 1024))
    rm -rf "$gpu_dir" 2>/dev/null && REMOVED=$((REMOVED + 1))
done

echo "FREED:${FREED} REMOVED:${REMOVED}"
"#;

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

fn scan_old_files_preview(
    dir: &Path,
    maxdepth: usize,
    age_days: u64,
    exts: Option<&[&str]>,
) -> (u64, usize) {
    let cutoff = SystemTime::now()
        .checked_sub(Duration::from_secs(age_days * 86_400))
        .unwrap_or(SystemTime::UNIX_EPOCH);
    let mut stack = vec![(dir.to_path_buf(), 0usize)];
    let mut total_bytes = 0u64;
    let mut count = 0usize;

    while let Some((cur, depth)) = stack.pop() {
        let Ok(entries) = fs::read_dir(&cur) else {
            continue;
        };
        for entry in entries.flatten() {
            let p = entry.path();
            let Ok(meta) = fs::symlink_metadata(&p) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                if depth + 1 < maxdepth {
                    stack.push((p, depth + 1));
                }
            } else if meta.is_file() {
                if let Some(allowed) = exts {
                    let matches_ext = p
                        .extension()
                        .and_then(|e| e.to_str())
                        .map(|e| allowed.iter().any(|a| e.eq_ignore_ascii_case(a)))
                        .unwrap_or(false);
                    if !matches_ext {
                        continue;
                    }
                }
                if meta.modified().map(|m| m < cutoff).unwrap_or(false) {
                    total_bytes = total_bytes.saturating_add(meta.len());
                    count += 1;
                }
            }
        }
    }
    (total_bytes, count)
}

fn scan_system_preview() -> (u64, usize) {
    let mut bytes = 0u64;
    let mut items = 0usize;
    for (dir, depth, age, exts) in [
        ("/Library/Caches", 5usize, 7u64, Some(&["cache", "tmp", "log"][..])),
        ("/Library/Logs/DiagnosticReports", 1, 7, None),
        ("/Library/Logs/Adobe", 4, 7, None),
        ("/Library/Logs/CreativeCloud", 4, 7, None),
        ("/private/var/log", 3, 7, Some(&["log"][..])),
    ] {
        let (b, c) = scan_old_files_preview(Path::new(dir), depth, age, exts);
        bytes = bytes.saturating_add(b);
        items += c;
    }
    let (icon_b, icon_c) = measure_no_follow(Path::new("/Library/Caches/com.apple.iconservices.store"), 0);
    bytes = bytes.saturating_add(icon_b);
    items += icon_c;
    (bytes, items)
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

    let (sys_bytes, sys_items) = scan_system_preview();

    vec![
        CleanCategory {
            id: "user_caches",
            title: "User Caches & Logs",
            subtitle: "~/Library/Caches & ~/Library/Logs (safe items)",
            default_enabled: true,
            requires_admin: false,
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
            requires_admin: false,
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
            requires_admin: false,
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
            requires_admin: false,
            bytes: app_bytes,
            item_count: app_items,
            skipped_note: None,
            candidates: app_cands,
        },
        CleanCategory {
            id: "system_sudo",
            title: "System Caches & Logs",
            subtitle: "/Library/Caches, /private/var/log, Metal caches (Touch ID)",
            default_enabled: true,
            requires_admin: true,
            bytes: sys_bytes,
            item_count: sys_items,
            skipped_note: None,
            candidates: Vec::new(),
        },
        CleanCategory {
            id: "trash",
            title: "Trash",
            subtitle: "~/.Trash (unchecked by default for safety)",
            default_enabled: false,
            requires_admin: false,
            bytes: trash_bytes,
            item_count: trash_items,
            skipped_note: None,
            candidates: trash_cands,
        },
    ]
}

fn run_system_clean_with_admin() -> Result<(u64, usize), String> {
    let script_path = std::env::temp_dir().join(format!("nexabar_sys_clean_{}.sh", std::process::id()));
    fs::write(&script_path, SYSTEM_CLEAN_SCRIPT)
        .map_err(|e| format!("Failed creating admin script: {e}"))?;
    let _ = fs::set_permissions(&script_path, fs::Permissions::from_mode(0o700));

    let path_str = script_path.to_string_lossy().replace('\'', "'\\''");
    let applescript = format!(
        "do shell script \"/bin/bash '{}'\" with administrator privileges",
        path_str
    );

    let out = Command::new("/usr/bin/osascript")
        .args(["-e", &applescript])
        .output();
    let _ = fs::remove_file(&script_path);

    let out = out.map_err(|e| format!("Admin prompt failed: {e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        if err.contains("-128") || err.to_lowercase().contains("cancel") {
            return Err("Admin cleanup cancelled".to_string());
        }
        return Err("Admin cleanup failed".to_string());
    }

    let stdout = String::from_utf8_lossy(&out.stdout);
    let mut freed = 0u64;
    let mut removed = 0usize;
    for tok in stdout.split_whitespace() {
        if let Some(v) = tok.strip_prefix("FREED:") {
            freed = v.parse().unwrap_or(0);
        } else if let Some(v) = tok.strip_prefix("REMOVED:") {
            removed = v.parse().unwrap_or(0);
        }
    }
    Ok((freed, removed))
}

#[derive(Clone, Debug)]
pub struct CleanOutcome {
    pub freed_bytes: u64,
    pub removed_count: usize,
    pub failed_count: usize,
    pub admin_note: Option<String>,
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
) -> CleanOutcome {
    let Some(home) = home_dir() else {
        return CleanOutcome {
            freed_bytes: 0,
            removed_count: 0,
            failed_count: 0,
            admin_note: None,
        };
    };
    let mut freed_bytes = 0u64;
    let mut removed = 0usize;
    let mut failed = 0usize;
    let mut run_admin = false;

    for cat in categories {
        let on = selected.get(cat.id).copied().unwrap_or(cat.default_enabled);
        if !on {
            continue;
        }
        if cat.requires_admin {
            run_admin = true;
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

    let mut admin_note = None;
    if run_admin {
        match run_system_clean_with_admin() {
            Ok((sys_freed, sys_removed)) => {
                freed_bytes = freed_bytes.saturating_add(sys_freed);
                removed += sys_removed;
            }
            Err(note) => {
                admin_note = Some(note);
            }
        }
    }

    CleanOutcome {
        freed_bytes,
        removed_count: removed,
        failed_count: failed,
        admin_note,
    }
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

    #[test]
    fn system_clean_script_passes_bash_syntax_and_safety_checks() {
        let script_path = std::env::temp_dir().join(format!("nexabar_syntax_{}.sh", std::process::id()));
        fs::write(&script_path, SYSTEM_CLEAN_SCRIPT).unwrap();
        let status = Command::new("/bin/bash")
            .args(["-n", &script_path.to_string_lossy()])
            .status()
            .unwrap();
        let _ = fs::remove_file(&script_path);
        assert!(status.success());
        assert!(SYSTEM_CLEAN_SCRIPT.contains("! -name \"*.PLSQL*\""));
        assert!(!SYSTEM_CLEAN_SCRIPT.contains("rm -rf \"/Library/Caches\""));
        assert!(!SYSTEM_CLEAN_SCRIPT
            .lines()
            .filter(|l| !l.trim_start().starts_with('#'))
            .any(|l| l.contains("/Library/Updates") || l.contains("/macOS Install Data")));
    }
}
