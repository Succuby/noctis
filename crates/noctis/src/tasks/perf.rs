//! CPU, memory, disks, network and GPU over the last minute.

use super::procs::query_system;
use crate::win::{from_wide, wide};
use std::collections::{HashMap, VecDeque};
use windows::Win32::System::Performance::*;
use windows::Win32::System::ProcessStatus::*;
use windows::Win32::System::SystemInformation::*;
use windows::core::PCWSTR;

pub const KEEP: usize = 60;
pub type History = VecDeque<f32>;
fn push(h: &mut History, v: f32) {
    if h.len() == KEEP {
        h.pop_front();
    }
    h.push_back(v);
}

#[derive(Clone, Default)]
pub struct Device {
    pub name: String,
    /// Percent for disks and the GPU, unused for adapters.
    pub busy: History,
    /// Bytes per second: read and write, or received and sent.
    pub a: History,
    pub b: History,
}

#[derive(Clone, Default)]
pub struct Perf {
    pub cpu: History,
    pub cores: Vec<History>,
    pub cpu_name: String,
    pub mhz: f32,
    pub base_mhz: u32,
    pub physical_cores: usize,
    pub processes: u32,
    pub threads: u32,
    pub handles: u32,
    pub uptime: u64,
    pub memory: History,
    pub total: u64,
    pub used: u64,
    pub commit: u64,
    pub commit_limit: u64,
    pub cached: u64,
    pub paged: u64,
    pub nonpaged: u64,
    pub disks: Vec<Device>,
    pub nets: Vec<Device>,
    pub gpus: Vec<Device>,
    /// The busiest of them.
    pub gpu: History,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CoreTimes {
    idle: i64,
    kernel: i64, // includes idle
    user: i64,
    _dpc: i64,
    _irq: i64,
    _irqs: u32,
}

struct Pdh {
    query: PDH_HQUERY,
    disk_busy: PDH_HCOUNTER,
    disk_read: PDH_HCOUNTER,
    disk_write: PDH_HCOUNTER,
    net_in: PDH_HCOUNTER,
    net_out: PDH_HCOUNTER,
    speed: PDH_HCOUNTER,
}

/// On its own, because it is measured all the time.
struct Gpu {
    query: PDH_HQUERY,
    busy: PDH_HCOUNTER,
    memory: PDH_HCOUNTER,
}

pub struct Sampler {
    pub perf: Perf,
    cores: Vec<CoreTimes>,
    pdh: Option<Pdh>,
    gpu: Option<Gpu>,
    pub gpu_by_pid: HashMap<u32, f32>,
}

impl Default for Sampler {
    fn default() -> Self {
        let k = winreg::RegKey::predef(winreg::enums::HKEY_LOCAL_MACHINE)
            .open_subkey(r"HARDWARE\DESCRIPTION\System\CentralProcessor\0");
        let mut perf = Perf { physical_cores: physical_cores(), ..Default::default() };
        if let Ok(k) = k {
            perf.cpu_name = k.get_value::<String, _>("ProcessorNameString").unwrap_or_default().trim().to_owned();
            perf.base_mhz = k.get_value("~MHz").unwrap_or(0);
        }
        Self { perf, cores: vec![], pdh: None, gpu: None, gpu_by_pid: HashMap::new() }
    }
}

fn physical_cores() -> usize {
    let mut n = 0u32;
    // SAFETY: the first call asks for the size, the second fills that much.
    unsafe {
        let _ = GetLogicalProcessorInformationEx(RelationProcessorCore, None, &mut n);
        let mut buf = vec![0u64; (n as usize).div_ceil(8)];
        let p = buf.as_mut_ptr() as *mut SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX;
        if GetLogicalProcessorInformationEx(RelationProcessorCore, Some(p), &mut n).is_err() {
            return 0;
        }
        let (mut at, mut count) = (0usize, 0);
        while at + 8 <= n as usize {
            let size = *((p as *const u8).add(at + 4) as *const u32) as usize;
            if size == 0 {
                break;
            }
            count += 1;
            at += size;
        }
        count
    }
}

impl Sampler {
    /// Cheap enough to run all the time: total CPU, memory and GPU.
    pub fn light(&mut self) {
        self.gpu();
        let p = &mut self.perf;
        if let Some(buf) = query_system(8) {
            let n = buf.len() * 8 / size_of::<CoreTimes>();
            // SAFETY: an array of plain numbers, as many as fit in the answer.
            let now = unsafe { std::slice::from_raw_parts(buf.as_ptr() as *const CoreTimes, n) };
            if self.cores.len() == n {
                p.cores.resize_with(n, Default::default);
                let (mut busy, mut all) = (0i64, 0i64);
                for (i, (a, b)) in self.cores.iter().zip(now).enumerate() {
                    let t = (b.kernel - a.kernel) + (b.user - a.user);
                    let u = (t - (b.idle - a.idle)).max(0);
                    busy += u;
                    all += t;
                    push(&mut p.cores[i], if t > 0 { u as f32 / t as f32 * 100.0 } else { 0.0 });
                }
                push(&mut p.cpu, if all > 0 { busy as f32 / all as f32 * 100.0 } else { 0.0 });
            }
            self.cores = now.to_vec();
        }
        let mut m = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
        // SAFETY: dwLength says how large the struct is.
        if unsafe { GlobalMemoryStatusEx(&mut m) }.is_ok() {
            p.total = m.ullTotalPhys;
            p.used = m.ullTotalPhys - m.ullAvailPhys;
            push(&mut p.memory, p.used as f32 / p.total.max(1) as f32 * 100.0);
        }
    }

