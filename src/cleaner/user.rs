use super::protect::{
    collect_children, is_app_running, is_older_than_days, push_candidate_if_cleanable,
    CleanCandidate, CleanSection,
};
use std::collections::HashSet;
use std::fs;
use std::path::Path;
use std::process::Command;

fn file_is_open(path: &Path) -> bool {
    Command::new("/usr/sbin/lsof")
        .args(["-F", "p", &path.to_string_lossy()])
        .output()
        .map(|o| o.status.success() && !o.stdout.is_empty())
        .unwrap_or(true) // Fail closed if lsof cannot verify idle state
}

pub fn collect_user_sections(
    home: &Path,
    running: &HashSet<String>,
    include_trash: bool,
) -> Vec<CleanSection> {
    let mut cands = Vec::new();
    collect_children(&home.join("Library/Caches"), &mut cands);
    collect_children(&home.join("Library/Logs"), &mut cands);

    let dedicated_prefixes = [
        home.join("Library/Caches/com.apple.Safari"),
        home.join("Library/Caches/Google"),
        home.join("Library/Caches/BraveSoftware"),
        home.join("Library/Caches/Arc"),
        home.join("Library/Caches/Microsoft Edge"),
        home.join("Library/Caches/Vivaldi"),
        home.join("Library/Caches/Firefox"),
        home.join("Library/Caches/com.operasoftware.Opera"),
        home.join("Library/Caches/zen"),
        home.join("Library/Caches/com.apple.dt.Xcode"),
        home.join("Library/Caches/Homebrew"),
        home.join("Library/Caches/Yarn"),
        home.join("Library/Caches/pnpm"),
        home.join("Library/Caches/pip"),
        home.join("Library/Caches/go-build"),
        home.join("Library/Caches/JetBrains"),
        home.join("Library/Caches/CocoaPods"),
        home.join("Library/Caches/org.swift.swiftpm"),
        home.join("Library/Caches/com.apple.amp.itunesswupdate"),
    ];
    cands.retain(|c| !dedicated_prefixes.iter().any(|p| c.path.starts_with(p)));

    // Recent items lists
    if let Ok(entries) = fs::read_dir(home.join("Library/Application Support/com.apple.sharedfilelist")) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.extension()
                .and_then(|e| e.to_str())
                .map(|e| e.starts_with("sfl"))
                .unwrap_or(false)
            {
                push_candidate_if_cleanable(p, Some("Recent items list".to_string()), &mut cands);
            }
        }
    }

    // Incomplete browser downloads that are no longer open by any process
    if let Ok(entries) = fs::read_dir(home.join("Downloads")) {
        for entry in entries.flatten() {
            let p = entry.path();
            let is_partial = p
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| matches!(e, "crdownload" | "part" | "download"))
                .unwrap_or(false);
            if is_partial && is_older_than_days(&p, 1) && !file_is_open(&p) {
                push_candidate_if_cleanable(p, None, &mut cands);
            }
        }
    }

    // Old untouched Mail Downloads (> 30 days) when Mail is closed
    if !is_app_running(running, &["com.apple.mail", "mail"]) {
        for mail_dir in [
            home.join("Library/Mail Downloads"),
            home.join("Library/Containers/com.apple.mail/Data/Library/Mail Downloads"),
        ] {
            if let Ok(entries) = fs::read_dir(&mail_dir) {
                for entry in entries.flatten() {
                    let p = entry.path();
                    if is_older_than_days(&p, 30) {
                        push_candidate_if_cleanable(p, None, &mut cands);
                    }
                }
            }
        }
    }

    let mut sections = vec![CleanSection {
        title: "User Essentials, Logs & Mail Attachments",
        notes: Vec::new(),
        candidates: cands,
    }];

    if include_trash {
        let mut trash_cands: Vec<CleanCandidate> = Vec::new();
        collect_children(&home.join(".Trash"), &mut trash_cands);
        sections.push(CleanSection {
            title: "Trash (~/.Trash)",
            notes: Vec::new(),
            candidates: trash_cands,
        });
    }

    sections
}
