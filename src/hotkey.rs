use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Mutex;

pub const HOTKEY_TOGGLE_CLIPBOARD: u32 = 1; // ⌘⇧V
pub const HOTKEY_CAPTURE_SELECTION: u32 = 2; // ⌥⌘4

const K_EVENT_CLASS_KEYBOARD: u32 = 0x6B657962; // 'keyb'
const K_EVENT_HOT_KEY_PRESSED: u32 = 5;
const K_EVENT_PARAM_DIRECT_OBJECT: u32 = 0x2D2D2D2D; // '----'
const TYPE_EVENT_HOT_KEY_ID: u32 = 0x686B6964; // 'hkid'

const CMD_KEY: u32 = 256;
const SHIFT_KEY: u32 = 512;
const OPTION_KEY: u32 = 2048;

const K_VK_ANSI_V: u32 = 9;
const K_VK_ANSI_4: u32 = 21;

#[repr(C)]
#[derive(Clone, Copy)]
struct EventHotKeyID {
    signature: u32,
    id: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct EventTypeSpec {
    event_class: u32,
    event_kind: u32,
}

type EventHandlerProc = extern "C" fn(
    in_handler_call_ref: *mut c_void,
    in_event: *mut c_void,
    in_user_data: *mut c_void,
) -> i32;

extern "C" {
    fn GetEventDispatcherTarget() -> *mut c_void;
    fn InstallEventHandler(
        in_target: *mut c_void,
        in_handler: EventHandlerProc,
        in_num_types: u32,
        in_list: *const EventTypeSpec,
        in_user_data: *mut c_void,
        out_ref: *mut *mut c_void,
    ) -> i32;
    fn RemoveEventHandler(in_handler_ref: *mut c_void) -> i32;
    fn RegisterEventHotKey(
        in_hot_key_code: u32,
        in_hot_key_modifiers: u32,
        in_hot_key_id: EventHotKeyID,
        in_target: *mut c_void,
        in_options: u32,
        out_ref: *mut *mut c_void,
    ) -> i32;
    fn UnregisterEventHotKey(in_hot_key: *mut c_void) -> i32;
    fn GetEventParameter(
        in_event: *mut c_void,
        in_name: u32,
        in_desired_type: u32,
        out_actual_type: *mut u32,
        in_buffer_size: u32,
        out_actual_size: *mut u32,
        out_data: *mut c_void,
    ) -> i32;
}

static PENDING_HOTKEY_ID: AtomicU32 = AtomicU32::new(0);

extern "C" fn hotkey_handler(
    _call_ref: *mut c_void,
    event: *mut c_void,
    _user_data: *mut c_void,
) -> i32 {
    if event.is_null() {
        return 0;
    }
    let mut hk = EventHotKeyID { signature: 0, id: 0 };
    let status = unsafe {
        GetEventParameter(
            event,
            K_EVENT_PARAM_DIRECT_OBJECT,
            TYPE_EVENT_HOT_KEY_ID,
            null_mut(),
            std::mem::size_of::<EventHotKeyID>() as u32,
            null_mut(),
            &mut hk as *mut _ as *mut c_void,
        )
    };
    if status == 0 {
        PENDING_HOTKEY_ID.store(hk.id, Ordering::SeqCst);
    }
    0
}

pub fn take_triggered_hotkey() -> Option<u32> {
    let id = PENDING_HOTKEY_ID.swap(0, Ordering::SeqCst);
    if id != 0 { Some(id) } else { None }
}

struct HotKeyHandle(*mut c_void);
unsafe impl Send for HotKeyHandle {}

pub struct HotKeyManager {
    hotkeys: Mutex<HashMap<u32, HotKeyHandle>>,
    handler_ref: Mutex<Option<HotKeyHandle>>,
}

impl HotKeyManager {
    pub fn new() -> Self {
        Self {
            hotkeys: Mutex::new(HashMap::new()),
            handler_ref: Mutex::new(None),
        }
    }

    pub fn register_clipboard_shortcut(&self) {
        self.register(HOTKEY_TOGGLE_CLIPBOARD, K_VK_ANSI_V, CMD_KEY | SHIFT_KEY);
    }

    pub fn register_capture_shortcut(&self) {
        self.register(HOTKEY_CAPTURE_SELECTION, K_VK_ANSI_4, CMD_KEY | OPTION_KEY);
    }

    pub fn unregister_capture_shortcut(&self) {
        self.unregister(HOTKEY_CAPTURE_SELECTION);
    }

    fn ensure_handler(&self) {
        let Ok(mut guard) = self.handler_ref.lock() else { return };
        if guard.is_some() {
            return;
        }
        let spec = EventTypeSpec {
            event_class: K_EVENT_CLASS_KEYBOARD,
            event_kind: K_EVENT_HOT_KEY_PRESSED,
        };
        let mut out_ref: *mut c_void = null_mut();
        unsafe {
            if InstallEventHandler(
                GetEventDispatcherTarget(),
                hotkey_handler,
                1,
                &spec,
                null_mut(),
                &mut out_ref,
            ) == 0
                && !out_ref.is_null()
            {
                *guard = Some(HotKeyHandle(out_ref));
            }
        }
    }

    fn register(&self, id: u32, key_code: u32, modifiers: u32) {
        self.ensure_handler();
        self.unregister(id);

        let hk_id = EventHotKeyID {
            signature: 0x4E584252, // 'NXBR'
            id,
        };
        let mut ref_out: *mut c_void = null_mut();
        unsafe {
            if RegisterEventHotKey(
                key_code,
                modifiers,
                hk_id,
                GetEventDispatcherTarget(),
                0,
                &mut ref_out,
            ) == 0
                && !ref_out.is_null()
            {
                if let Ok(mut map) = self.hotkeys.lock() {
                    map.insert(id, HotKeyHandle(ref_out));
                }
            }
        }
    }

    pub fn unregister(&self, id: u32) {
        if let Ok(mut map) = self.hotkeys.lock() {
            if let Some(h) = map.remove(&id) {
                unsafe { UnregisterEventHotKey(h.0) };
            }
        }
    }

    pub fn unregister_all(&self) {
        if let Ok(mut map) = self.hotkeys.lock() {
            for (_, h) in map.drain() {
                unsafe { UnregisterEventHotKey(h.0) };
            }
        }
        if let Ok(mut h) = self.handler_ref.lock() {
            if let Some(handle) = h.take() {
                unsafe { RemoveEventHandler(handle.0) };
            }
        }
    }
}

impl Drop for HotKeyManager {
    fn drop(&mut self) {
        self.unregister_all();
    }
}

#[allow(dead_code)]
fn _null_unused() {
    let _ = null::<c_void>();
}