    fn gpu(&mut self) {
        // SAFETY: out-pointers to live locals; the query lives as long as we do.
        unsafe {
            if self.gpu.is_none() {
                let mut query = PDH_HQUERY::default();
                if PdhOpenQueryW(None, 0, &mut query) != 0 {
                    return;
                }
                self.gpu = Some(Gpu {
                    query,
                    busy: counter(query, r"\GPU Engine(*)\Utilization Percentage"),
                    memory: counter(query, r"\GPU Adapter Memory(*)\Dedicated Usage"),
                });
            }
        }
        let Some(h) = &self.gpu else { return };
        // SAFETY: as above.
        unsafe { PdhCollectQueryData(h.query) };
        // "pid_1234_luid_0x0_0xABCD_phys_0_eng_0_engtype_3D": a GPU is as busy as
        // its busiest engine, and so is a process.
        let mut engines: HashMap<(String, String), f64> = HashMap::new();
        let mut per: HashMap<(u32, String, String), f64> = HashMap::new();
        for (name, v) in values(h.busy) {
            let Some((pid, rest)) = name.strip_prefix("pid_").and_then(|r| r.split_once("_luid_")) else { continue };
            let Some((luid, eng)) = rest.split_once("_phys_") else { continue };
            *engines.entry((luid.into(), eng.into())).or_default() += v;
            if let Ok(pid) = pid.parse() {
                *per.entry((pid, luid.into(), eng.into())).or_default() += v;
            }
        }
        self.gpu_by_pid.clear();
        for ((pid, ..), v) in per {
            let e = self.gpu_by_pid.entry(pid).or_default();
            *e = e.max(v.min(100.0) as f32);
        }
        let mut busy: HashMap<String, f64> = HashMap::new();
        for ((luid, _), v) in engines {
            let e = busy.entry(luid).or_default();
            *e = e.max(v);
        }
        let mem: Vec<(String, f64)> = values(h.memory)
            .into_iter()
            .filter_map(|(n, v)| Some((n.strip_prefix("luid_")?.split_once("_phys_")?.0.to_owned(), v)))
            // Adapters without an engine in use are software ones.
            .filter(|(n, _)| busy.contains_key(n))
            .collect();
                let p = &mut self.perf;
        join(&mut p.gpus, Some(busy.into_iter().collect()), mem, vec![]);
        if !p.gpus.is_empty() {
            let most = p.gpus.iter().filter_map(|g| g.busy.back()).fold(0.0f32, |a, b| a.max(*b));
            push(&mut p.gpu, most);
        }
    }

