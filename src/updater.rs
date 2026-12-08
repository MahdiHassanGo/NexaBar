use crate::prefs;
use objc2_foundation::NSBundle;
use serde::Deserialize;
use std::cmp::Ordering;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::process::{Command, Stdio};

pub const REPO_OWNER: &str = "MahdiHassanGo";
pub const REPO_NAME: &str = "NexaBar";

#[derive(Clone, Debug)]
pub struct SemanticVersion {
    pub components: Vec<u32>,
}

impl PartialEq for SemanticVersion {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl Eq for SemanticVersion {}

impl SemanticVersion {
    pub fn parse(s: &str) -> Self {
        let cleaned = s.trim().to_lowercase();
        let cleaned = cleaned.trim_start_matches('v');
        let main_part = cleaned.split(&['-', '+'][..]).next().unwrap_or(cleaned);
        let nums: Vec<u32> = main_part
            .split('.')
            .filter_map(|p| {
                let digits: String = p.chars().filter(|c| c.is_ascii_digit()).collect();
                digits.parse::<u32>().ok()
            })
            .collect();
        Self {
            components: if nums.is_empty() { vec![0] } else { nums },
        }
    }
}

impl Ord for SemanticVersion {
    fn cmp(&self, other: &Self) -> Ordering {
        let max_len = self.components.len().max(other.components.len());
        for i in 0..max_len {
            let l = self.components.get(i).copied().unwrap_or(0);
            let r = other.components.get(i).copied().unwrap_or(0);
            if l != r {
                return l.cmp(&r);
            }
        }
        Ordering::Equal
    }
}

impl PartialOrd for SemanticVersion {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

#[derive(Deserialize)]
struct GitHubAsset {
    name: String,
    browser_download_url: String,
    size: u64,
}

#[derive(Deserialize)]
struct GitHubRelease {
    tag_name: String,
    name: Option<String>,
    body: Option<String>,
    html_url: String,
    draft: Option<bool>,
    assets: Vec<GitHubAsset>,
}

#[derive(Clone, Debug)]
pub struct UpdateInfo {
    pub version: String,
    pub title: String,
    pub body: String,
    pub html_url: String,
    pub dmg_url: Option<String>,
    pub dmg_size: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub enum UpdateStatus {
    Idle,
    Checking,
    UpToDate,
    Available,
    Downloading,
    Installing,
    Failed(String),
}

pub fn current_version() -> String {
    let bundle = NSBundle::mainBundle();
    if let Some(info) = bundle.infoDictionary() {
        let key = objc2_foundation::NSString::from_str("CFBundleShortVersionString");
        if let Some(val) = info.objectForKey(&key) {
            let s = unsafe {
                let ns: &objc2_foundation::NSString =
                    &*((&*val) as *const _ as *const objc2_foundation::NSString);
                ns.to_string()
            };
            if !s.is_empty() {
                return s;
            }
        }
    }
    env!("CARGO_PKG_VERSION").to_string()
}

pub fn check_latest_release() -> Result<Option<UpdateInfo>, String> {
    let url = format!("https://api.github.com/repos/{REPO_OWNER}/{REPO_NAME}/releases?per_page=50");
    let out = Command::new("/usr/bin/curl")
        .args([
            "-fsSL",
            "--max-time",
            "15",
            "-H",
            "Accept: application/vnd.github.v3+json",
            "-H",
            "User-Agent: NexaBar-App",
            &url,
        ])
        .output()
        .map_err(|e| format!("Network error: {e}"))?;

    if !out.status.success() {
        return Err("Could not connect to update server.".to_string());
    }

    let releases: Vec<GitHubRelease> = serde_json::from_slice(&out.stdout)
        .or_else(|_| serde_json::from_slice::<GitHubRelease>(&out.stdout).map(|r| vec![r]))
        .map_err(|e| format!("Invalid update response: {e}"))?;

    let newest = releases
        .into_iter()
        .filter(|r| !r.draft.unwrap_or(false))
        .max_by(|a, b| SemanticVersion::parse(&a.tag_name).cmp(&SemanticVersion::parse(&b.tag_name)));

    let Some(rel) = newest else {
        return Ok(None);
    };

    let cur = SemanticVersion::parse(&current_version());
    let rem = SemanticVersion::parse(&rel.tag_name);
    if rem <= cur {
        return Ok(None);
    }

    let dmg = rel
        .assets
        .into_iter()
        .find(|a| a.name.to_lowercase().ends_with(".dmg"));

    Ok(Some(UpdateInfo {
        version: rel.tag_name.trim_start_matches(['v', 'V']).to_string(),
        title: rel.name.unwrap_or_else(|| format!("NexaBar {}", rel.tag_name)),
        body: rel
            .body
            .unwrap_or_else(|| "No release notes provided.".to_string()),
        html_url: rel.html_url,
        dmg_url: dmg.as_ref().map(|d| d.browser_download_url.clone()),
        dmg_size: dmg.map(|d| d.size).unwrap_or(0),
    }))
}

pub fn fetch_release_notes(version: &str) -> Option<String> {
    let tag = if version.starts_with('v') {
        version.to_string()
    } else {
        format!("v{version}")
    };
    let url = format!("https://api.github.com/repos/{REPO_OWNER}/{REPO_NAME}/releases/tags/{tag}");
    let out = Command::new("/usr/bin/curl")
        .args([
            "-fsSL",
            "--max-time",
            "10",
            "-H",
            "Accept: application/vnd.github.v3+json",
            "-H",
            "User-Agent: NexaBar-App",
            &url,
        ])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let rel: GitHubRelease = serde_json::from_slice(&out.stdout).ok()?;
    rel.body
}

pub fn download_and_install_sync(release: &UpdateInfo) -> Result<bool, String> {
    let Some(ref dmg_url) = release.dmg_url else {
        let _ = Command::new("/usr/bin/open").arg(&release.html_url).spawn();
        return Ok(false);
    };

    let dest = std::env::temp_dir().join("NexaBar-Update.dmg");
    let _ = fs::remove_file(&dest);

    let status = Command::new("/usr/bin/curl")
        .args([
            "-fsSL",
            "--max-time",
            "180",
            "-H",
            "User-Agent: NexaBar-App",
            "-o",
            &dest.to_string_lossy(),
            dmg_url,
        ])
        .status()
        .map_err(|e| format!("Download failed: {e}"))?;

    if !status.success() {
        return Err("Failed to download update installer.".to_string());
    }

    // Cache patch notes for What's New window upon relaunch
    prefs::set_string("pendingWhatsNewVersion", &release.version);
    prefs::set_string("pendingWhatsNewBody", &release.body);
    prefs::set_bool("showWhatsNewOnLaunch", true);

    let bundle_path = NSBundle::mainBundle().bundlePath().to_string();
    let is_app_bundle = bundle_path.ends_with(".app") && !bundle_path.contains("/target/");
    if !is_app_bundle {
        let _ = Command::new("/usr/bin/open").arg(&dest).spawn();
        return Ok(false);
    }

    let pid = std::process::id();
    let script = format!(
        r#"#!/bin/bash
exec > /tmp/nexabar_updater.log 2>&1
PID={pid}
DMG_PATH="{dmg}"
TARGET_APP="{target}"
MOUNT_DIR="/tmp/nexabar_mount_$$"

kill -15 "$PID" 2>/dev/null
for i in {{1..20}}; do
    if ! kill -0 "$PID" 2>/dev/null; then break; fi
    sleep 0.1
done
kill -9 "$PID" 2>/dev/null

mkdir -p "$MOUNT_DIR"
hdiutil attach "$DMG_PATH" -nobrowse -readonly -mountpoint "$MOUNT_DIR" 2>/dev/null
SOURCE_APP="$MOUNT_DIR/NexaBar.app"
if [ -d "$SOURCE_APP" ]; then
    rm -rf "$TARGET_APP" 2>/dev/null
    cp -R "$SOURCE_APP" "$TARGET_APP" 2>/dev/null
    xattr -dr com.apple.quarantine "$TARGET_APP" 2>/dev/null || true
fi
hdiutil detach "$MOUNT_DIR" -force 2>/dev/null || true
rm -f "$DMG_PATH" 2>/dev/null
sleep 0.3
open "$TARGET_APP"
"#,
        pid = pid,
        dmg = dest.to_string_lossy(),
        target = bundle_path
    );

    let script_path = std::env::temp_dir().join("nexabar_updater.sh");
    fs::write(&script_path, script).map_err(|e| format!("Failed writing updater: {e}"))?;
    fs::set_permissions(&script_path, fs::Permissions::from_mode(0o755))
        .map_err(|e| format!("Failed chmod updater: {e}"))?;

    Command::new("/bin/bash")
        .arg(&script_path)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("Failed launching updater: {e}"))?;

    Ok(true)
}

pub fn check_whats_new_pending() -> Option<(String, String)> {
    let current = current_version();
    let has_pending = prefs::get_bool("showWhatsNewOnLaunch", false);
    let last_seen = prefs::get_string("lastSeenAppVersion", "");

    let is_newer =
        !last_seen.is_empty() && SemanticVersion::parse(&current) > SemanticVersion::parse(&last_seen);
    if has_pending || is_newer {
        prefs::set_bool("showWhatsNewOnLaunch", false);
        prefs::set_string("lastSeenAppVersion", &current);
        let ver = prefs::get_string("pendingWhatsNewVersion", &current);
        let body = prefs::get_string("pendingWhatsNewBody", "");
        Some((ver, body))
    } else {
        if last_seen.is_empty() {
            prefs::set_string("lastSeenAppVersion", &current);
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_ordering() {
        assert!(SemanticVersion::parse("v5.0.0") > SemanticVersion::parse("4.2.0"));
        assert!(SemanticVersion::parse("v4.10.0") > SemanticVersion::parse("v4.2.0"));
        assert_eq!(SemanticVersion::parse("v4.2"), SemanticVersion::parse("4.2.0"));
    }
}
