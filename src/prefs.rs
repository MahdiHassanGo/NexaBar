use objc2::rc::Retained;
use objc2::{class, msg_send, runtime::AnyObject};
use objc2_foundation::{NSString, NSUserDefaults};
use std::collections::HashMap;

fn defaults() -> Retained<NSUserDefaults> {
    NSUserDefaults::standardUserDefaults()
}

pub fn register_defaults() {
    // Ensure sane defaults for keys read across modules
    if defaults().objectForKey(&NSString::from_str("autoCheckUpdates")).is_none() {
        set_bool("autoCheckUpdates", true);
    }
    if defaults().objectForKey(&NSString::from_str("autoInstallUpdates")).is_none() {
        set_bool("autoInstallUpdates", true);
    }
    if defaults().objectForKey(&NSString::from_str("autoSyncScreenshots")).is_none() {
        set_bool("autoSyncScreenshots", true);
    }
    if defaults().objectForKey(&NSString::from_str("enableCaptureHotKey")).is_none() {
        set_bool("enableCaptureHotKey", true);
    }
    let mode = get_string("menuBarMode", "");
    if mode.is_empty() || mode == "full" {
        set_string("menuBarMode", "compact");
    }
}

pub fn get_string(key: &str, default: &str) -> String {
    let k = NSString::from_str(key);
    defaults()
        .stringForKey(&k)
        .map(|s| s.to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| default.to_string())
}

pub fn set_string(key: &str, value: &str) {
    let k = NSString::from_str(key);
    let v = NSString::from_str(value);
    unsafe { defaults().setObject_forKey(Some(&v), &k) };
}

pub fn get_bool(key: &str, default: bool) -> bool {
    let k = NSString::from_str(key);
    if defaults().objectForKey(&k).is_none() {
        return default;
    }
    defaults().boolForKey(&k)
}

pub fn set_bool(key: &str, value: bool) {
    let k = NSString::from_str(key);
    defaults().setBool_forKey(value, &k);
}

pub fn synchronize() {
    defaults().synchronize();
}

pub fn get_json_map<T: serde::de::DeserializeOwned>(key: &str) -> HashMap<String, T> {
    let raw = get_string(key, "");
    if raw.is_empty() {
        return HashMap::new();
    }
    serde_json::from_str(&raw).unwrap_or_default()
}

pub fn set_json_map<T: serde::Serialize>(key: &str, map: &HashMap<String, T>) {
    if let Ok(json) = serde_json::to_string(map) {
        set_string(key, &json);
    }
}

/// Launch at Login via macOS 13+ `SMAppService.mainAppService`.
pub fn launch_at_login_enabled() -> bool {
    unsafe {
        let Some(cls) = objc2::runtime::AnyClass::get(c"SMAppService") else {
            return false;
        };
        let service: *mut AnyObject = msg_send![cls, mainAppService];
        if service.is_null() {
            return false;
        }
        // SMAppServiceStatusEnabled == 1
        let status: isize = msg_send![service, status];
        status == 1
    }
}

pub fn set_launch_at_login(enabled: bool) -> Result<(), String> {
    unsafe {
        let cls = objc2::runtime::AnyClass::get(c"SMAppService")
            .ok_or_else(|| "SMAppService unavailable".to_string())?;
        let service: *mut AnyObject = msg_send![cls, mainAppService];
        if service.is_null() {
            return Err("SMAppService.mainAppService unavailable".to_string());
        }
        let status: isize = msg_send![service, status];
        let mut err: *mut AnyObject = std::ptr::null_mut();
        let ok: bool = if enabled {
            if status == 1 {
                return Ok(());
            }
            msg_send![service, registerAndReturnError: &mut err]
        } else {
            if status != 1 {
                return Ok(());
            }
            msg_send![service, unregisterAndReturnError: &mut err]
        };
        if ok {
            Ok(())
        } else {
            let _ = class!(NSObject);
            Err(if enabled {
                "Install NexaBar to Applications to enable Launch at Login".to_string()
            } else {
                "Failed to change Launch at Login".to_string()
            })
        }
    }
}
