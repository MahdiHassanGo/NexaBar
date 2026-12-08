use crate::prefs;
use objc2::rc::{autoreleasepool, Retained};
use objc2::{class, msg_send, runtime::AnyObject};
use objc2_app_kit::{NSRunningApplication, NSWorkspace};
use objc2_foundation::{NSArray, NSDictionary, NSNumber, NSString};
use std::collections::{HashMap, HashSet};
use std::ffi::{c_void, CStr, CString};
use std::mem::size_of;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

pub type AudioObjectID = u32;
pub type OSStatus = i32;

const K_AUDIO_OBJECT_UNKNOWN: AudioObjectID = 0;
const K_AUDIO_OBJECT_SYSTEM_OBJECT: AudioObjectID = 1;

const fn fourcc(b: &[u8; 4]) -> u32 {
    ((b[0] as u32) << 24) | ((b[1] as u32) << 16) | ((b[2] as u32) << 8) | (b[3] as u32)
}

const K_AUDIO_OBJECT_PROPERTY_SCOPE_GLOBAL: u32 = fourcc(b"glob");
const K_AUDIO_DEVICE_PROPERTY_SCOPE_OUTPUT: u32 = fourcc(b"outp");
const K_AUDIO_OBJECT_PROPERTY_ELEMENT_MAIN: u32 = 0;

const K_AUDIO_HARDWARE_PROPERTY_DEVICES: u32 = fourcc(b"dev#");
const K_AUDIO_HARDWARE_PROPERTY_DEFAULT_OUTPUT_DEVICE: u32 = fourcc(b"dOut");
const K_AUDIO_HARDWARE_PROPERTY_PROCESS_OBJECT_LIST: u32 = fourcc(b"prs#");
const K_AUDIO_OBJECT_PROPERTY_NAME: u32 = fourcc(b"lnam");
const K_AUDIO_DEVICE_PROPERTY_DEVICE_UID: u32 = fourcc(b"uid ");
const K_AUDIO_DEVICE_PROPERTY_STREAM_CONFIGURATION: u32 = fourcc(b"slay");
const K_AUDIO_DEVICE_PROPERTY_VOLUME_SCALAR: u32 = fourcc(b"volm");
const K_AUDIO_DEVICE_PROPERTY_VIRTUAL_MAIN_VOLUME: u32 = fourcc(b"virt");
const K_AUDIO_DEVICE_PROPERTY_MUTE: u32 = fourcc(b"mute");
const K_AUDIO_PROCESS_PROPERTY_PID: u32 = fourcc(b"ppid");
const K_AUDIO_PROCESS_PROPERTY_BUNDLE_ID: u32 = fourcc(b"pbid");
const K_AUDIO_PROCESS_PROPERTY_IS_RUNNING_OUTPUT: u32 = fourcc(b"piro");

#[repr(C)]
#[derive(Clone, Copy)]
struct AudioObjectPropertyAddress {
    m_selector: u32,
    m_scope: u32,
    m_element: u32,
}

#[repr(C)]
struct AudioBuffer {
    m_number_channels: u32,
    m_data_byte_size: u32,
    m_data: *mut c_void,
}

#[repr(C)]
struct AudioBufferList {
    m_number_buffers: u32,
    m_buffers: [AudioBuffer; 1],
}

type AudioDeviceIOProc = extern "C" fn(
    in_device: AudioObjectID,
    in_now: *const c_void,
    in_input_data: *const AudioBufferList,
    in_input_time: *const c_void,
    out_output_data: *mut AudioBufferList,
    in_output_time: *const c_void,
    in_client_data: *mut c_void,
) -> OSStatus;

type AudioDeviceIOProcID = *mut c_void;

type AudioObjectPropertyListenerProc = extern "C" fn(
    in_object_id: AudioObjectID,
    in_number_addresses: u32,
    in_addresses: *const AudioObjectPropertyAddress,
    in_client_data: *mut c_void,
) -> OSStatus;

extern "C" {
    fn AudioObjectGetPropertyDataSize(
        in_object_id: AudioObjectID,
        in_address: *const AudioObjectPropertyAddress,
        in_qualifier_data_size: u32,
        in_qualifier_data: *const c_void,
        out_data_size: *mut u32,
    ) -> OSStatus;
    fn AudioObjectGetPropertyData(
        in_object_id: AudioObjectID,
        in_address: *const AudioObjectPropertyAddress,
        in_qualifier_data_size: u32,
        in_qualifier_data: *const c_void,
        io_data_size: *mut u32,
        out_data: *mut c_void,
    ) -> OSStatus;
    fn AudioObjectSetPropertyData(
        in_object_id: AudioObjectID,
        in_address: *const AudioObjectPropertyAddress,
        in_qualifier_data_size: u32,
        in_qualifier_data: *const c_void,
        in_data_size: u32,
        in_data: *const c_void,
    ) -> OSStatus;
    fn AudioObjectAddPropertyListener(
        in_object_id: AudioObjectID,
        in_address: *const AudioObjectPropertyAddress,
        in_listener: AudioObjectPropertyListenerProc,
        in_client_data: *mut c_void,
    ) -> OSStatus;
    fn AudioObjectRemovePropertyListener(
        in_object_id: AudioObjectID,
        in_address: *const AudioObjectPropertyAddress,
        in_listener: AudioObjectPropertyListenerProc,
        in_client_data: *mut c_void,
    ) -> OSStatus;

    fn AudioHardwareCreateProcessTap(
        in_description: *mut AnyObject,
        out_tap_id: *mut AudioObjectID,
    ) -> OSStatus;
    fn AudioHardwareDestroyProcessTap(in_tap: AudioObjectID) -> OSStatus;
    fn AudioHardwareCreateAggregateDevice(
        in_description: *const c_void,
        out_device_id: *mut AudioObjectID,
    ) -> OSStatus;
    fn AudioHardwareDestroyAggregateDevice(in_device: AudioObjectID) -> OSStatus;

    fn AudioDeviceCreateIOProcID(
        in_device: AudioObjectID,
        in_proc: AudioDeviceIOProc,
        in_client_data: *mut c_void,
        out_io_proc_id: *mut AudioDeviceIOProcID,
    ) -> OSStatus;
    fn AudioDeviceDestroyIOProcID(
        in_device: AudioObjectID,
        in_io_proc_id: AudioDeviceIOProcID,
    ) -> OSStatus;
    fn AudioDeviceStart(in_device: AudioObjectID, in_proc_id: AudioDeviceIOProcID) -> OSStatus;
    fn AudioDeviceStop(in_device: AudioObjectID, in_proc_id: AudioDeviceIOProcID) -> OSStatus;

    fn CFRelease(cf: *const c_void);
}

