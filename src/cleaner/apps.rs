use super::protect::{
    collect_children, collect_matching_subdirs, installed_app_signatures, is_app_running,
    is_older_than_days, is_protected_path, push_candidate_if_cleanable, CleanCandidate,
    CleanSection,
};
use std::collections::HashSet;
use std::fs;
use std::path::Path;

fn dir_belongs_to_running_app(name: &str, running: &HashSet<String>) -> bool {
    let lower = name.to_ascii_lowercase();
    running.iter().any(|r| r == &lower || (lower.len() >= 4 && r.contains(&lower)))
}

pub fn collect_app_sections(home: &Path, running: &HashSet<String>) -> Vec<CleanSection> {
    // 1. Sandboxed App Containers & Group Containers Caches (massive macOS reclaim target)
    let mut container_cands: Vec<CleanCandidate> = Vec::new();
    let mut skipped_containers = 0usize;
    if let Ok(entries) = fs::read_dir(home.join("Library/Containers")) {
        for entry in entries.flatten() {
            let p = entry.path();
            let bid = entry.file_name().to_string_lossy().to_string();
            if is_protected_path(&p) {
                continue;
            }
            if dir_belongs_to_running_app(&bid, running) {
                skipped_containers += 1;
                continue;
            }
            collect_children(&p.join("Data/Library/Caches"), &mut container_cands);
            collect_children(&p.join("Data/Library/Logs"), &mut container_cands);
        }
    }
    if let Ok(entries) = fs::read_dir(home.join("Library/Group Containers")) {
        for entry in entries.flatten() {
            let p = entry.path();
            let gid = entry.file_name().to_string_lossy().to_ascii_lowercase();
            if is_protected_path(&p) || gid.contains("group.com.apple") {
                continue;
            }
            collect_children(&p.join("Library/Caches"), &mut container_cands);
        }
    }
    let mut container_notes = Vec::new();
    if skipped_containers > 0 {
        container_notes.push(format!("Skipped {skipped_containers} active running app containers"));
    }

    // 2. Browsers (skipping running browsers; keeps extension storage & ScriptCache safe)
    let mut browser_cands = Vec::new();
    let mut skipped_browsers = Vec::new();

    if !is_app_running(running, &["safari", "com.apple.safari"]) {
        collect_children(&home.join("Library/Caches/com.apple.Safari"), &mut browser_cands);
    } else if home.join("Library/Caches/com.apple.Safari").exists() {
        skipped_browsers.push("Safari");
    }

    let chromium_specs: [(&str, &[&str], &str, &str); 6] = [
        ("Chrome", &["google chrome", "com.google.chrome"], "Library/Caches/Google/Chrome", "Library/Application Support/Google/Chrome"),
        ("Brave", &["brave browser", "com.brave.browser"], "Library/Caches/BraveSoftware/Brave-Browser", "Library/Application Support/BraveSoftware/Brave-Browser"),
        ("Arc", &["arc", "company.thebrowser.browser"], "Library/Caches/Arc", "Library/Application Support/Arc/User Data"),
        ("Edge", &["microsoft edge", "com.microsoft.edgemac"], "Library/Caches/Microsoft Edge", "Library/Application Support/Microsoft Edge"),
        ("Vivaldi", &["vivaldi", "com.vivaldi.vivaldi"], "Library/Caches/Vivaldi", "Library/Application Support/Vivaldi"),
        ("Opera", &["opera", "com.operasoftware.opera"], "Library/Caches/com.operasoftware.Opera", "Library/Application Support/com.operasoftware.Opera"),
    ];
    let chromium_leaves = [
        "Application Cache",
        "Code Cache",
        "GPUCache",
        "DawnCache",
        "GraphiteDawnCache",
        "GrShaderCache",
        "ShaderCache",
        "Service Worker/CacheStorage",
    ];
    let chromium_root_caches = [
        "ShaderCache",
        "GrShaderCache",
        "GraphiteDawnCache",
        "component_crx_cache",
        "Crashpad/completed",
        "OptGuideOnDeviceModel",
        "optimization_guide_model_store",
    ];
    for (label, procs, cache_rel, support_rel) in chromium_specs {
        let cache_dir = home.join(cache_rel);
        let support_dir = home.join(support_rel);
        if is_app_running(running, procs) {
            if cache_dir.exists() || support_dir.exists() {
                skipped_browsers.push(label);
            }
            continue;
        }
        collect_children(&cache_dir, &mut browser_cands);
        collect_matching_subdirs(&support_dir, &chromium_leaves, &mut browser_cands);
        for sub in chromium_root_caches {
            collect_children(&support_dir.join(sub), &mut browser_cands);
        }
    }

    if !is_app_running(running, &["firefox", "org.mozilla.firefox"]) {
        collect_children(&home.join("Library/Caches/Firefox"), &mut browser_cands);
        collect_matching_subdirs(
            &home.join("Library/Application Support/Firefox/Profiles"),
            &["cache2"],
            &mut browser_cands,
        );
    } else if home.join("Library/Caches/Firefox").exists() {
        skipped_browsers.push("Firefox");
    }

    let browser_notes = if skipped_browsers.is_empty() {
        Vec::new()
    } else {
        vec![format!("Skipped running: {}", skipped_browsers.join(", "))]
    };

    // 3. Application Support Caches, Electron/CEF Caches & Saved State across Desktop Apps
    let mut app_cands = Vec::new();
    let app_cache_leaves = [
        "Cache",
        "CachedData",
        "Code Cache",
        "GPUCache",
        "DawnCache",
        "GraphiteDawnCache",
        "ShaderCache",
        "Crashpad/completed",
        "Service Worker/CacheStorage",
        "logs",
        "Logs",
    ];
    let browser_support_dirs = [
        "google",
        "bravesoftware",
        "arc",
        "microsoft edge",
        "vivaldi",
        "com.operasoftware.opera",
        "firefox",
    ];
    let mut skipped_apps = Vec::new();
    if let Ok(entries) = fs::read_dir(home.join("Library/Application Support")) {
        for entry in entries.flatten() {
            let p = entry.path();
            let name = entry.file_name().to_string_lossy().to_string();
            let lower = name.to_ascii_lowercase();
            if is_protected_path(&p)
                || browser_support_dirs.contains(&lower.as_str())
                || lower.starts_with("com.apple.")
            {
                continue;
            }
            if dir_belongs_to_running_app(&name, running) {
                // Track only if it actually has non-empty caches
                let mut probe = Vec::new();
                for sub in app_cache_leaves {
                    collect_children(&p.join(sub), &mut probe);
                }
                if !probe.is_empty() {
                    skipped_apps.push(name);
                }
                continue;
            }
            for sub in app_cache_leaves {
                collect_children(&p.join(sub), &mut app_cands);
            }
        }
    }

    // Cloud, Adobe Media & Firmware updates
    collect_children(&home.join("Library/Application Support/CrashReporter"), &mut app_cands);
    collect_children(&home.join("Library/Application Support/Adobe/Common/Media Cache"), &mut app_cands);
    collect_children(&home.join("Library/Application Support/Adobe/Common/Media Cache Files"), &mut app_cands);
    collect_children(&home.join("Library/iTunes/iPhone Software Updates"), &mut app_cands);
    collect_children(&home.join("Library/Caches/com.apple.amp.itunesswupdate"), &mut app_cands);

    if let Ok(entries) = fs::read_dir(home.join("Library/Saved Application State")) {
        for entry in entries.flatten() {
            let p = entry.path();
            if is_older_than_days(&p, 30) {
                push_candidate_if_cleanable(p, None, &mut app_cands);
            }
        }
    }

    let mut app_notes = Vec::new();
    if !skipped_apps.is_empty() {
        app_notes.push(format!("Skipped running apps: {}", skipped_apps.join(", ")));
    }

    // 4. Orphaned App Leftovers (> 30 days untouched for uninstalled third-party bundle IDs)
    let installed = installed_app_signatures();
    let mut orphan_cands = Vec::new();
    for dir in [
        home.join("Library/HTTPStorages"),
        home.join("Library/Saved Application State"),
    ] {
        if let Ok(entries) = fs::read_dir(dir) {
            for entry in entries.flatten() {
                let p = entry.path();
                let raw_name = entry.file_name().to_string_lossy().to_ascii_lowercase();
                let bid = raw_name.trim_end_matches(".savedstate");
                if !bid.contains('.')
                    || bid.starts_with("com.apple.")
                    || bid.contains("crashpad")
                    || is_protected_path(&p)
                    || !is_older_than_days(&p, 30)
                {
                    continue;
                }
                if !installed.iter().any(|s| s == bid || bid.contains(s)) && !dir_belongs_to_running_app(bid, running) {
                    push_candidate_if_cleanable(p, Some(format!("Orphaned: {bid}")), &mut orphan_cands);
                }
            }
        }
    }

    vec![
        CleanSection {
            title: "Sandboxed App & Group Containers",
            notes: container_notes,
            candidates: container_cands,
        },
        CleanSection {
            title: "Browser Caches",
            notes: browser_notes,
            candidates: browser_cands,
        },
        CleanSection {
            title: "Application Support Caches & Firmware",
            notes: app_notes,
            candidates: app_cands,
        },
        CleanSection {
            title: "Orphaned App Leftovers (30d+)",
            notes: Vec::new(),
            candidates: orphan_cands,
        },
    ]
}
