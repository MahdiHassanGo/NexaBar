use objc2_app_kit::NSWorkspace;
use std::collections::HashSet;
use std::fs;
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[derive(Clone, Debug)]
struct CleanCandidate {
    path: PathBuf,
    bytes: u64,
}

#[derive(Clone, Debug)]
struct CleanCategory {
    title: &'static str,
    skipped_note: Option<String>,
    candidates: Vec<CleanCandidate>,
}

const SYSTEM_CLEAN_SCRIPT: &str = r#"#!/bin/bash
set -u
DRY="${DRY_RUN:-0}"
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
    local label="$1"
    local dir="$2"
    local maxdepth="$3"
    local age_days="$4"
    shift 4
    [ -d "$dir" ] && [ ! -L "$dir" ] || return 0
    local sec_bytes=0
    local sec_count=0
    while IFS= read -r -d '' f; do
        [ -L "$f" ] && continue
        local sz
        sz=$(stat -f%z "$f" 2>/dev/null || echo 0)
        [[ "$sz" =~ ^[0-9]+$ ]] || sz=0
        if [ "$DRY" = "1" ]; then
            sec_bytes=$((sec_bytes + sz))
            sec_count=$((sec_count + 1))
        elif rm -f "$f" 2>/dev/null; then
            sec_bytes=$((sec_bytes + sz))
            sec_count=$((sec_count + 1))
        fi
    done < <(find "$dir" -maxdepth "$maxdepth" -type f -mtime +"$age_days" "$@" -print0 2>/dev/null || true)
    if [ "$sec_count" -gt 0 ]; then
        FREED=$((FREED + sec_bytes))
        REMOVED=$((REMOVED + sec_count))
        echo "ITEM:${label} (${sec_count} files)|${sec_bytes}"
    fi
}

# NexaBar safe deep system targets (preserves system updates & active power telemetry)
clean_old_files "System cache files" "/Library/Caches" 5 7 \( -name "*.cache" -o -name "*.tmp" -o -name "*.log" \)
clean_old_files "System crash reports" "/Library/Logs/DiagnosticReports" 1 7
clean_old_files "System logs" "/private/var/log" 3 7 -name "*.log"
clean_old_files "Adobe system logs" "/Library/Logs/Adobe" 4 7
clean_old_files "Creative Cloud logs" "/Library/Logs/CreativeCloud" 4 7
clean_old_files "Diagnostic pipeline logs" "/private/var/db/DiagnosticPipeline" 3 7
clean_old_files "Power logs" "/private/var/db/powerlog" 3 7 ! -name "*.PLSQL*"
clean_old_files "Memory violation reports" "/private/var/db/reportmemoryexception/MemoryLimitViolations" 2 30

if [ -f "/Library/Logs/adobegc.log" ] && [ ! -L "/Library/Logs/adobegc.log" ]; then
    if find "/Library/Logs/adobegc.log" -mtime +7 -print -quit 2>/dev/null | grep -q .; then
        sz=$(stat -f%z "/Library/Logs/adobegc.log" 2>/dev/null || echo 0)
        [[ "$sz" =~ ^[0-9]+$ ]] || sz=0
        if [ "$DRY" = "1" ] || rm -f "/Library/Logs/adobegc.log" 2>/dev/null; then
            FREED=$((FREED + sz))
            REMOVED=$((REMOVED + 1))
            echo "ITEM:Adobe GC log|${sz}"
        fi
    fi
fi

if [ -e "/Library/Caches/com.apple.iconservices.store" ] && [ ! -L "/Library/Caches/com.apple.iconservices.store" ]; then
    kb=$(du -sk "/Library/Caches/com.apple.iconservices.store" 2>/dev/null | awk '{print $1}')
    sz=$(( ${kb:-0} * 1024 ))
    if [ "$DRY" = "1" ] || rm -rf "/Library/Caches/com.apple.iconservices.store" 2>/dev/null; then
        FREED=$((FREED + sz))
        REMOVED=$((REMOVED + 1))
        echo "ITEM:Icon services cache|${sz}"
    fi
fi