#[derive(Clone, Debug)]
pub struct AudioDeviceItem {
    pub id: AudioObjectID,
    pub name: String,
    pub volume: f64,
    pub is_muted: bool,
    pub is_default_output: bool,
}

impl AudioDeviceItem {
    pub fn icon_symbol(&self) -> &'static str {
        let lower = self.name.to_lowercase();
        if lower.contains("headphone")
            || lower.contains("hifi")
            || lower.contains("airpod")
            || lower.contains("ear")
            || lower.contains("buds")
        {
            "headphones"
        } else if lower.contains("speaker") || lower.contains("macbook") || lower.contains("internal") {
            "laptopcomputer"
        } else if lower.contains("tv")
            || lower.contains("display")
            || lower.contains("hdmi")
            || lower.contains("monitor")
        {
            "tv"
        } else {
            "speaker.wave.2.fill"
        }
    }
}

#[derive(Clone)]
pub struct AppAudioItem {
    pub bundle_id: String,
    pub name: String,
    pub volume: f64,
    pub is_muted: bool,
    pub pid: libc::pid_t,
    pub process_object_ids: Vec<AudioObjectID>,
}

fn read_cf_string_prop(object_id: AudioObjectID, selector: u32) -> Option<String> {
    let addr = AudioObjectPropertyAddress {
        m_selector: selector,
        m_scope: K_AUDIO_OBJECT_PROPERTY_SCOPE_GLOBAL,
        m_element: K_AUDIO_OBJECT_PROPERTY_ELEMENT_MAIN,
    };
    let mut cf_str: *const AnyObject = null();
    let mut size = size_of::<*const AnyObject>() as u32;
    let status = unsafe {
        AudioObjectGetPropertyData(
            object_id,
            &addr,
            0,
            null(),
            &mut size,
            &mut cf_str as *mut _ as *mut c_void,
        )
    };
    if status != 0 || cf_str.is_null() {
        return None;
    }
    let s = unsafe {
        let ns: &NSString = &*(cf_str as *const NSString);
        let out = ns.to_string();
        CFRelease(cf_str as *const c_void);
        out
    };
    Some(s)
}

fn default_output_device_id() -> AudioObjectID {
    let addr = AudioObjectPropertyAddress {
        m_selector: K_AUDIO_HARDWARE_PROPERTY_DEFAULT_OUTPUT_DEVICE,
        m_scope: K_AUDIO_OBJECT_PROPERTY_SCOPE_GLOBAL,
        m_element: K_AUDIO_OBJECT_PROPERTY_ELEMENT_MAIN,
    };
    let mut id: AudioObjectID = 0;
    let mut size = size_of::<AudioObjectID>() as u32;
    unsafe {
        AudioObjectGetPropertyData(
            K_AUDIO_OBJECT_SYSTEM_OBJECT,
            &addr,
            0,
            null(),
            &mut size,
            &mut id as *mut _ as *mut c_void,
        );
    }
    id
}

fn has_output_channels(device_id: AudioObjectID) -> bool {
    let addr = AudioObjectPropertyAddress {
        m_selector: K_AUDIO_DEVICE_PROPERTY_STREAM_CONFIGURATION,
        m_scope: K_AUDIO_DEVICE_PROPERTY_SCOPE_OUTPUT,
        m_element: K_AUDIO_OBJECT_PROPERTY_ELEMENT_MAIN,
    };
    let mut size: u32 = 0;
    let status = unsafe {
        AudioObjectGetPropertyDataSize(device_id, &addr, 0, null(), &mut size)
    };
    if status != 0 || size == 0 {
        return false;
    }
    let mut buf = vec![0u8; size as usize];
    let status = unsafe {
        AudioObjectGetPropertyData(
            device_id,
            &addr,
            0,
            null(),
            &mut size,
            buf.as_mut_ptr() as *mut c_void,
        )
    };
    if status != 0 {
        return false;
    }
    unsafe {
        let list = &*(buf.as_ptr() as *const AudioBufferList);
        let n = list.m_number_buffers as usize;
        if n == 0 {
            return false;
        }
        let buffers = std::slice::from_raw_parts(list.m_buffers.as_ptr(), n);
        buffers.iter().map(|b| b.m_number_channels).sum::<u32>() > 0
    }
}

fn get_device_volume(device_id: AudioObjectID) -> f64 {
    let mut addr = AudioObjectPropertyAddress {
        m_selector: K_AUDIO_DEVICE_PROPERTY_VOLUME_SCALAR,
        m_scope: K_AUDIO_DEVICE_PROPERTY_SCOPE_OUTPUT,
        m_element: K_AUDIO_OBJECT_PROPERTY_ELEMENT_MAIN,
    };
    let mut vol: f32 = 0.5;
    let mut size = size_of::<f32>() as u32;
    unsafe {
        if AudioObjectGetPropertyData(device_id, &addr, 0, null(), &mut size, &mut vol as *mut _ as *mut c_void) != 0 {
            addr.m_element = 1;
            if AudioObjectGetPropertyData(device_id, &addr, 0, null(), &mut size, &mut vol as *mut _ as *mut c_void) != 0 {
                addr.m_selector = K_AUDIO_DEVICE_PROPERTY_VIRTUAL_MAIN_VOLUME;
                addr.m_element = K_AUDIO_OBJECT_PROPERTY_ELEMENT_MAIN;
                if AudioObjectGetPropertyData(device_id, &addr, 0, null(), &mut size, &mut vol as *mut _ as *mut c_void) != 0 {
                    return 0.5;
                }
            }
        }
    }
    (vol as f64).clamp(0.0, 1.0)
}

fn get_device_mute(device_id: AudioObjectID) -> bool {
    let mut addr = AudioObjectPropertyAddress {
        m_selector: K_AUDIO_DEVICE_PROPERTY_MUTE,
        m_scope: K_AUDIO_DEVICE_PROPERTY_SCOPE_OUTPUT,
        m_element: K_AUDIO_OBJECT_PROPERTY_ELEMENT_MAIN,
    };
    let mut mute: u32 = 0;
    let mut size = size_of::<u32>() as u32;
    unsafe {
        if AudioObjectGetPropertyData(device_id, &addr, 0, null(), &mut size, &mut mute as *mut _ as *mut c_void) != 0 {
            addr.m_element = 1;
            AudioObjectGetPropertyData(device_id, &addr, 0, null(), &mut size, &mut mute as *mut _ as *mut c_void);
        }
    }
    mute != 0
}

