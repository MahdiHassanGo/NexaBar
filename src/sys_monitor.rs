use std::ffi::{CStr, CString};
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use std::sync::Mutex;
use std::time::Instant;

#[derive(Clone, Debug, Default)]
pub struct SystemSnapshot {
    pub cpu_percent: f64,
    pub memory_percent: f64,
    pub memory_used_gb: f64,
    pub memory_total_gb: f64,
    pub disk_percent: f64,
    pub disk_used_gb: f64,
    pub disk_total_gb: f64,
    pub cpu_temperature: Option<f64>,
    pub download_bps: f64,
    pub upload_bps: f64,
}

// --- Mach & IOKit FFI ---

type KernReturn = libc::c_int;
type MachPort = libc::mach_port_t;
type IoObject = u32;
type IoConnect = u32;
type IoIterator = u32;

const KERN_SUCCESS: KernReturn = 0;
const PROCESSOR_CPU_LOAD_INFO: i32 = 2;
const HOST_VM_INFO64: i32 = 4;
const CPU_STATE_USER: usize = 0;
const CPU_STATE_SYSTEM: usize = 1;
const CPU_STATE_IDLE: usize = 2;
const CPU_STATE_NICE: usize = 3;
const CPU_STATE_MAX: usize = 4;

#[repr(C)]
#[derive(Default)]
struct VmStatistics64 {
    free_count: u32,
    active_count: u32,
    inactive_count: u32,
    wire_count: u32,
    zero_fill_count: u64,
    reactivations: u64,
    pageins: u64,
    pageouts: u64,
    faults: u64,
    cow_faults: u64,
    lookups: u64,
    hits: u64,
    purges: u64,
    purgeable_count: u32,
    speculative_count: u32,
    decompressions: u64,
    compressions: u64,
    swapins: u64,
    swapouts: u64,
    compressor_page_count: u32,
    throttled_count: u32,
    external_page_count: u32,
    internal_page_count: u32,
    total_uncompressed_pages_in_compressor: u64,
}

#[repr(C)]
struct IfData {
    ifi_type: u8,
    ifi_typelen: u8,
    ifi_physical: u8,
    ifi_addrlen: u8,
    ifi_hdrlen: u8,
    ifi_recvquota: u8,
    ifi_xmitquota: u8,
    ifi_unused1: u8,
    ifi_mtu: u32,
    ifi_metric: u32,
    ifi_baudrate: u32,
    ifi_ipackets: u32,
    ifi_ierrors: u32,
    ifi_opackets: u32,
    ifi_oerrors: u32,
    ifi_collisions: u32,
    ifi_ibytes: u32,
    ifi_obytes: u32,
    ifi_imcasts: u32,
    ifi_omcasts: u32,
    ifi_iqdrops: u32,
    ifi_noproto: u32,
    ifi_recvtiming: u32,
    ifi_xmittiming: u32,
    ifi_lastchange_sec: i32,
    ifi_lastchange_usec: i32,
    ifi_unused2: u32,
    ifi_hwassist: u32,
    ifi_reserved1: u32,
    ifi_reserved2: u32,
}

extern "C" {
    fn mach_host_self() -> MachPort;
    fn mach_task_self() -> MachPort;
    fn host_page_size(host: MachPort, page_size: *mut libc::vm_size_t) -> KernReturn;
    fn host_processor_info(
        host: MachPort,
        flavor: i32,
        out_processor_count: *mut u32,
        out_processor_info: *mut *mut i32,
        out_processor_info_cnt: *mut u32,
    ) -> KernReturn;
    fn host_statistics64(
        host_priv: MachPort,
        flavor: i32,
        host_info_out: *mut i32,
        host_info_out_cnt: *mut u32,
    ) -> KernReturn;
    fn vm_deallocate(target_task: MachPort, address: usize, size: usize) -> KernReturn;

    fn IOServiceMatching(name: *const libc::c_char) -> *mut libc::c_void;
    fn IOServiceGetMatchingServices(
        main_port: MachPort,
        matching: *mut libc::c_void,
        existing: *mut IoIterator,
    ) -> KernReturn;
    fn IOIteratorNext(iterator: IoIterator) -> IoObject;
    fn IOObjectRelease(object: IoObject) -> KernReturn;
    fn IOServiceOpen(
        service: IoObject,
        owning_task: MachPort,
        r#type: u32,
        connect: *mut IoConnect,
    ) -> KernReturn;
    fn IOServiceClose(connect: IoConnect) -> KernReturn;
    fn IOConnectCallStructMethod(
        connection: IoConnect,
        selector: u32,
        input_struct: *const libc::c_void,
        input_struct_cnt: usize,
        output_struct: *mut libc::c_void,
        output_struct_cnt: *mut usize,
    ) -> KernReturn;
}