gpu_bytes=0
gpu_count=0
for gpu_dir in /private/var/folders/*/*/C/*/com.apple.metal /private/var/folders/*/*/C/*/com.apple.metalfe /private/var/folders/*/*/C/*/com.apple.gpuarchiver; do
    [ -d "$gpu_dir" ] && [ ! -L "$gpu_dir" ] || continue
    recent=$(find "$gpu_dir" -type f -mtime -1 -print -quit 2>/dev/null || true)
    [ -z "$recent" ] || continue
    kb=$(du -sk "$gpu_dir" 2>/dev/null | awk '{print $1}')
    sz=$(( ${kb:-0} * 1024 ))
    if [ "$DRY" = "1" ] || rm -rf "$gpu_dir" 2>/dev/null; then
        gpu_bytes=$((gpu_bytes + sz))
        gpu_count=$((gpu_count + 1))
    fi
done
if [ "$gpu_count" -gt 0 ]; then
    FREED=$((FREED + gpu_bytes))
    REMOVED=$((REMOVED + gpu_count))
    echo "ITEM:Stale Metal/GPU shader caches (${gpu_count})|${gpu_bytes}"
fi

echo "SUMMARY:${FREED}|${REMOVED}"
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

/// NexaBar safety denylist: protects credentials, Chromium extension stores/ScriptCache,
/// AI tool state, live tool runtimes/models, and critical macOS UI caches.
pub fn is_protected_path(path: &Path) -> bool {
    let raw = path.to_string_lossy();
    let lower = raw.trim_end_matches('/').to_ascii_lowercase();
    if lower.is_empty() || lower == "/" {
        return true;
    }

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
        let (b, c) = measure_no_follow(&entry.path(), depth + 1);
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
            out.push(CleanCandidate { path: p, bytes });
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
            files += collect_children(&profile_dir.join(sub), out);
        }
    }
    files
}

fn is_browser_running(running: &HashSet<String>, needles: &[&str]) -> bool {
    running.iter().any(|r| needles.iter().any(|n| r.contains(n)))
}

fn scan_user_categories(include_trash: bool) -> Vec<CleanCategory> {
    let Some(home) = home_dir() else {
        return Vec::new();
    };
    let running = running_app_names_lower();

    let mut user_cands = Vec::new();
    collect_children(&home.join("Library/Caches"), &mut user_cands);
    collect_children(&home.join("Library/Logs"), &mut user_cands);
    let dedicated_prefixes = [
        home.join("Library/Caches/com.apple.Safari"),
        home.join("Library/Caches/Google"),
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

    let mut browser_cands = Vec::new();
    let mut skipped_browsers = Vec::new();
    if !is_browser_running(&running, &["safari", "com.apple.safari"]) {
        collect_children(&home.join("Library/Caches/com.apple.Safari"), &mut browser_cands);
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
    let chromium_leaves = [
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
        collect_children(&cache_dir, &mut browser_cands);
        collect_matching_subdirs(&support_dir, &chromium_leaves, &mut browser_cands);
    }

    if !is_browser_running(&running, &["firefox", "org.mozilla.firefox"]) {
        collect_children(&home.join("Library/Caches/Firefox"), &mut browser_cands);
        collect_matching_subdirs(
            &home.join("Library/Application Support/Firefox/Profiles"),
            &["cache2"],
            &mut browser_cands,
        );
    } else if home.join("Library/Caches/Firefox").exists() {
        skipped_browsers.push("Firefox");
    }
    let browser_skip_note = if skipped_browsers.is_empty() {
        None
    } else {
        Some(format!("Skipped running: {}", skipped_browsers.join(", ")))
    };

    let mut dev_cands = Vec::new();
    for rel in [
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
    ] {
        collect_children(&home.join(rel), &mut dev_cands);
    }

    let mut app_cands = Vec::new();
    collect_children(&home.join("Library/Application Support/CrashReporter"), &mut app_cands);
    collect_matching_subdirs(
        &home.join("Library/Application Support"),
        &["logs", "Logs", "Crashpad/completed"],
        &mut app_cands,
    );
    collect_children(&home.join("Library/iTunes/iPhone Software Updates"), &mut app_cands);
    collect_children(&home.join("Library/Caches/com.apple.amp.itunesswupdate"), &mut app_cands);

    let mut cats = vec![
        CleanCategory {
            title: "User Essentials & Logs",
            skipped_note: None,
            candidates: user_cands,
        },
        CleanCategory {
            title: "Browser Caches",
            skipped_note: browser_skip_note,
            candidates: browser_cands,
        },
        CleanCategory {
            title: "Developer Tools & Caches",
            skipped_note: None,
            candidates: dev_cands,
        },
        CleanCategory {
            title: "App Support Logs & Firmware",
            skipped_note: None,
            candidates: app_cands,
        },
    ];

    if include_trash {
        let mut trash_cands = Vec::new();
        collect_children(&home.join(".Trash"), &mut trash_cands);
        cats.push(CleanCategory {
            title: "Trash (~/.Trash)",
            skipped_note: None,
            candidates: trash_cands,
        });
    }

    cats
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

fn free_disk_bytes() -> Option<u64> {
    unsafe {
        let mut stat: libc::statvfs = std::mem::zeroed();
        if libc::statvfs(c"/".as_ptr(), &mut stat) == 0 {
            return Some((stat.f_bavail as u64).saturating_mul(stat.f_frsize as u64));
        }
    }
    None
}

pub fn launch_clean_in_terminal(dry_run: bool, include_trash: bool) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| format!("Executable unavailable: {e}"))?;
    let exe_escaped = exe.to_string_lossy().replace('\'', "'\\''");
    let mut flags = String::from("--cli-clean");
    if dry_run {
        flags.push_str(" --dry-run");
    }
    if include_trash {
        flags.push_str(" --include-trash");
    }

    let script_path = std::env::temp_dir().join("nexabar_deep_clean.command");
    let wrapper = format!(
        "#!/bin/bash\nclear\n'{}' {}\n",
        exe_escaped, flags
    );
    fs::write(&script_path, wrapper).map_err(|e| format!("Failed creating terminal launcher: {e}"))?;
    fs::set_permissions(&script_path, fs::Permissions::from_mode(0o700))
        .map_err(|e| format!("Failed setting permissions: {e}"))?;

    let status = Command::new("/usr/bin/open")
        .args(["-a", "Terminal", &script_path.to_string_lossy()])
        .status()
        .map_err(|e| format!("Could not open Terminal: {e}"))?;
    if !status.success() {
        return Err("Failed launching Terminal".to_string());
    }
    Ok(())
}

pub fn run_terminal_cli(dry_run: bool, include_trash: bool) -> i32 {
    let sage = "\x1b[38;2;178;189;126m";
    let sand = "\x1b[38;2;217;210;139m";
    let bold = "\x1b[1m";
    let dim = "\x1b[2m";
    let reset = "\x1b[0m";

    println!();
    println!("{bold}{sage}  NexaBar Storage Cleaner{reset}");
    if dry_run {
        println!("  {sand}Dry Run Preview — no files will be deleted{reset}");
    } else {
        println!("  {dim}Safe deep cleanup for user, browser, developer & system caches{reset}");
    }
    println!();

    let before_free = free_disk_bytes();
    let Some(home) = home_dir() else {
        eprintln!("  Could not resolve HOME directory.");
        return 1;
    };

    let interactive_tty = unsafe { libc::isatty(libc::STDIN_FILENO) == 1 };
    let sudo_args: &[&str] = if interactive_tty { &["-v"] } else { &["-n", "-v"] };
    // Authenticate sudo interactively up front, just like standard macOS Terminal cleaners.
    println!("  {dim}System caches & logs require administrator privileges (Touch ID or password).{reset}");
    let sudo_ok = Command::new("/usr/bin/sudo")
        .args(sudo_args)
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if !sudo_ok {
        println!("  {sand}• Administrator access skipped — cleaning user directories only{reset}");
    }
    println!();

    let mut total_freed = 0u64;
    let mut total_items = 0usize;

    // 1. User, Browser, Developer, App Logs & optional Trash sections
    let categories = scan_user_categories(include_trash);
    for cat in categories {
        println!("  {bold}{sage}▸ {}{reset}", cat.title);
        if let Some(ref note) = cat.skipped_note {
            println!("    {sand}• {note}{reset}");
        }
        let mut cands = cat.candidates;
        cands.sort_by(|a, b| b.bytes.cmp(&a.bytes));

        if cands.is_empty() {
            println!("    {dim}Already clean{reset}");
            println!();
            continue;
        }

        let mut cat_bytes = 0u64;
        let mut cat_count = 0usize;
        let mut shown = 0usize;
        for cand in &cands {
            let result = if dry_run {
                Ok(cand.bytes)
            } else {
                remove_candidate_safe(&cand.path, &home).map(|b| b.max(cand.bytes))
            };
            if let Ok(bytes) = result {
                cat_bytes = cat_bytes.saturating_add(bytes);
                cat_count += 1;
                if shown < 8 {
                    let name = cand
                        .path
                        .file_name()
                        .map(|n| n.to_string_lossy().to_string())
                        .unwrap_or_else(|| cand.path.to_string_lossy().to_string());
                    let tag = if dry_run { "would free" } else { "cleaned" };
                    println!(
                        "    {sage}✓{reset} {name} {dim}({tag} {}){reset}",
                        crate::fmt::format_bytes(bytes)
                    );
                    shown += 1;
                }
            }
        }
        if cat_count > shown {
            println!("    {dim}... and {} more items{reset}", cat_count - shown);
        }
        println!(
            "    {bold}Subtotal:{reset} {} ({cat_count} items)",
            crate::fmt::format_bytes(cat_bytes)
        );
        total_freed = total_freed.saturating_add(cat_bytes);
        total_items += cat_count;
        println!();
    }

    // 2. Elevated System Section (when sudo succeeded)
    println!("  {bold}{sage}▸ System Caches & Logs{reset}");
    if sudo_ok {
        let script_path = std::env::temp_dir().join(format!("nexabar_sys_{}.sh", std::process::id()));
        if fs::write(&script_path, SYSTEM_CLEAN_SCRIPT).is_ok() {
            let _ = fs::set_permissions(&script_path, fs::Permissions::from_mode(0o700));
            let child = Command::new("/usr/bin/sudo")
                .args([
                    "env",
                    if dry_run { "DRY_RUN=1" } else { "DRY_RUN=0" },
                    "/bin/bash",
                    &script_path.to_string_lossy(),
                ])
                .stdout(Stdio::piped())
                .spawn();

            let mut sys_freed = 0u64;
            let mut sys_items = 0usize;
            if let Ok(mut proc) = child {
                if let Some(stdout) = proc.stdout.take() {
                    for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                        if let Some(rest) = line.strip_prefix("ITEM:") {
                            if let Some((label, sz_str)) = rest.split_once('|') {
                                let sz: u64 = sz_str.parse().unwrap_or(0);
                                let tag = if dry_run { "would free" } else { "cleaned" };
                                println!(
                                    "    {sage}✓{reset} {label} {dim}({tag} {}){reset}",
                                    crate::fmt::format_bytes(sz)
                                );
                            }
                        } else if let Some(rest) = line.strip_prefix("SUMMARY:") {
                            if let Some((f_str, r_str)) = rest.split_once('|') {
                                sys_freed = f_str.parse().unwrap_or(0);
                                sys_items = r_str.parse().unwrap_or(0);
                            }
                        }
                    }
                }
                let _ = proc.wait();
            }
            let _ = fs::remove_file(&script_path);
            if sys_items == 0 {
                println!("    {dim}Already clean{reset}");
            } else {
                println!(
                    "    {bold}Subtotal:{reset} {} ({sys_items} items)",
                    crate::fmt::format_bytes(sys_freed)
                );
            }
            total_freed = total_freed.saturating_add(sys_freed);
            total_items += sys_items;
        }
    } else {
        println!("    {dim}Skipped (no administrator session){reset}");
    }

    // 3. Final Summary
    println!();
    println!("  {sand}──────────────────────────────────────────────{reset}");
    if dry_run {
        println!("  {bold}Dry run complete (no files removed){reset}");
        println!("  Reclaimable space: {bold}{}{reset} across {total_items} items", crate::fmt::format_bytes(total_freed));
    } else {
        println!("  {bold}Cleanup complete{reset}");
        println!("  Space freed: {bold}{sage}{}{reset} across {total_items} items", crate::fmt::format_bytes(total_freed));
        if let (Some(b), Some(a)) = (before_free, free_disk_bytes()) {
            let delta = a.saturating_sub(b);
            if delta > 0 {
                println!(
                    "  Disk available: {} (+{})",
                    crate::fmt::format_bytes(a),
                    crate::fmt::format_bytes(delta)
                );
            } else {
                println!("  Disk available: {}", crate::fmt::format_bytes(a));
            }
        }
    }
    println!("  {sand}──────────────────────────────────────────────{reset}");
    println!();

    unsafe {
        if libc::isatty(libc::STDIN_FILENO) == 1 {
            print!("  {dim}Press Return to close...{reset}");
            let _ = io::stdout().flush();
            let mut buf = String::new();
            let _ = io::stdin().read_line(&mut buf);
        }
    }
    0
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