pub fn get_output_devices() -> Vec<AudioDeviceItem> {
    let addr = AudioObjectPropertyAddress {
        m_selector: K_AUDIO_HARDWARE_PROPERTY_DEVICES,
        m_scope: K_AUDIO_OBJECT_PROPERTY_SCOPE_GLOBAL,
        m_element: K_AUDIO_OBJECT_PROPERTY_ELEMENT_MAIN,
    };
    let mut size: u32 = 0;
    if unsafe { AudioObjectGetPropertyDataSize(K_AUDIO_OBJECT_SYSTEM_OBJECT, &addr, 0, null(), &mut size) } != 0
        || size == 0
    {
        return fallback_devices();
    }
    let count = (size as usize) / size_of::<AudioObjectID>();
    let mut ids = vec![0u32; count];
    if unsafe {
        AudioObjectGetPropertyData(
            K_AUDIO_OBJECT_SYSTEM_OBJECT,
            &addr,
            0,
            null(),
            &mut size,
            ids.as_mut_ptr() as *mut c_void,
        )
    } != 0
    {
        return fallback_devices();
    }

    let default_id = default_output_device_id();
    let mut out = Vec::new();
    for id in ids {
        if !has_output_channels(id) {
            continue;
        }
        let Some(name) = read_cf_string_prop(id, K_AUDIO_OBJECT_PROPERTY_NAME) else {
            continue;
        };
        if name.is_empty() {
            continue;
        }
        out.push(AudioDeviceItem {
            id,
            name,
            volume: get_device_volume(id),
            is_muted: get_device_mute(id),
            is_default_output: id == default_id,
        });
    }
    if out.is_empty() { fallback_devices() } else { out }
}

fn fallback_devices() -> Vec<AudioDeviceItem> {
    let id = default_output_device_id();
    vec![AudioDeviceItem {
        id: if id != 0 { id } else { 1 },
        name: "Mac Audio Output".into(),
        volume: if id != 0 { get_device_volume(id) } else { 0.5 },
        is_muted: false,
        is_default_output: true,
    }]
}

pub fn set_default_output_device(id: AudioObjectID) {
    let addr = AudioObjectPropertyAddress {
        m_selector: K_AUDIO_HARDWARE_PROPERTY_DEFAULT_OUTPUT_DEVICE,
        m_scope: K_AUDIO_OBJECT_PROPERTY_SCOPE_GLOBAL,
        m_element: K_AUDIO_OBJECT_PROPERTY_ELEMENT_MAIN,
    };
    let dev = id;
    unsafe {
        AudioObjectSetPropertyData(
            K_AUDIO_OBJECT_SYSTEM_OBJECT,
            &addr,
            0,
            null(),
            size_of::<AudioObjectID>() as u32,
            &dev as *const _ as *const c_void,
        );
    }
}

pub fn set_device_volume(device_id: AudioObjectID, volume: f64) {
    let v = volume.clamp(0.0, 1.0) as f32;
    let mut addr = AudioObjectPropertyAddress {
        m_selector: K_AUDIO_DEVICE_PROPERTY_VOLUME_SCALAR,
        m_scope: K_AUDIO_DEVICE_PROPERTY_SCOPE_OUTPUT,
        m_element: K_AUDIO_OBJECT_PROPERTY_ELEMENT_MAIN,
    };
    let size = size_of::<f32>() as u32;
    unsafe {
        if AudioObjectSetPropertyData(device_id, &addr, 0, null(), size, &v as *const _ as *const c_void) != 0 {
            addr.m_element = 1;
            if AudioObjectSetPropertyData(device_id, &addr, 0, null(), size, &v as *const _ as *const c_void) != 0 {
                addr.m_selector = K_AUDIO_DEVICE_PROPERTY_VIRTUAL_MAIN_VOLUME;
                addr.m_element = K_AUDIO_OBJECT_PROPERTY_ELEMENT_MAIN;
                AudioObjectSetPropertyData(device_id, &addr, 0, null(), size, &v as *const _ as *const c_void);
            }
        }
    }
}

pub fn set_device_mute(device_id: AudioObjectID, muted: bool) {
    let m: u32 = if muted { 1 } else { 0 };
    let mut addr = AudioObjectPropertyAddress {
        m_selector: K_AUDIO_DEVICE_PROPERTY_MUTE,
        m_scope: K_AUDIO_DEVICE_PROPERTY_SCOPE_OUTPUT,
        m_element: K_AUDIO_OBJECT_PROPERTY_ELEMENT_MAIN,
    };
    let size = size_of::<u32>() as u32;
    unsafe {
        if AudioObjectSetPropertyData(device_id, &addr, 0, null(), size, &m as *const _ as *const c_void) != 0 {
            addr.m_element = 1;
            AudioObjectSetPropertyData(device_id, &addr, 0, null(), size, &m as *const _ as *const c_void);
        }
    }
}

// --- CoreAudio Listener ---

static AUDIO_DIRTY: AtomicBool = AtomicBool::new(false);

extern "C" fn audio_listener_proc(
    _id: AudioObjectID,
    _n: u32,
    _addrs: *const AudioObjectPropertyAddress,
    _client_data: *mut c_void,
) -> OSStatus {
    AUDIO_DIRTY.store(true, Ordering::Relaxed);
    0
}

pub fn install_audio_listeners() {
    for selector in [
        K_AUDIO_HARDWARE_PROPERTY_DEVICES,
        K_AUDIO_HARDWARE_PROPERTY_DEFAULT_OUTPUT_DEVICE,
        K_AUDIO_HARDWARE_PROPERTY_PROCESS_OBJECT_LIST,
    ] {
        let addr = AudioObjectPropertyAddress {
            m_selector: selector,
            m_scope: K_AUDIO_OBJECT_PROPERTY_SCOPE_GLOBAL,
            m_element: K_AUDIO_OBJECT_PROPERTY_ELEMENT_MAIN,
        };
        unsafe {
            AudioObjectAddPropertyListener(
                K_AUDIO_OBJECT_SYSTEM_OBJECT,
                &addr,
                audio_listener_proc,
                null_mut(),
            );
        }
    }
}

