mod apps;
mod dev;
mod protect;
mod system;
mod user;

use std::fs;
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::process::{Command, Stdio};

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
    let wrapper = format!("#!/bin/bash\nclear\n'{}' {}\n", exe_escaped, flags);
    fs::write(&script_path, wrapper)
        .map_err(|e| format!("Failed creating terminal launcher: {e}"))?;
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
    println!("{bold}{sage}  NexaBar Deep Storage Cleaner{reset}");
    if dry_run {
        println!("  {sand}Dry Run Preview — no files will be deleted{reset}");
    } else {
        println!("  {dim}Comprehensive cleanup for system, container, browser, app & developer caches{reset}");
    }
    println!();

    let before_free = free_disk_bytes();
    let Some(home) = protect::home_dir() else {
        eprintln!("  Could not resolve HOME directory.");
        return 1;
    };

    let interactive_tty = unsafe { libc::isatty(libc::STDIN_FILENO) == 1 };
    let sudo_args: &[&str] = if interactive_tty { &["-v"] } else { &["-n", "-v"] };
    println!("  {dim}Administrator access enables system caches, logs & old installer cleanup.{reset}");
    let sudo_ok = Command::new("/usr/bin/sudo")
        .args(sudo_args)
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if !sudo_ok {
        println!("  {sand}• Administrator access skipped — cleaning user directories only{reset}");
    }
    println!();

    let running = protect::running_app_names_lower();
    let mut sections = user::collect_user_sections(&home, &running, include_trash);
    sections.extend(apps::collect_app_sections(&home, &running));
    sections.push(dev::collect_dev_section(&home, &running));

    let mut total_freed = 0u64;
    let mut total_items = 0usize;

    for sec in sections {
        println!("  {bold}{sage}▸ {}{reset}", sec.title);
        for note in &sec.notes {
            println!("    {sand}• {note}{reset}");
        }

        let mut cands = sec.candidates;
        cands.sort_by(|a, b| b.bytes.cmp(&a.bytes));

        if cands.is_empty() {
            println!("    {dim}Already clean{reset}");
            println!();
            continue;
        }

        let mut sec_bytes = 0u64;
        let mut sec_count = 0usize;
        let mut shown = 0usize;

        for cand in &cands {
            let result = if dry_run {
                Ok(cand.bytes)
            } else {
                protect::remove_candidate_safe(&cand.path, &home).map(|b| b.max(cand.bytes))
            };
            if let Ok(bytes) = result {
                sec_bytes = sec_bytes.saturating_add(bytes);
                sec_count += 1;
                if shown < 10 {
                    let name = cand.label.clone().unwrap_or_else(|| {
                        cand.path
                            .file_name()
                            .map(|n| n.to_string_lossy().to_string())
                            .unwrap_or_else(|| cand.path.to_string_lossy().to_string())
                    });
                    let tag = if dry_run { "would free" } else { "cleaned" };
                    println!(
                        "    {sage}✓{reset} {name} {dim}({tag} {}){reset}",
                        crate::fmt::format_bytes(bytes)
                    );
                    shown += 1;
                }
            }
        }
        if sec_count > shown {
            println!("    {dim}... and {} more items{reset}", sec_count - shown);
        }
        println!(
            "    {bold}Subtotal:{reset} {} ({sec_count} items)",
            crate::fmt::format_bytes(sec_bytes)
        );
        total_freed = total_freed.saturating_add(sec_bytes);
        total_items += sec_count;
        println!();
    }

    // Owner tool cleanups (Homebrew cleanup, unavailable Xcode simulators)
    println!("  {bold}{sage}▸ Package Manager & Simulator Maintenance{reset}");
    let owner_ran = dev::run_owner_tool_cleanups(dry_run, &running, sage, dim, reset);
    if owner_ran.is_empty() {
        println!("    {dim}Nothing to prune{reset}");
    }
    println!();

    // Elevated system cleanup
    println!("  {bold}{sage}▸ System Caches, Logs & Old Installers{reset}");
    if sudo_ok {
        let script_path = std::env::temp_dir().join(format!("nexabar_sys_{}.sh", std::process::id()));
        if fs::write(&script_path, system::SYSTEM_CLEAN_SCRIPT).is_ok() {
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

    println!();
    println!("  {sand}──────────────────────────────────────────────{reset}");
    if dry_run {
        println!("  {bold}Dry run complete (no files removed){reset}");
        println!(
            "  Reclaimable space: {bold}{}{reset} across {total_items} items",
            crate::fmt::format_bytes(total_freed)
        );
    } else {
        println!("  {bold}Cleanup complete{reset}");
        println!(
            "  Space freed: {bold}{sage}{}{reset} across {total_items} items",
            crate::fmt::format_bytes(total_freed)
        );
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

    if interactive_tty {
        print!("  {dim}Press Return to close...{reset}");
        let _ = io::stdout().flush();
        let mut buf = String::new();
        let _ = io::stdin().read_line(&mut buf);
    }
    0
}

#[cfg(test)]
mod tests {
    use super::protect::*;
    use super::system::SYSTEM_CLEAN_SCRIPT;
    use std::fs;
    use std::os::unix::fs::symlink;
    use std::path::Path;
    use std::process::Command;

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
        assert!(is_protected_path(Path::new(
            "/Users/alice/Library/Containers/com.apple.systempreferences.AppleIDSettings"
        )));
        assert!(is_protected_path(Path::new("/Users/alice/Library/Containers/com.apple.Passwords")));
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
