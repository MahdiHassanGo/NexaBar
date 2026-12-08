use objc2::rc::Retained;
use objc2::AnyThread;
use objc2_app_kit::NSImage;
use objc2_foundation::NSString;
use std::collections::HashMap;
use std::ffi::{c_void, CString};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

extern "C" {
    fn CFPreferencesCopyAppValue(key: *const c_void, application_id: *const c_void) -> *const c_void;
    fn CFGetTypeID(cf: *const c_void) -> usize;
    fn CFStringGetTypeID() -> usize;
    fn CFRelease(cf: *const c_void);
}

pub fn capture_selection_to_clipboard() -> bool {
    Command::new("/usr/sbin/screencapture")
        .args(["-i", "-c"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

pub struct ScreenshotWatcher {
    processed: HashMap<String, SystemTime>,
    start_time: SystemTime,
    pending_retries: HashMap<PathBuf, u8>,
}

impl ScreenshotWatcher {
    pub fn new() -> Self {
        let start_time = SystemTime::now()
            .checked_sub(Duration::from_secs(2))
            .unwrap_or(UNIX_EPOCH);
        let mut w = Self {
            processed: HashMap::new(),
            start_time,
            pending_retries: HashMap::new(),
        };
        w.prepopulate();
        w
    }

    pub fn target_directories() -> Vec<PathBuf> {
        let mut dirs = Vec::new();

        // 1. Custom com.apple.screencapture location
        unsafe {
            let key = NSString::from_str("location");
            let app = NSString::from_str("com.apple.screencapture");
            let val = CFPreferencesCopyAppValue(
                (&*key as *const NSString) as *const c_void,
                (&*app as *const NSString) as *const c_void,
            );
            if !val.is_null() {
                if CFGetTypeID(val) == CFStringGetTypeID() {
                    if let Some(ns) = Retained::from_raw(val as *mut NSString) {
                        let raw = ns.to_string();
                        if !raw.is_empty() {
                            let expanded = expand_tilde(&raw);
                            if expanded.is_dir() {
                                dirs.push(expanded);
                            }
                        }
                    }
                } else {
                    CFRelease(val);
                }
            }
        }

        // 2. Standard ~/Desktop
        if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
            let desktop = home.join("Desktop");
            if desktop.is_dir() && !dirs.iter().any(|d| d == &desktop) {
                dirs.push(desktop);
            }
        }

        dirs
    }

    fn prepopulate(&mut self) {
        for dir in Self::target_directories() {
            let Ok(entries) = fs::read_dir(&dir) else { continue };
            for entry in entries.flatten() {
                let path = entry.path();
                if is_screenshot_file(&path) {
                    if let Ok(meta) = entry.metadata() {
                        if let Ok(mod_t) = meta.modified() {
                            self.processed.insert(path.to_string_lossy().into_owned(), mod_t);
                        }
                    }
                }
            }
        }
    }

    /// Scans watched directories and returns newly completed screenshot file paths.
    pub fn poll_new_screenshots(&mut self) -> Vec<PathBuf> {
        let mut found = Vec::new();
        for dir in Self::target_directories() {
            let Ok(entries) = fs::read_dir(&dir) else { continue };
            for entry in entries.flatten() {
                let path = entry.path();
                if !is_screenshot_file(&path) {
                    continue;
                }
                let Ok(meta) = entry.metadata() else { continue };
                let Ok(mod_t) = meta.modified() else { continue };
                if mod_t < self.start_time {
                    continue;
                }
                let key = path.to_string_lossy().into_owned();
                if let Some(prev) = self.processed.get(&key) {
                    if *prev >= mod_t {
                        continue;
                    }
                }

                // Wait until file has non-zero size and decodes cleanly as NSImage
                let valid = if meta.len() > 0 {
                    let ns_path = NSString::from_str(&key);
                    NSImage::initWithContentsOfFile(NSImage::alloc(), &ns_path)
                        .map(|img| img.isValid() && img.size().width > 0.0 && img.size().height > 0.0)
                        .unwrap_or(false)
                } else {
                    false
                };

                if valid {
                    self.processed.insert(key, mod_t);
                    self.pending_retries.remove(&path);
                    found.push(path);
                } else {
                    let tries = self.pending_retries.entry(path.clone()).or_insert(0);
                    *tries += 1;
                    if *tries > 6 {
                        self.processed.insert(key, mod_t);
                        self.pending_retries.remove(&path);
                    }
                }
            }
        }
        found
    }
}

fn expand_tilde(path: &str) -> PathBuf {
    if let Some(rest) = path.strip_prefix("~/") {
        if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
            return home.join(rest);
        }
    }
    PathBuf::from(path)
}

fn is_screenshot_file(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    if name.starts_with('.') {
        return false;
    }
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_lowercase())
        .unwrap_or_default();
    if !matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "heic" | "tiff") {
        return false;
    }

    if name.starts_with("Screenshot")
        || name.starts_with("Screen Shot")
        || name.starts_with("Capture")
        || name.starts_with("Bildschirmfoto")
        || name.starts_with("Captura de pantalla")
        || name.starts_with("Schermopname")
    {
        return true;
    }

    if let (Ok(c_path), Ok(c_attr)) = (
        CString::new(path.to_string_lossy().as_bytes()),
        CString::new("com.apple.metadata:kMDItemIsScreenCapture"),
    ) {
        let len = unsafe {
            libc::getxattr(c_path.as_ptr(), c_attr.as_ptr(), std::ptr::null_mut(), 0, 0, 0)
        };
        if len > 0 {
            return true;
        }
    }
    false
}