// --- AppleSMC ---

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct SmcVersion {
    major: u8,
    minor: u8,
    build: u8,
    reserved: u8,
    release: u16,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct SmcPLimitData {
    version: u16,
    length: u16,
    cpu_p_limit: u32,
    gpu_p_limit: u32,
    mem_p_limit: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct SmcKeyData {
    key: u32,
    vers: SmcVersion,
    p_limit_data: SmcPLimitData,
    // Flattened so C ABI matches Swift/AppleSMC 80-byte stride without nested-struct tail padding
    key_info_data_size: u32,
    key_info_data_type: u32,
    key_info_data_attributes: u8,
    padding: u16,
    result: u8,
    status: u8,
    data8: u8,
    data32: u32,
    bytes: [u8; 32],
}

impl Default for SmcKeyData {
    fn default() -> Self {
        unsafe { zeroed() }
    }
}

fn fourcc_from_str(s: &str) -> u32 {
    let b = s.as_bytes();
    ((b[0] as u32) << 24) | ((b[1] as u32) << 16) | ((b[2] as u32) << 8) | (b[3] as u32)
}

fn fourcc_to_str(code: u32) -> [u8; 4] {
    [
        ((code >> 24) & 0xff) as u8,
        ((code >> 16) & 0xff) as u8,
        ((code >> 8) & 0xff) as u8,
        (code & 0xff) as u8,
    ]
}

struct SmcClient {
    conn: IoConnect,
}

impl SmcClient {
    fn open() -> Option<Self> {
        unsafe {
            let name = CString::new("AppleSMC").ok()?;
            let matching = IOServiceMatching(name.as_ptr());
            if matching.is_null() {
                return None;
            }
            let mut iter: IoIterator = 0;
            if IOServiceGetMatchingServices(0, matching, &mut iter) != KERN_SUCCESS {
                return None;
            }
            let dev = IOIteratorNext(iter);
            IOObjectRelease(iter);
            if dev == 0 {
                return None;
            }
            let mut conn: IoConnect = 0;
            let kr = IOServiceOpen(dev, mach_task_self(), 0, &mut conn);
            IOObjectRelease(dev);
            if kr == KERN_SUCCESS && conn != 0 {
                Some(Self { conn })
            } else {
                None
            }
        }
    }

    fn read_value(&self, key: &str) -> Option<f64> {
        if key.len() != 4 {
            return None;
        }
        let mut input = SmcKeyData::default();
        let mut output = SmcKeyData::default();
        input.key = fourcc_from_str(key);
        input.data8 = 9; // readKeyInfo

        let stride = size_of::<SmcKeyData>();
        let mut out_size = stride;
        let kr = unsafe {
            IOConnectCallStructMethod(
                self.conn,
                2,
                &input as *const _ as *const libc::c_void,
                stride,
                &mut output as *mut _ as *mut libc::c_void,
                &mut out_size,
            )
        };
        if kr != KERN_SUCCESS || output.key_info_data_size == 0 {
            return None;
        }

        let data_size = output.key_info_data_size;
        let data_type = fourcc_to_str(output.key_info_data_type);

        input.key_info_data_size = data_size;
        input.data8 = 5; // readBytes
        out_size = stride;
        let kr = unsafe {
            IOConnectCallStructMethod(
                self.conn,
                2,
                &input as *const _ as *const libc::c_void,
                stride,
                &mut output as *mut _ as *mut libc::c_void,
                &mut out_size,
            )
        };
        if kr != KERN_SUCCESS {
            return None;
        }

        let b = &output.bytes;
        match &data_type {
            b"ui8 " => Some(b[0] as f64),
            b"ui16" => Some((((b[0] as u16) << 8) | (b[1] as u16)) as f64),
            b"ui32" => Some(
                (((b[0] as u32) << 24)
                    | ((b[1] as u32) << 16)
                    | ((b[2] as u32) << 8)
                    | (b[3] as u32)) as f64,
            ),
            b"sp78" => {
                let raw = (((b[0] as u16) << 8) | (b[1] as u16)) as i16;
                Some(raw as f64 / 256.0)
            }
            b"flt " if data_size >= 4 => {
                let bits = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
                let val = f32::from_bits(bits) as f64;
                if val.is_finite() { Some(val) } else { None }
            }
            _ if data_size == 4 => {
                let bits = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
                let val = f32::from_bits(bits) as f64;
                if val.is_finite() { Some(val) } else { None }
            }
            _ => None,
        }
    }
}

impl Drop for SmcClient {
    fn drop(&mut self) {
        if self.conn != 0 {
            unsafe {
                IOServiceClose(self.conn);
            }
        }
    }
}

const TEMP_KEYS: &[&str] = &[
    "Tc0a", "Tc0b", "Tc0x", "Tc0z", "Tc1a", "Tc1b", "Tc1x", "Tc1z",
    "Tc2a", "Tc2b", "Tc2x", "Tc2z", "Tc3a", "Tc3b", "Tc3x", "Tc3z",
    "Tc4a", "Tc4b", "Tc4x", "Tc4z", "Tc5a", "Tc5b", "Tc5x", "Tc5z",
    "Te05", "Te06", "Te09", "Te0H", "Te0L", "Te0P", "Te0S", "Te0T",
    "Tf04", "Tf09", "Tf0A", "Tf0B", "Tf0D", "Tf0E", "Tf44", "Tf49",
    "Tf4A", "Tf4B", "Tf4D", "Tf4E", "Tp01", "Tp05", "Tp09", "Tp0D",
    "Tp0H", "Tp0L", "Tp0P", "Tp0T", "Tp0V", "Tp0Y", "Tp0b", "Tp0e",
    "TC0C", "TC1C", "TC2C", "TC3C", "TC4C", "TC5C", "TC6C", "TC7C",
    "TC8C", "TC9C", "TC0D", "TC0P", "TC0H",
];

// --- SystemMonitor ---

pub struct SystemMonitor {
    host_port: MachPort,
    page_size: u64,
    total_memory: u64,
    prev_cpu: Vec<i32>,
    prev_net_in: u64,
    prev_net_out: u64,
    prev_net_time: Option<Instant>,
    smc: Mutex<Option<SmcClient>>,
    active_temp_keys: Vec<&'static str>,
}

impl SystemMonitor {
    pub fn new() -> Self {
        let host_port = unsafe { mach_host_self() };
        let mut page_size_val: libc::vm_size_t = 4096;
        unsafe { host_page_size(host_port, &mut page_size_val) };
        let total_memory = Self::read_total_memory();
        let smc = SmcClient::open();
        let active_temp_keys = if let Some(ref client) = smc {
            TEMP_KEYS
                .iter()
                .copied()
                .filter(|k| matches!(client.read_value(k), Some(v) if v > 15.0 && v < 110.0))
                .collect()
        } else {
            Vec::new()
        };

        Self {
            host_port,
            page_size: page_size_val as u64,
            total_memory,
            prev_cpu: Vec::new(),
            prev_net_in: 0,
            prev_net_out: 0,
            prev_net_time: None,
            smc: Mutex::new(smc),
            active_temp_keys,
        }
    }

    fn read_total_memory() -> u64 {
        let mut mem: u64 = 0;
        let mut len = size_of::<u64>();
        let mut mib = [libc::CTL_HW, libc::HW_MEMSIZE];
        unsafe {
            libc::sysctl(
                mib.as_mut_ptr(),
                2,
                &mut mem as *mut u64 as *mut libc::c_void,
                &mut len,
                null_mut(),
                0,
            );
        }
        mem
    }

    pub fn snapshot(&mut self) -> SystemSnapshot {
        let cpu_percent = self.read_cpu_percent();
        let (memory_percent, memory_used_gb, memory_total_gb) = self.read_memory();
        let (disk_percent, disk_used_gb, disk_total_gb) = Self::read_disk();
        let (download_bps, upload_bps) = self.read_network();
        let cpu_temperature = self.read_temperature();

        SystemSnapshot {
            cpu_percent,
            memory_percent,
            memory_used_gb,
            memory_total_gb,
            disk_percent,
            disk_used_gb,
            disk_total_gb,
            cpu_temperature,
            download_bps,
            upload_bps,
        }
    }

    fn read_cpu_percent(&mut self) -> f64 {
        let mut cpu_count: u32 = 0;
        let mut cpu_info: *mut i32 = null_mut();
        let mut cpu_info_cnt: u32 = 0;
        let kr = unsafe {
            host_processor_info(
                self.host_port,
                PROCESSOR_CPU_LOAD_INFO,
                &mut cpu_count,
                &mut cpu_info,
                &mut cpu_info_cnt,
            )
        };
        if kr != KERN_SUCCESS || cpu_info.is_null() {
            return 0.0;
        }

        let current = unsafe { std::slice::from_raw_parts(cpu_info, cpu_info_cnt as usize).to_vec() };
        unsafe {
            vm_deallocate(
                mach_task_self(),
                cpu_info as usize,
                size_of::<i32>() * (cpu_info_cnt as usize),
            );
        }

        let mut pct = 0.0;
        if self.prev_cpu.len() == current.len() {
            let mut active: u64 = 0;
            let mut total: u64 = 0;
            for i in 0..(cpu_count as usize) {
                let off = CPU_STATE_MAX * i;
                let u = (current[off + CPU_STATE_USER] as u32).wrapping_sub(self.prev_cpu[off + CPU_STATE_USER] as u32) as u64;
                let s = (current[off + CPU_STATE_SYSTEM] as u32).wrapping_sub(self.prev_cpu[off + CPU_STATE_SYSTEM] as u32) as u64;
                let n = (current[off + CPU_STATE_NICE] as u32).wrapping_sub(self.prev_cpu[off + CPU_STATE_NICE] as u32) as u64;
                let d = (current[off + CPU_STATE_IDLE] as u32).wrapping_sub(self.prev_cpu[off + CPU_STATE_IDLE] as u32) as u64;
                active += u + s + n;
                total += u + s + n + d;
            }
            if total > 0 {
                pct = (active as f64 / total as f64) * 100.0;
            }
        }
        self.prev_cpu = current;
        pct.clamp(0.0, 100.0)
    }

    fn read_memory(&self) -> (f64, f64, f64) {
        let mut stats = VmStatistics64::default();
        let mut count = (size_of::<VmStatistics64>() / size_of::<i32>()) as u32;
        let kr = unsafe {
            host_statistics64(
                self.host_port,
                HOST_VM_INFO64,
                &mut stats as *mut VmStatistics64 as *mut i32,
                &mut count,
            )
        };
        if kr != KERN_SUCCESS {
            return (0.0, 0.0, 0.0);
        }
        let active = stats.active_count as u64 * self.page_size;
        let wired = stats.wire_count as u64 * self.page_size;
        let compressed = stats.compressor_page_count as u64 * self.page_size;
        let used = active + wired + compressed;
        let total = self.total_memory;
        let pct = if total > 0 {
            (used as f64 / total as f64) * 100.0
        } else {
            0.0
        };
        (
            pct.clamp(0.0, 100.0),
            used as f64 / 1_073_741_824.0,
            total as f64 / 1_073_741_824.0,
        )
    }

    fn read_disk() -> (f64, f64, f64) {
        let mut st: libc::statvfs = unsafe { zeroed() };
        let path = c"/";
        if unsafe { libc::statvfs(path.as_ptr(), &mut st) } != 0 {
            return (0.0, 0.0, 0.0);
        }
        let frsize = if st.f_frsize > 0 { st.f_frsize as u64 } else { st.f_bsize as u64 };
        let total = st.f_blocks as u64 * frsize;
        let avail = st.f_bavail as u64 * frsize;
        let used = total.saturating_sub(avail);
        let pct = if total > 0 {
            (used as f64 / total as f64) * 100.0
        } else {
            0.0
        };
        (
            pct.clamp(0.0, 100.0),
            used as f64 / 1_073_741_824.0,
            total as f64 / 1_073_741_824.0,
        )
    }

    fn read_network(&mut self) -> (f64, f64) {
        let mut addrs: *mut libc::ifaddrs = null_mut();
        if unsafe { libc::getifaddrs(&mut addrs) } != 0 || addrs.is_null() {
            return (0.0, 0.0);
        }
        let mut input: u64 = 0;
        let mut output: u64 = 0;
        let mut cur = addrs;
        unsafe {
            while !cur.is_null() {
                let ifa = &*cur;
                let flags = ifa.ifa_flags as i32;
                let usable = (flags & libc::IFF_UP) != 0
                    && (flags & libc::IFF_RUNNING) != 0
                    && (flags & libc::IFF_LOOPBACK) == 0;
                if usable && !ifa.ifa_addr.is_null() && (*ifa.ifa_addr).sa_family == libc::AF_LINK as u8 {
                    if !ifa.ifa_name.is_null() && !ifa.ifa_data.is_null() {
                        if let Ok(name) = CStr::from_ptr(ifa.ifa_name).to_str() {
                            if name.starts_with("en") {
                                let data = &*(ifa.ifa_data as *const IfData);
                                input += data.ifi_ibytes as u64;
                                output += data.ifi_obytes as u64;
                            }
                        }
                    }
                }
                cur = ifa.ifa_next;
            }
            libc::freeifaddrs(addrs);
        }

        let now = Instant::now();
        let (mut down, mut up) = (0.0, 0.0);
        if let Some(prev_t) = self.prev_net_time {
            let elapsed = now.duration_since(prev_t).as_secs_f64();
            if elapsed > 0.0 {
                let d_in = input.saturating_sub(self.prev_net_in);
                let d_out = output.saturating_sub(self.prev_net_out);
                down = d_in as f64 / elapsed;
                up = d_out as f64 / elapsed;
            }
        }
        self.prev_net_in = input;
        self.prev_net_out = output;
        self.prev_net_time = Some(now);
        let _ = null::<u8>();
        (down, up)
    }

    fn read_temperature(&self) -> Option<f64> {
        if self.active_temp_keys.is_empty() {
            return None;
        }
        let guard = self.smc.lock().ok()?;
        let client = guard.as_ref()?;
        let mut sum = 0.0;
        let mut count = 0usize;
        for &k in &self.active_temp_keys {
            if let Some(v) = client.read_value(k) {
                if v > 15.0 && v < 110.0 {
                    sum += v;
                    count += 1;
                }
            }
        }
        if count > 0 { Some(sum / count as f64) } else { None }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn smc_key_data_matches_kernel_abi_and_reads_temp() {
        assert_eq!(size_of::<SmcKeyData>(), 80);
        assert_eq!(std::mem::offset_of!(SmcKeyData, padding), 38);
        assert_eq!(std::mem::offset_of!(SmcKeyData, data8), 42);
        assert_eq!(std::mem::offset_of!(SmcKeyData, data32), 44);
        assert_eq!(std::mem::offset_of!(SmcKeyData, bytes), 48);

        let mut mon = SystemMonitor::new();
        let snap = mon.snapshot();
        assert!(snap.memory_total_gb > 0.0);
        assert!(snap.disk_total_gb > 0.0);
        assert!(snap.memory_percent >= 0.0 && snap.memory_percent <= 100.0);
        assert!(snap.disk_percent >= 0.0 && snap.disk_percent <= 100.0);
        let temp = snap.cpu_temperature.expect("AppleSMC CPU temperature should be readable");
        assert!(temp > 15.0 && temp < 110.0, "unexpected temp: {temp}");
    }
}