pub fn remove_audio_listeners() {
    for selector in [
        K_AUDIO_HARDWARE_PROPERTY_DEVICES,
        K_AUDIO_HARDWARE_PROPERTY_DEFAULT_OUTPUT_DEVICE,
        K_AUDIO_HARDWARE_PROPERTY_PROCESS_OBJECT_LIST,
    ] {
        let addr = AudioObjectPropertyAddress {
            m_selector: selector,
            m_scope: K_AUDIO_OBJECT_PROPERTY_SCOPE_GLOBAL,
            m_element: K_AUDIO_OBJECT_PROPERTY_ELEMENT_MAIN,
        };
        unsafe {
            AudioObjectRemovePropertyListener(
                K_AUDIO_OBJECT_SYSTEM_OBJECT,
                &addr,
                audio_listener_proc,
                null_mut(),
            );
        }
    }
}

pub fn take_audio_dirty() -> bool {
    AUDIO_DIRTY.swap(false, Ordering::Relaxed)
}

// --- Per-App Audio Process Taps ---

fn has_audio_capture_permission() -> bool {
    type PreflightFn = extern "C" fn(*const c_void, *const c_void) -> isize;
    static FN: OnceLock<Option<PreflightFn>> = OnceLock::new();
    let f = FN.get_or_init(|| unsafe {
        let path = CString::new("/System/Library/PrivateFrameworks/TCC.framework/Versions/A/TCC").ok()?;
        let handle = libc::dlopen(path.as_ptr(), libc::RTLD_NOW);
        if handle.is_null() {
            return None;
        }
        let sym_name = CString::new("TCCAccessPreflight").ok()?;
        let sym = libc::dlsym(handle, sym_name.as_ptr());
        if sym.is_null() {
            None
        } else {
            Some(std::mem::transmute::<*mut c_void, PreflightFn>(sym))
        }
    });
    let Some(preflight) = f else { return true };
    let key = NSString::from_str("kTCCServiceAudioCapture");
    let res = preflight((&*key as *const NSString) as *const c_void, null());
    res != 1
}

fn get_responsible_pid(pid: libc::pid_t) -> Option<libc::pid_t> {
    type RespFn = extern "C" fn(libc::pid_t) -> libc::pid_t;
    static FN: OnceLock<Option<RespFn>> = OnceLock::new();
    let f = FN.get_or_init(|| unsafe {
        let name = CString::new("responsibility_get_pid_responsible_for_pid").ok()?;
        let sym = libc::dlsym(libc::RTLD_DEFAULT, name.as_ptr());
        if sym.is_null() {
            None
        } else {
            Some(std::mem::transmute::<*mut c_void, RespFn>(sym))
        }
    });
    let func = (*f)?;
    let r = func(pid);
    if r > 0 && r != pid { Some(r) } else { None }
}

#[repr(C)]
struct ProcBsdInfo {
    pbi_flags: u32,
    pbi_status: u32,
    pbi_xstatus: u32,
    pbi_pid: u32,
    pbi_ppid: u32,
    _rest: [u8; 116], // remaining fields of struct proc_bsdinfo (total 136 bytes)
}

extern "C" {
    fn proc_pidinfo(
        pid: libc::c_int,
        flavor: libc::c_int,
        arg: u64,
        buffer: *mut c_void,
        buffersize: libc::c_int,
    ) -> libc::c_int;
}

fn parent_pid(pid: libc::pid_t) -> Option<libc::pid_t> {
    unsafe {
        let mut info: ProcBsdInfo = std::mem::zeroed();
        let size = size_of::<ProcBsdInfo>() as libc::c_int;
        let ret = proc_pidinfo(pid, 3 /* PROC_PIDTBSDINFO */, 0, &mut info as *mut _ as *mut c_void, size);
        if ret == size && info.pbi_ppid > 0 {
            Some(info.pbi_ppid as libc::pid_t)
        } else {
            None
        }
    }
}

const SYSTEM_DAEMON_PREFIXES: &[&str] = &[
    "com.apple.siri",
    "com.apple.Siri",
    "com.apple.assistant",
    "com.apple.audio",
    "com.apple.coreaudio",
    "com.apple.mediaremote",
    "com.apple.accessibility.heard",
    "com.apple.hearingd",
    "com.apple.voicebankingd",
    "com.apple.systemsound",
    "com.apple.FrontBoardServices",
    "com.apple.frontboard",
    "com.apple.springboard",
    "com.apple.notificationcenter",
    "com.apple.NotificationCenter",
    "com.apple.UserNotifications",
    "com.apple.usernotifications",
    "com.apple.SpeechRecognitionCore",
    "com.apple.speech",
    "com.apple.dictation",
    "com.apple.corespeech",
    "com.apple.CoreSpeech",
    "com.apple.VoiceControl",
    "com.apple.voicecontrol",
    "com.apple.sound",
    "com.apple.WebKit",
];

const SYSTEM_DAEMON_NAMES: &[&str] = &[
    "systemsoundserverd",
    "systemsoundserv",
    "coreaudiod",
    "audiomxd",
    "speechrecognitiond",
    "dictationd",
    "corespeech",
    "launchd",
];

fn is_system_daemon(bundle_id: Option<&str>, name: &str) -> bool {
    if let Some(bid) = bundle_id {
        if SYSTEM_DAEMON_PREFIXES.iter().any(|p| bid.starts_with(p)) {
            return true;
        }
    }
    let lower = name.to_lowercase();
    SYSTEM_DAEMON_NAMES.iter().any(|n| lower.starts_with(n))
}

fn read_audio_process_list() -> Vec<AudioObjectID> {
    let addr = AudioObjectPropertyAddress {
        m_selector: K_AUDIO_HARDWARE_PROPERTY_PROCESS_OBJECT_LIST,
        m_scope: K_AUDIO_OBJECT_PROPERTY_SCOPE_GLOBAL,
        m_element: K_AUDIO_OBJECT_PROPERTY_ELEMENT_MAIN,
    };
    let mut size: u32 = 0;
    if unsafe { AudioObjectGetPropertyDataSize(K_AUDIO_OBJECT_SYSTEM_OBJECT, &addr, 0, null(), &mut size) } != 0
        || size < size_of::<AudioObjectID>() as u32
    {
        return Vec::new();
    }
    let count = (size as usize) / size_of::<AudioObjectID>();
    let mut ids = vec![0u32; count];
    if unsafe {
        AudioObjectGetPropertyData(
            K_AUDIO_OBJECT_SYSTEM_OBJECT,
            &addr,
            0,
            null(),
            &mut size,
            ids.as_mut_ptr() as *mut c_void,
        )
    } != 0
    {
        return Vec::new();
    }
    ids
}