    /// Everything else, only while the task manager is on screen.
    pub fn full(&mut self) {
        let mut i = PERFORMANCE_INFORMATION::default();
        let size = size_of::<PERFORMANCE_INFORMATION>() as u32;
        // SAFETY: the size passed is the struct's.
        if unsafe { GetPerformanceInfo(&mut i, size) }.is_ok() {
            let p = &mut self.perf;
            let page = i.PageSize as u64;
            p.commit = i.CommitTotal as u64 * page;
            p.commit_limit = i.CommitLimit as u64 * page;
            p.cached = i.SystemCache as u64 * page;
            p.paged = i.KernelPaged as u64 * page;
            p.nonpaged = i.KernelNonpaged as u64 * page;
            (p.processes, p.threads, p.handles) = (i.ProcessCount, i.ThreadCount, i.HandleCount);
        }
        self.perf.uptime = unsafe { GetTickCount64() } / 1000;
        if self.pdh.is_none() {
            self.pdh = Pdh::new();
        }
        let Some(h) = &self.pdh else { return };
        // SAFETY: the query stays open as long as the sampler lives.
        unsafe { PdhCollectQueryData(h.query) };
        let p = &mut self.perf;
        if let Some((_, v)) = values(h.speed).into_iter().find(|v| v.0 == "_Total") {
            p.mhz = (p.base_mhz as f64 * v / 100.0) as f32;
        }
        let real = |v: Vec<(String, f64)>| v.into_iter().filter(|x| x.0 != "_Total").collect::<Vec<_>>();
        join(&mut p.disks, Some(real(values(h.disk_busy))), real(values(h.disk_read)), real(values(h.disk_write)));
        p.disks.sort_by(|a, b| a.name.cmp(&b.name));
        let nets = |v: Vec<(String, f64)>| {
            let skip = ["isatap", "teredo", "loopback", "6to4", "kernel debug", "wi-fi direct"];
            v.into_iter().filter(|x| !skip.iter().any(|s| x.0.to_lowercase().contains(s))).collect::<Vec<_>>()
        };
        join(&mut p.nets, None, nets(values(h.net_in)), nets(values(h.net_out)));
    }
}

impl Pdh {
    fn new() -> Option<Self> {
        // SAFETY: out-pointers to live locals; a failed counter stays null and
        // simply has no values.
        unsafe {
            let mut query = PDH_HQUERY::default();
            if PdhOpenQueryW(None, 0, &mut query) != 0 {
                return None;
            }
            let add = |path: &str| counter(query, path);
            let s = Self {
                query,
                disk_busy: add(r"\PhysicalDisk(*)\% Disk Time"),
                disk_read: add(r"\PhysicalDisk(*)\Disk Read Bytes/sec"),
                disk_write: add(r"\PhysicalDisk(*)\Disk Write Bytes/sec"),
                net_in: add(r"\Network Interface(*)\Bytes Received/sec"),
                net_out: add(r"\Network Interface(*)\Bytes Sent/sec"),
                speed: add(r"\Processor Information(*)\% Processor Performance"),
            };
            PdhCollectQueryData(query);
            Some(s)
        }
    }
}

fn counter(query: PDH_HQUERY, path: &str) -> PDH_HCOUNTER {
    let (w, mut c) = (wide(path), PDH_HCOUNTER::default());
    // SAFETY: live locals; a failed counter stays null and simply has no values.
    unsafe { PdhAddEnglishCounterW(query, PCWSTR(w.as_ptr()), 0, &mut c) };
    c
}

/// Adds a sample to each device and drops those that are gone.
fn join(list: &mut Vec<Device>, busy: Option<Vec<(String, f64)>>, a: Vec<(String, f64)>, b: Vec<(String, f64)>) {
    list.retain(|d| a.iter().any(|x| x.0 == d.name));
    let b: HashMap<_, _> = b.into_iter().collect();
    let busy: HashMap<_, _> = busy.unwrap_or_default().into_iter().collect();
    for (name, v) in a {
        let at = list.iter().position(|d| d.name == name).unwrap_or_else(|| {
            list.push(Device { name: name.clone(), ..Default::default() });
            list.len() - 1
        });
        let d = &mut list[at];
        push(&mut d.a, v as f32);
        push(&mut d.b, b.get(&name).copied().unwrap_or(0.0) as f32);
        push(&mut d.busy, busy.get(&name).copied().unwrap_or(0.0).min(100.0) as f32);
    }
}

fn values(c: PDH_HCOUNTER) -> Vec<(String, f64)> {
    let (mut size, mut n) = (0u32, 0u32);
    // SAFETY: the first call asks for the size; the names lie in the same buffer.
    unsafe {
        // 0x8000: values over 100% as they are.
        let fmt = PDH_FMT(PDH_FMT_DOUBLE.0 | 0x8000);
        if PdhGetFormattedCounterArrayW(c, fmt, &mut size, &mut n, None) != PDH_MORE_DATA {
            return vec![];
        }
        let mut buf = vec![0u64; (size as usize).div_ceil(8) + 1];
        let p = buf.as_mut_ptr() as *mut PDH_FMT_COUNTERVALUE_ITEM_W;
        if PdhGetFormattedCounterArrayW(c, fmt, &mut size, &mut n, Some(p)) != 0 {
            return vec![];
        }
        std::slice::from_raw_parts(p, n as usize)
            .iter()
            .filter(|i| i.FmtValue.CStatus <= 1)
            .map(|i| (i.szName.to_string().unwrap_or_default(), i.FmtValue.Anonymous.doubleValue))
            .collect()
    }
}

/// The graphics adapters' names, for the ones the counters only number.
pub fn gpu_names() -> Vec<String> {
    use windows::Win32::Graphics::Gdi::{DISPLAY_DEVICEW, EnumDisplayDevicesW};
    let mut out: Vec<String> = vec![];
    for i in 0..16 {
        let mut d = DISPLAY_DEVICEW { cb: size_of::<DISPLAY_DEVICEW>() as u32, ..Default::default() };
        // SAFETY: `cb` says how large the struct is.
        if !unsafe { EnumDisplayDevicesW(None, i, &mut d, 0) }.as_bool() {
            break;
        }
        let n = from_wide(&d.DeviceString);
        if !out.contains(&n) {
            out.push(n);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn measures_the_pc() {
        let mut s = Sampler::default();
        for _ in 0..3 {
            s.light();
            s.full();
            std::thread::sleep(std::time::Duration::from_millis(300));
        }
        let p = &s.perf;
        assert_eq!(p.cores.len(), std::thread::available_parallelism().unwrap().get());
        assert!(p.cpu.iter().all(|v| (0.0..=100.0).contains(v)) && !p.cpu.is_empty());
        assert!(p.used > 0 && p.used < p.total);
        assert!(p.physical_cores > 0 && p.physical_cores <= p.cores.len());
        assert!(!p.disks.is_empty(), "no disks");
        assert!(p.processes > 10 && !p.cpu_name.is_empty());
        println!("{} disks, {:?} nets, {} gpus {:?}", p.disks.len(), p.nets.iter().map(|n| &n.name).collect::<Vec<_>>(), p.gpus.len(), gpu_names());
    }
}
