use super::protect::{
    collect_children, is_app_running, push_candidate_if_cleanable, CleanCandidate, CleanSection,
};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::process::Command;

pub fn collect_dev_section(home: &Path, running: &HashSet<String>) -> CleanSection {
    let mut cands: Vec<CleanCandidate> = Vec::new();
    let mut notes = Vec::new();

    let xcode_running = is_app_running(running, &["xcode", "com.apple.dt.xcode"]);
    let sim_running = is_app_running(running, &["simulator", "com.apple.iphonesimulator"]);

    let dev_roots = [
        ("Library/Caches/com.apple.dt.Xcode", false),
        ("Library/Developer/Xcode/DerivedData", true),
        ("Library/Developer/Xcode/Archives", true),
        ("Library/Developer/Xcode/iOS DeviceSupport", true),
        ("Library/Developer/Xcode/watchOS DeviceSupport", true),
        ("Library/Developer/Xcode/iOS Logs", true),
        ("Library/Developer/Xcode/Products", true),
        ("Library/Developer/CoreSimulator/Caches", false),
        (".cargo/registry/cache", false),
        (".rustup/downloads", false),
        (".npm/_cacache", false),
        (".npm/_logs", false),
        ("Library/Caches/Yarn", false),
        ("Library/Caches/pnpm", false),
        (".bun/install/cache", false),
        (".turbo/cache", false),
        (".vite/cache", false),
        (".cache/electron", false),
        (".cache/node-gyp", false),
        (".node-gyp", false),
        (".cache/pip", false),
        ("Library/Caches/pip", false),
        (".cache/uv", false),
        ("Library/Caches/pypoetry/artifacts", false),
        ("Library/Caches/pypoetry/cache", false),
        (".cache/ruff", false),
        (".cache/mypy", false),
        (".pytest_cache", false),
        ("Library/Caches/org.swift.swiftpm", false),
        ("Library/Caches/CocoaPods", false),
        ("Library/Caches/Homebrew", false),
        ("Library/Caches/go-build", false),
        ("Library/Caches/JetBrains", false),
        (".gradle/caches", false),
        (".m2/repository/.cache", false),
        (".docker/buildx/cache", false),
        (".kube/cache/discovery", false),
        (".kube/cache/http", false),
        ("Library/Caches/com.utmapp.UTM", false),
        ("Library/Caches/com.parallels.desktop.console", false),
    ];

    for (rel, needs_xcode_closed) in dev_roots {
        if needs_xcode_closed && xcode_running {
            continue;
        }
        collect_children(&home.join(rel), &mut cands);
    }
    if xcode_running {
        notes.push("Skipped Xcode DerivedData/Archives while Xcode is running".to_string());
    }

    // Clang ModuleCache when Xcode/clang isn't building
    if !xcode_running {
        collect_children(
            &home.join("Library/Developer/Xcode/DerivedData/ModuleCache.noindex"),
            &mut cands,
        );
    }

    // Editor .obsolete extension directories (VS Code / Cursor)
    let editor_specs: [(&str, &[&str], &str); 2] = [
        ("VS Code", &["code", "com.microsoft.vscode"], ".vscode/extensions"),
        ("Cursor", &["cursor", "com.todesktop.230313mzl4w4u92"], ".cursor/extensions"),
    ];
    for (label, procs, ext_rel) in editor_specs {
        let ext_root = home.join(ext_rel);
        let obs_file = ext_root.join(".obsolete");
        if !obs_file.is_file() {
            continue;
        }
        if is_app_running(running, procs) {
            notes.push(format!("Skipped {label} obsolete extensions while running"));
            continue;
        }
        if let Ok(raw) = fs::read_to_string(&obs_file) {
            if let Ok(map) = serde_json::from_str::<HashMap<String, bool>>(&raw) {
                for (dir_name, is_obs) in map {
                    if is_obs && !dir_name.contains('/') && !dir_name.contains("..") {
                        let p = ext_root.join(&dir_name);
                        if p.is_dir() {
                            push_candidate_if_cleanable(
                                p,
                                Some(format!("{label} obsolete extension: {dir_name}")),
                                &mut cands,
                            );
                        }
                    }
                }
            }
        }
    }

    if sim_running {
        notes.push("Skipped CoreSimulator prune while Simulator is running".to_string());
    }

    CleanSection {
        title: "Developer Tools, Caches & Package Managers",
        notes,
        candidates: cands,
    }
}

/// Run safe developer owner-tool cleanups (Homebrew cleanup & unavailable CoreSimulator devices).
pub fn run_owner_tool_cleanups(dry_run: bool, running: &HashSet<String>, sage: &str, dim: &str, reset: &str) -> Vec<String> {
    let mut actions = Vec::new();

    // 1. Homebrew cleanup (cache + outdated formula downloads)
    for brew_bin in ["/opt/homebrew/bin/brew", "/usr/local/bin/brew"] {
        if Path::new(brew_bin).exists() {
            let args: &[&str] = if dry_run { &["cleanup", "-n"] } else { &["cleanup", "-s"] };
            if let Ok(out) = Command::new(brew_bin).args(args).output() {
                let text = String::from_utf8_lossy(&out.stdout);
                let lines = text.lines().filter(|l| !l.trim().is_empty()).count();
                if lines > 0 {
                    let tag = if dry_run { "would prune" } else { "pruned" };
                    println!("    {sage}✓{reset} Homebrew cache ({tag} {lines} entries)");
                    actions.push("brew".to_string());
                }
            }
            break;
        }
    }

    // 2. Xcode CoreSimulator unavailable devices
    if !dry_run && !is_app_running(running, &["simulator", "com.apple.iphonesimulator"]) {
        if let Ok(status) = Command::new("/usr/bin/xcrun")
            .args(["simctl", "delete", "unavailable"])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
        {
            if status.success() {
                println!("    {sage}✓{reset} Unavailable Xcode Simulators {dim}(pruned){reset}");
                actions.push("simctl".to_string());
            }
        }
    }

    actions
}