fn read_process_pid(object_id: AudioObjectID) -> Option<libc::pid_t> {
    let addr = AudioObjectPropertyAddress {
        m_selector: K_AUDIO_PROCESS_PROPERTY_PID,
        m_scope: K_AUDIO_OBJECT_PROPERTY_SCOPE_GLOBAL,
        m_element: K_AUDIO_OBJECT_PROPERTY_ELEMENT_MAIN,
    };
    let mut pid: libc::pid_t = 0;
    let mut size = size_of::<libc::pid_t>() as u32;
    let status = unsafe {
        AudioObjectGetPropertyData(object_id, &addr, 0, null(), &mut size, &mut pid as *mut _ as *mut c_void)
    };
    if status == 0 && pid > 0 { Some(pid) } else { None }
}

fn read_process_running_output(object_id: AudioObjectID) -> bool {
    let addr = AudioObjectPropertyAddress {
        m_selector: K_AUDIO_PROCESS_PROPERTY_IS_RUNNING_OUTPUT,
        m_scope: K_AUDIO_OBJECT_PROPERTY_SCOPE_GLOBAL,
        m_element: K_AUDIO_OBJECT_PROPERTY_ELEMENT_MAIN,
    };
    let mut running: u32 = 0;
    let mut size = size_of::<u32>() as u32;
    let status = unsafe {
        AudioObjectGetPropertyData(object_id, &addr, 0, null(), &mut size, &mut running as *mut _ as *mut c_void)
    };
    status == 0 && running != 0
}

pub fn get_running_audio_apps(existing: &[AppAudioItem]) -> Vec<AppAudioItem> {
    autoreleasepool(|_| get_running_audio_apps_inner(existing))
}

fn get_running_audio_apps_inner(existing: &[AppAudioItem]) -> Vec<AppAudioItem> {
    let existing_map: HashMap<&str, &AppAudioItem> =
        existing.iter().map(|i| (i.bundle_id.as_str(), i)).collect();
    let saved_volumes: HashMap<String, f64> = prefs::get_json_map("appVolumes");
    let saved_mutes: HashMap<String, bool> = prefs::get_json_map("appMutes");

    let workspace = NSWorkspace::sharedWorkspace();
    let running = workspace.runningApplications();
    let mut apps_by_pid: HashMap<libc::pid_t, Retained<NSRunningApplication>> = HashMap::new();
    for app in running.iter() {
        apps_by_pid.insert(app.processIdentifier(), app);
    }

    let my_pid = std::process::id() as libc::pid_t;
    struct Group {
        pid: libc::pid_t,
        bundle_id: String,
        name: String,
        object_ids: Vec<AudioObjectID>,
    }
    let mut grouped: HashMap<libc::pid_t, Group> = HashMap::new();

    for object_id in read_audio_process_list() {
        let Some(pid) = read_process_pid(object_id) else {
            continue;
        };
        if pid == my_pid || !read_process_running_output(object_id) {
            continue;
        }

        let resolved = resolve_owning_app(pid, &apps_by_pid);
        let owner_pid = resolved.as_ref().map(|a| a.processIdentifier()).unwrap_or(pid);
        let raw_bid = resolved
            .as_ref()
            .and_then(|a| a.bundleIdentifier().map(|s| s.to_string()))
            .or_else(|| read_cf_string_prop(object_id, K_AUDIO_PROCESS_PROPERTY_BUNDLE_ID));

        let name = resolved
            .as_ref()
            .and_then(|a| a.localizedName().map(|s| s.to_string()))
            .or_else(|| raw_bid.as_ref().and_then(|b| b.split('.').next_back().map(String::from)))
            .unwrap_or_else(|| "Audio App".to_string());

        if is_system_daemon(raw_bid.as_deref(), &name) {
            continue;
        }
        let bundle_id = raw_bid.unwrap_or_else(|| format!("audio-process-{owner_pid}"));
        if bundle_id == "com.nexabar.app" {
            continue;
        }

        if let Some(g) = grouped.get_mut(&owner_pid) {
            if !g.object_ids.contains(&object_id) {
                g.object_ids.push(object_id);
                g.object_ids.sort_unstable();
            }
        } else {
            grouped.insert(
                owner_pid,
                Group {
                    pid: owner_pid,
                    bundle_id,
                    name,
                    object_ids: vec![object_id],
                },
            );
        }
    }

    let mut items: Vec<AppAudioItem> = grouped
        .into_values()
        .map(|g| {
            let ex = existing_map.get(g.bundle_id.as_str());
            let vol = ex
                .map(|e| e.volume)
                .or_else(|| saved_volumes.get(&g.bundle_id).copied())
                .unwrap_or(1.0);
            let muted = ex
                .map(|e| e.is_muted)
                .or_else(|| saved_mutes.get(&g.bundle_id).copied())
                .unwrap_or(false);
            AppAudioItem {
                bundle_id: g.bundle_id,
                name: g.name,
                volume: vol,
                is_muted: muted,
                pid: g.pid,
                process_object_ids: g.object_ids,
            }
        })
        .collect();

    items.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    items
}

fn resolve_owning_app(
    pid: libc::pid_t,
    apps_by_pid: &HashMap<libc::pid_t, Retained<NSRunningApplication>>,
) -> Option<Retained<NSRunningApplication>> {
    let is_app_bundle = |app: &NSRunningApplication| {
        app.bundleURL()
            .and_then(|u| u.pathExtension().map(|e| e.to_string().eq_ignore_ascii_case("app")))
            .unwrap_or(false)
    };

    if let Some(resp) = get_responsible_pid(pid) {
        if let Some(app) = apps_by_pid.get(&resp) {
            if is_app_bundle(app) {
                return Some(app.clone());
            }
        }
    }

    let mut cur = pid;
    let mut visited = HashSet::new();
    while cur > 1 && visited.insert(cur) {
        if let Some(app) = apps_by_pid.get(&cur) {
            if is_app_bundle(app) {
                return Some(app.clone());
            }
        }
        match parent_pid(cur) {
            Some(p) if p != cur => cur = p,
            _ => break,
        }
    }
    apps_by_pid.get(&pid).cloned()
}

// --- Audio Tap Session ---

#[repr(C)]
struct TapSharedGain {
    target_bits: AtomicU32,
    current_gain: Mutex<f32>,
}

extern "C" fn tap_io_proc(
    _device: AudioObjectID,
    _now: *const c_void,
    input_data: *const AudioBufferList,
    _input_time: *const c_void,
    output_data: *mut AudioBufferList,
    _output_time: *const c_void,
    client_data: *mut c_void,
) -> OSStatus {
    unsafe {
        if output_data.is_null() {
            return 0;
        }
        let out_list = &mut *output_data;
        let out_count = out_list.m_number_buffers as usize;
        let out_bufs = std::slice::from_raw_parts_mut(out_list.m_buffers.as_mut_ptr(), out_count);

        if input_data.is_null() || client_data.is_null() {
            for b in out_bufs {
                if !b.m_data.is_null() {
                    std::ptr::write_bytes(b.m_data as *mut u8, 0, b.m_data_byte_size as usize);
                }
            }
            return 0;
        }

        let in_list = &*input_data;
        let in_count = in_list.m_number_buffers as usize;
        let in_bufs = std::slice::from_raw_parts(in_list.m_buffers.as_ptr(), in_count);
        if in_count == 0 || out_count == 0 {
            for b in out_bufs {
                if !b.m_data.is_null() {
                    std::ptr::write_bytes(b.m_data as *mut u8, 0, b.m_data_byte_size as usize);
                }
            }
            return 0;
        }

        let shared = &*(client_data as *const TapSharedGain);
        let target = f32::from_bits(shared.target_bits.load(Ordering::Relaxed));
        let mut gain = shared.current_gain.try_lock().map(|g| *g).unwrap_or(target);
        let ramp = 0.0015f32;
        let is_muted = target <= 0.0001 && gain <= 0.0001;
        let is_steady = (target - gain).abs() < 0.0001;

        for (out_idx, out_buf) in out_bufs.iter_mut().enumerate() {
            if out_buf.m_data.is_null() {
                continue;
            }
            let in_idx = if in_count > out_count {
                in_count - out_count + out_idx
            } else {
                out_idx
            };
            if in_idx >= in_count || in_bufs[in_idx].m_data.is_null() {
                std::ptr::write_bytes(out_buf.m_data as *mut u8, 0, out_buf.m_data_byte_size as usize);
                continue;
            }
            if is_muted {
                std::ptr::write_bytes(out_buf.m_data as *mut u8, 0, out_buf.m_data_byte_size as usize);
                continue;
            }

            let in_buf = &in_bufs[in_idx];
            let in_ch = (in_buf.m_number_channels as usize).max(1);
            let out_ch = (out_buf.m_number_channels as usize).max(1);
            let in_samples = std::slice::from_raw_parts(
                in_buf.m_data as *const f32,
                (in_buf.m_data_byte_size as usize) / size_of::<f32>(),
            );
            let out_samples = std::slice::from_raw_parts_mut(
                out_buf.m_data as *mut f32,
                (out_buf.m_data_byte_size as usize) / size_of::<f32>(),
            );
            let frames = (in_samples.len() / in_ch).min(out_samples.len() / out_ch);
            if frames == 0 {
                std::ptr::write_bytes(out_buf.m_data as *mut u8, 0, out_buf.m_data_byte_size as usize);
                continue;
            }

            let total_samples = frames * out_ch;
            if in_ch == out_ch {
                if is_steady {
                    for (o, i) in out_samples[..total_samples]
                        .iter_mut()
                        .zip(&in_samples[..total_samples])
                    {
                        *o = *i * target;
                    }
                    gain = target;
                } else {
                    for f in 0..frames {
                        gain += (target - gain) * ramp;
                        let base = f * out_ch;
                        for ch in 0..out_ch {
                            out_samples[base + ch] = in_samples[base + ch] * gain;
                        }
                    }
                }
            } else {
                let copy_ch = in_ch.min(out_ch);
                for f in 0..frames {
                    gain += (target - gain) * ramp;
                    let in_base = f * in_ch;
                    let out_base = f * out_ch;
                    for ch in 0..out_ch {
                        out_samples[out_base + ch] = if ch < copy_ch {
                            in_samples[in_base + ch] * gain
                        } else {
                            0.0
                        };
                    }
                }
            }

            if total_samples < out_samples.len() {
                out_samples[total_samples..].fill(0.0);
            }
        }

        if let Ok(mut g) = shared.current_gain.try_lock() {
            *g = gain;
        }
    }
    0
}

struct TapSession {
    process_object_ids: Vec<AudioObjectID>,
    output_uid: String,
    tap_id: AudioObjectID,
    aggregate_id: AudioObjectID,
    io_proc_id: AudioDeviceIOProcID,
    shared: Arc<TapSharedGain>,
    stopped: bool,
}

unsafe impl Send for TapSession {}

impl TapSession {
    fn start(
        app_name: &str,
        process_object_ids: Vec<AudioObjectID>,
        output_uid: String,
        volume: f64,
        muted: bool,
    ) -> Result<Self, String> {
        autoreleasepool(|_| Self::start_inner(app_name, process_object_ids, output_uid, volume, muted))
    }

    fn start_inner(
        app_name: &str,
        process_object_ids: Vec<AudioObjectID>,
        output_uid: String,
        volume: f64,
        muted: bool,
    ) -> Result<Self, String> {
        let mut sorted_ids = process_object_ids;
        sorted_ids.sort_unstable();

        let initial = if muted { 0.0f32 } else { volume.clamp(0.0, 1.0) as f32 };
        let shared = Arc::new(TapSharedGain {
            target_bits: AtomicU32::new(initial.to_bits()),
            current_gain: Mutex::new(initial),
        });

        let (tap_id, tap_uuid_str) = unsafe {
            let Some(tap_cls) = objc2::runtime::AnyClass::get(c"CATapDescription") else {
                return Err("Per-app volume requires macOS 14.2 or newer.".to_string());
            };
            let nums: Vec<Retained<NSNumber>> = sorted_ids
                .iter()
                .map(|&id| NSNumber::new_u32(id))
                .collect();
            let refs: Vec<&NSNumber> = nums.iter().map(|n| &**n).collect();
            let ns_ids = NSArray::from_slice(&refs);

            let alloc: *mut AnyObject = msg_send![tap_cls, alloc];
            let desc: *mut AnyObject = msg_send![alloc, initStereoMixdownOfProcesses: &*ns_ids];
            if desc.is_null() {
                return Err("Failed to initialize CATapDescription".to_string());
            }

            let uuid_cls = class!(NSUUID);
            let ns_uuid: *mut AnyObject = msg_send![uuid_cls, UUID];
            let uuid_nsstr: Retained<NSString> = msg_send![ns_uuid, UUIDString];
            let uuid_string = uuid_nsstr.to_string();

            let tap_name = NSString::from_str(&format!("NexaBar {app_name}"));
            let _: () = msg_send![desc, setUUID: ns_uuid];
            let _: () = msg_send![desc, setName: &*tap_name];
            let _: () = msg_send![desc, setPrivate: true];
            let _: () = msg_send![desc, setMuteBehavior: 2isize]; // CATapMutedWhenTapped

            let mut tap_id: AudioObjectID = K_AUDIO_OBJECT_UNKNOWN;
            let status = AudioHardwareCreateProcessTap(desc, &mut tap_id);
            let _: () = msg_send![desc, release];
            if status != 0 || tap_id == K_AUDIO_OBJECT_UNKNOWN {
                return Err(format!("AudioHardwareCreateProcessTap failed: {status}"));
            }
            (tap_id, uuid_string)
        };

        // Build aggregate device dictionary
        let aggregate_id = unsafe {
            let agg_name = NSString::from_str(&format!(
                "NexaBar-{}-{}",
                app_name,
                &uuid::Uuid::new_v4().to_string()[..8]
            ));
            let agg_uid = NSString::from_str(&format!("com.nexabar.tap.{}", uuid::Uuid::new_v4()));
            let out_uid_ns = NSString::from_str(&output_uid);
            let tap_uid_ns = NSString::from_str(&tap_uuid_str);

            let bool_true = NSNumber::new_bool(true);
            let bool_false = NSNumber::new_bool(false);

            let sub_dev_keys = [NSString::from_str("uid"), NSString::from_str("drift")];
            let sub_dev_vals: [&AnyObject; 2] = [
                (&*out_uid_ns as *const NSString as *const AnyObject).as_ref().unwrap(),
                (&*bool_false as *const NSNumber as *const AnyObject).as_ref().unwrap(),
            ];
            let sub_dev_key_refs: Vec<&NSString> = sub_dev_keys.iter().map(|s| &**s).collect();
            let sub_dev = NSDictionary::from_slices(&sub_dev_key_refs, &sub_dev_vals);
            let sub_dev_list = NSArray::from_slice(&[&*sub_dev]);

            let sub_tap = NSDictionary::from_slices(
                &[&*sub_dev_keys[0], &*sub_dev_keys[1]],
                &[
                    (&*tap_uid_ns as *const NSString as *const AnyObject).as_ref().unwrap(),
                    (&*bool_false as *const NSNumber as *const AnyObject).as_ref().unwrap(),
                ],
            );
            let tap_list = NSArray::from_slice(&[&*sub_tap]);

            let keys = [
                NSString::from_str("name"),
                NSString::from_str("uid"),
                NSString::from_str("master"),
                NSString::from_str("clock"),
                NSString::from_str("private"),
                NSString::from_str("stacked"),
                NSString::from_str("tapautostart"),
                NSString::from_str("subdevices"),
                NSString::from_str("taps"),
            ];
            let key_refs: Vec<&NSString> = keys.iter().map(|s| &**s).collect();
            let vals: [&AnyObject; 9] = [
                (&*agg_name as *const NSString as *const AnyObject).as_ref().unwrap(),
                (&*agg_uid as *const NSString as *const AnyObject).as_ref().unwrap(),
                (&*out_uid_ns as *const NSString as *const AnyObject).as_ref().unwrap(),
                (&*out_uid_ns as *const NSString as *const AnyObject).as_ref().unwrap(),
                (&*bool_true as *const NSNumber as *const AnyObject).as_ref().unwrap(),
                (&*bool_false as *const NSNumber as *const AnyObject).as_ref().unwrap(),
                (&*bool_true as *const NSNumber as *const AnyObject).as_ref().unwrap(),
                (&*sub_dev_list as *const _ as *const AnyObject).as_ref().unwrap(),
                (&*tap_list as *const _ as *const AnyObject).as_ref().unwrap(),
            ];
            let agg_desc = NSDictionary::from_slices(&key_refs, &vals);

            let mut agg_id: AudioObjectID = K_AUDIO_OBJECT_UNKNOWN;
            let status = AudioHardwareCreateAggregateDevice(
                &*agg_desc as *const _ as *const c_void,
                &mut agg_id,
            );
            if status != 0 || agg_id == K_AUDIO_OBJECT_UNKNOWN {
                AudioHardwareDestroyProcessTap(tap_id);
                return Err(format!("AudioHardwareCreateAggregateDevice failed: {status}"));
            }
            agg_id
        };

        // Wait up to 1s for aggregate output stream to become ready
        let ready = {
            let addr = AudioObjectPropertyAddress {
                m_selector: K_AUDIO_DEVICE_PROPERTY_STREAM_CONFIGURATION,
                m_scope: K_AUDIO_DEVICE_PROPERTY_SCOPE_OUTPUT,
                m_element: K_AUDIO_OBJECT_PROPERTY_ELEMENT_MAIN,
            };
            let mut ok = false;
            for _ in 0..50 {
                let mut sz = 0u32;
                if unsafe { AudioObjectGetPropertyDataSize(aggregate_id, &addr, 0, null(), &mut sz) } == 0
                    && sz > 0
                {
                    ok = true;
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            ok
        };

        if !ready {
            unsafe {
                AudioHardwareDestroyAggregateDevice(aggregate_id);
                AudioHardwareDestroyProcessTap(tap_id);
            }
            return Err("Private aggregate device did not become ready".to_string());
        }

        let shared_ptr = Arc::as_ptr(&shared) as *mut c_void;
        let mut proc_id: AudioDeviceIOProcID = null_mut();
        let status = unsafe {
            AudioDeviceCreateIOProcID(aggregate_id, tap_io_proc, shared_ptr, &mut proc_id)
        };
        if status != 0 || proc_id.is_null() {
            unsafe {
                AudioHardwareDestroyAggregateDevice(aggregate_id);
                AudioHardwareDestroyProcessTap(tap_id);
            }
            return Err(format!("AudioDeviceCreateIOProcID failed: {status}"));
        }

        let start_status = unsafe { AudioDeviceStart(aggregate_id, proc_id) };
        if start_status != 0 {
            unsafe {
                AudioDeviceDestroyIOProcID(aggregate_id, proc_id);
                AudioHardwareDestroyAggregateDevice(aggregate_id);
                AudioHardwareDestroyProcessTap(tap_id);
            }
            return Err(format!("AudioDeviceStart failed: {start_status}"));
        }

        Ok(Self {
            process_object_ids: sorted_ids,
            output_uid,
            tap_id,
            aggregate_id,
            io_proc_id: proc_id,
            shared,
            stopped: false,
        })
    }

    fn set(&self, volume: f64, muted: bool) {
        let g = if muted { 0.0f32 } else { volume.clamp(0.0, 1.0) as f32 };
        self.shared.target_bits.store(g.to_bits(), Ordering::Relaxed);
    }

    fn stop(&mut self) {
        if self.stopped {
            return;
        }
        self.stopped = true;
        let agg = self.aggregate_id;
        let tap = self.tap_id;
        let proc_addr = self.io_proc_id as usize;
        let shared = Arc::clone(&self.shared);
        self.aggregate_id = K_AUDIO_OBJECT_UNKNOWN;
        self.tap_id = K_AUDIO_OBJECT_UNKNOWN;
        self.io_proc_id = null_mut();

        std::thread::spawn(move || {
            let proc_id = proc_addr as AudioDeviceIOProcID;
            unsafe {
                if agg != K_AUDIO_OBJECT_UNKNOWN && !proc_id.is_null() {
                    AudioDeviceStop(agg, proc_id);
                    AudioDeviceDestroyIOProcID(agg, proc_id);
                }
                if agg != K_AUDIO_OBJECT_UNKNOWN {
                    AudioHardwareDestroyAggregateDevice(agg);
                }
                if tap != K_AUDIO_OBJECT_UNKNOWN {
                    AudioHardwareDestroyProcessTap(tap);
                }
            }
            drop(shared);
        });
    }
}

impl Drop for TapSession {
    fn drop(&mut self) {
        self.stop();
    }
}

pub struct PerAppAudioEngine {
    sessions: Mutex<HashMap<String, TapSession>>,
}

impl PerAppAudioEngine {
    pub fn new() -> Self {
        Self {
            sessions: Mutex::new(HashMap::new()),
        }
    }

    /// Fast lock-only update if an active tap already exists; returns true if handled immediately.
    pub fn try_update_active(&self, key: &str, volume: f64, muted: bool) -> bool {
        if volume >= 0.999 && !muted {
            return false;
        }
        if let Ok(guard) = self.sessions.lock() {
            if let Some(existing) = guard.get(key) {
                existing.set(volume, muted);
                return true;
            }
        }
        false
    }

    pub fn apply(
        &self,
        key: &str,
        app_name: &str,
        process_object_ids: &[AudioObjectID],
        volume: f64,
        muted: bool,
    ) -> Result<(), String> {
        let mut sessions = self.sessions.lock().map_err(|_| "Lock poisoned".to_string())?;

        if process_object_ids.is_empty() || (volume >= 0.999 && !muted) {
            if let Some(mut s) = sessions.remove(key) {
                s.stop();
            }
            return Ok(());
        }

        if !has_audio_capture_permission() {
            if let Some(mut s) = sessions.remove(key) {
                s.stop();
            }
            return Err("Per-app audio needs Screen & System Audio Recording permission in System Settings → Privacy & Security.".to_string());
        }

        let default_id = default_output_device_id();
        let Some(output_uid) = read_cf_string_prop(default_id, K_AUDIO_DEVICE_PROPERTY_DEVICE_UID) else {
            return Err("No output audio device found".to_string());
        };

        let mut sorted = process_object_ids.to_vec();
        sorted.sort_unstable();
        if let Some(existing) = sessions.get(key) {
            if existing.process_object_ids == sorted && existing.output_uid == output_uid {
                existing.set(volume, muted);
                return Ok(());
            }
        }

        if let Some(mut old) = sessions.remove(key) {
            old.stop();
        }

        let session = TapSession::start(app_name, sorted, output_uid, volume, muted)?;
        sessions.insert(key.to_string(), session);
        Ok(())
    }

    pub fn synchronize(&self, apps: &[AppAudioItem]) {
        let map: HashMap<&str, &AppAudioItem> = apps.iter().map(|a| (a.bundle_id.as_str(), a)).collect();
        let active_keys: Vec<String> = {
            let Ok(guard) = self.sessions.lock() else { return };
            guard.keys().cloned().collect()
        };

        for key in active_keys {
            if let Some(app) = map.get(key.as_str()) {
                let _ = self.apply(&app.bundle_id, &app.name, &app.process_object_ids, app.volume, app.is_muted);
            } else if let Ok(mut guard) = self.sessions.lock() {
                if let Some(mut s) = guard.remove(&key) {
                    s.stop();
                }
            }
        }

        for app in apps {
            let active = self.sessions.lock().map(|g| g.contains_key(&app.bundle_id)).unwrap_or(false);
            if !active && (app.volume < 0.999 || app.is_muted) {
                let _ = self.apply(&app.bundle_id, &app.name, &app.process_object_ids, app.volume, app.is_muted);
            }
        }
    }

    pub fn stop_all(&self) {
        if let Ok(mut guard) = self.sessions.lock() {
            for (_, mut s) in guard.drain() {
                s.stop();
            }
        }
    }
}

pub fn save_app_volume(bundle_id: &str, volume: f64) {
    let mut map: HashMap<String, f64> = prefs::get_json_map("appVolumes");
    map.insert(bundle_id.to_string(), volume.clamp(0.0, 1.0));
    prefs::set_json_map("appVolumes", &map);
}

pub fn save_app_mute(bundle_id: &str, muted: bool) {
    let mut map: HashMap<String, bool> = prefs::get_json_map("appMutes");
    map.insert(bundle_id.to_string(), muted);
    prefs::set_json_map("appMutes", &map);
}

#[allow(dead_code)]
fn _cstr_unused(_: &CStr) {}
