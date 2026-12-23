//! Every process, from one system call, and what can be done to them.

use crate::win::{Owned, from_wide, message, wide};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Instant;
use windows::Wdk::System::SystemInformation::{NtQuerySystemInformation, SYSTEM_INFORMATION_CLASS};
use windows::Wdk::System::Threading::{NtQueryInformationProcess, PROCESSINFOCLASS};
use windows::Win32::Foundation::*;
use windows::Win32::Security::*;
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, PWSTR, w};

#[derive(Clone, Debug, Default)]
pub struct Proc {
    pub pid: u32,
    pub parent: u32,
    pub name: String,
    /// "Google Chrome" for chrome.exe, when the program says so.
    pub title: String,
    pub path: Option<PathBuf>,
    pub user: String,
    /// Creation time: with the PID it names one process for good.
    pub born: i64,
    pub cpu: f32,
    pub memory: u64,
    pub disk: f64,
    pub gpu: f32,
    pub threads: u32,
    pub handles: u32,
    pub session: u32,
    pub window: Option<String>,
    pub hung: bool,
    pub suspended: bool,
}
impl Proc {
    pub fn id(&self) -> (u32, i64) {
        (self.pid, self.born)
    }
}

#[repr(C)]
struct RawProc {
    next: u32,
    threads: u32,
    private_ws: i64,
    _hard_faults: u32,
    _threads_peak: u32,
    _cycles: u64,
    create: i64,
    user: i64,
    kernel: i64,
    name: UNICODE_STRING,
    _priority: i32,
    pid: usize,
    parent: usize,
    handles: u32,
    session: u32,
    _key: usize,
    _peak_virtual: usize,
    _virtual: usize,
    _faults: u32,
    _peak_ws: usize,
    _ws: usize,
    _pools: [usize; 4],
    _pagefile: usize,
    _peak_pagefile: usize,
    _private: usize,
    _ops: [i64; 3],
    read: i64,
    write: i64,
    _other: i64,
}
#[repr(C)]
struct RawThread {
    _times: [i64; 3],
    _wait: u32,
    _start: usize,
    _ids: [usize; 2],
    _prio: [i32; 2],
    _switches: u32,
    state: u32,
    reason: u32,
}

/// Any of the system's variable-size answers, 8-byte aligned.
pub fn query_system(class: i32) -> Option<Vec<u64>> {
    let mut buf = vec![0u64; 64 * 1024];
    for _ in 0..8 {
        let mut need = 0;
        // SAFETY: the length passed is the buffer's real length.
        let r = unsafe {
            NtQuerySystemInformation(
                SYSTEM_INFORMATION_CLASS(class),
                buf.as_mut_ptr().cast(),
                (buf.len() * 8) as u32,
                &mut need,
            )
        };
        if r.is_ok() {
            buf.truncate((need as usize).div_ceil(8));
            return Some(buf);
        }
        if r != STATUS_INFO_LENGTH_MISMATCH {
            return None;
        }
        buf.resize((need as usize / 8 + 8 * 1024).max(buf.len() * 3 / 2), 0);
    }
    None
}

#[derive(Clone, Default)]
struct Facts {
    title: String,
    path: Option<PathBuf>,
    user: String,
}

#[derive(Default)]
pub struct Reader {
    last: HashMap<(u32, i64), (i64, i64)>,
    at: Option<Instant>,
    facts: HashMap<(u32, i64), Facts>,
}

impl Reader {
    pub fn read(&mut self, gpu: &HashMap<u32, f32>) -> Vec<Proc> {
        let Some(buf) = query_system(5) else { return vec![] };
        let now = Instant::now();
        let secs = self.at.replace(now).map_or(0.0, |t| (now - t).as_secs_f64());
        let cores = std::thread::available_parallelism().map_or(1, |n| n.get()) as f64;
        let mut windows = windows_by_pid();
        let (mut out, mut last) = (Vec::with_capacity(400), HashMap::new());
        let base = buf.as_ptr() as *const u8;
        let len = buf.len() * 8;
        let mut at = 0usize;
        while at + size_of::<RawProc>() <= len {
            // SAFETY: Windows filled the buffer with records chained by `next`;
            // each one read lies inside it.
            let p = unsafe { &*(base.add(at) as *const RawProc) };
            let id = (p.pid as u32, p.create);
            let name = if p.pid == 0 {
                "System Idle Process".to_owned()
            } else if p.name.Buffer.is_null() {
                format!("Process {}", p.pid)
            } else {
                // SAFETY: the name lies in the same buffer; its length is in bytes.
                String::from_utf16_lossy(unsafe {
                    std::slice::from_raw_parts(p.name.Buffer.0, p.name.Length as usize / 2)
                })
            };
            let (busy, io) = (p.user + p.kernel, p.read + p.write);
            let (cpu, disk) = match self.last.get(&id) {
                Some((b, i)) if secs > 0.05 => (
                    ((busy - b) as f64 / 1e7 / secs / cores * 100.0).clamp(0.0, 100.0) as f32,
                    ((io - i).max(0) as f64) / secs,
                ),
                _ => (0.0, 0.0),
            };
            last.insert(id, (busy, io));
            let first = at + size_of::<RawProc>();
            let suspended = p.threads > 0
                && p.pid > 4
                && first + p.threads as usize * size_of::<RawThread>() <= len
                && (0..p.threads as usize).all(|i| {
                    // SAFETY: checked against the buffer's end just above.
                    let t = unsafe {
                        &*(base.add(first + i * size_of::<RawThread>()) as *const RawThread)
                    };
                    t.state == 5 && t.reason == 5
                });
            if p.pid != 0 {
                let f = self.facts.entry(id).or_insert_with(|| facts(id.0, &name));
                let win = windows.remove(&id.0);
                out.push(Proc {
                    pid: id.0,
                    parent: p.parent as u32,
                    title: f.title.clone(),
                    path: f.path.clone(),
                    user: f.user.clone(),
                    name,
                    born: p.create,
                    cpu,
                    memory: p.private_ws.max(0) as u64,
                    disk,
                    gpu: gpu.get(&id.0).copied().unwrap_or(0.0),
                    threads: p.threads,
                    handles: p.handles,
                    session: p.session,
                    hung: win.as_ref().is_some_and(|w| w.1),
                    window: win.map(|w| w.0),
                    suspended,
                });
            }
            if p.next == 0 {
                break;
            }
            at += p.next as usize;
        }
        self.facts.retain(|k, _| last.contains_key(k));
        self.last = last;
        out
    }
}

fn open(pid: u32, access: PROCESS_ACCESS_RIGHTS) -> windows::core::Result<Owned> {
    // SAFETY: the handle is closed by `Owned`.
    unsafe { OpenProcess(access, false, pid) }.map(Owned)
}

fn facts(pid: u32, name: &str) -> Facts {
    let Ok(h) = open(pid, PROCESS_QUERY_LIMITED_INFORMATION) else {
        return Facts { title: name.into(), user: "SYSTEM".into(), path: None };
    };
    let mut buf = vec![0u16; 1024];
    let mut n = buf.len() as u32;
    // SAFETY: `n` is the buffer's length.
    let path = unsafe {
        QueryFullProcessImageNameW(h.0, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut n)
    }
    .ok()
    .map(|_| PathBuf::from(String::from_utf16_lossy(&buf[..n as usize])));
    let title = path.as_deref().and_then(description).unwrap_or_else(|| name.into());
    Facts { title, path, user: user_of(&h).unwrap_or_else(|| "SYSTEM".into()) }
}

fn user_of(process: &Owned) -> Option<String> {
    // SAFETY: the buffers are as long as the lengths say.
    unsafe {
        let mut t = HANDLE::default();
        OpenProcessToken(process.0, TOKEN_QUERY, &mut t).ok()?;
        let t = Owned(t);
        let mut buf = [0u64; 32];
        let mut n = 0;
        GetTokenInformation(t.0, TokenUser, Some(buf.as_mut_ptr().cast()), 256, &mut n).ok()?;
        let sid = (*(buf.as_ptr() as *const TOKEN_USER)).User.Sid;
        let (mut name, mut domain) = ([0u16; 256], [0u16; 256]);
        let (mut a, mut b, mut kind) = (256, 256, SID_NAME_USE::default());
        LookupAccountSidW(
            None,
            sid,
            Some(PWSTR(name.as_mut_ptr())),
            &mut a,
            Some(PWSTR(domain.as_mut_ptr())),
            &mut b,
            &mut kind,
        )
        .ok()?;
        Some(from_wide(&name))
    }
}

/// FileDescription from a program's version information.
pub fn description(path: &Path) -> Option<String> {
    let p = wide(path);
    let p = PCWSTR(p.as_ptr());
    // SAFETY: the block outlives every pointer into it that is read here.
    unsafe {
        let n = GetFileVersionInfoSizeW(p, None);
        if n == 0 {
            return None;
        }
        let mut data = vec![0u8; n as usize];
        GetFileVersionInfoW(p, None, n, data.as_mut_ptr().cast()).ok()?;
        let (mut out, mut len) = (std::ptr::null_mut(), 0);
        let block = data.as_ptr().cast();
        if !VerQueryValueW(block, w!("\\VarFileInfo\\Translation"), &mut out, &mut len).as_bool()
            || len < 4
        {
            return None;
        }
        let (lang, page) = (*(out as *const u16), *(out as *const u16).add(1));
        let key = wide(format!("\\StringFileInfo\\{lang:04x}{page:04x}\\FileDescription"));
        if !VerQueryValueW(block, PCWSTR(key.as_ptr()), &mut out, &mut len).as_bool() || len == 0 {
            return None;
        }
        let s = from_wide(std::slice::from_raw_parts(out as *const u16, len as usize));
        let s = s.trim().to_owned();
        (!s.is_empty()).then_some(s)
    }
}

/// Main windows: the title and whether the program stopped answering.
fn windows_by_pid() -> HashMap<u32, (String, bool)> {
    unsafe extern "system" fn each(h: HWND, out: LPARAM) -> windows::core::BOOL {
        use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
        // SAFETY: `out` is the map passed below, on this same thread.
        unsafe {
            let map = &mut *(out.0 as *mut HashMap<u32, (String, bool)>);
            let tool = GetWindowLongW(h, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW.0 != 0;
            let owned = GetWindow(h, GW_OWNER).is_ok_and(|o| !o.is_invalid());
            if IsWindowVisible(h).as_bool() && !tool && !owned {
                let mut cloaked = 0u32;
                let _ = DwmGetWindowAttribute(h, DWMWA_CLOAKED, (&mut cloaked as *mut u32).cast(), 4);
                let mut t = [0u16; 256];
                let n = GetWindowTextW(h, &mut t);
                if n > 0 && cloaked == 0 {
                    let mut pid = 0;
                    GetWindowThreadProcessId(h, Some(&mut pid));
                    map.entry(pid)
                        .or_insert_with(|| (from_wide(&t), IsHungAppWindow(h).as_bool()));
                }
            }
        }
        true.into()
    }
    let mut map = HashMap::new();
    // SAFETY: the callback only runs during this call.
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&mut map as *mut _ as isize));
    }
    map
}

// ---- Actions. Each checks that the PID still means the same process. ----

fn open_same(id: (u32, i64), access: PROCESS_ACCESS_RIGHTS) -> Result<Owned, String> {
    let h = open(id.0, access | PROCESS_QUERY_LIMITED_INFORMATION).map_err(|e| {
        if e.code() == E_ACCESSDENIED {
            "Access denied. Restart Noctis as administrator to do this".to_owned()
        } else {
            "The process has already ended".to_owned()
        }
    })?;
    let (mut c, mut x, mut k, mut u) = Default::default();
    // SAFETY: four live locals.
    unsafe { GetProcessTimes(h.0, &mut c, &mut x, &mut k, &mut u) }.map_err(|e| message(&e))?;
    let born = (c.dwHighDateTime as i64) << 32 | c.dwLowDateTime as i64;
    if born != id.1 {
        return Err("The process has already ended".into());
    }
    Ok(h)
}

fn info(h: &Owned, class: i32) -> Option<u32> {
    let (mut v, mut n) = (0u32, 0);
    // SAFETY: the classes used here answer with 4 bytes.
    unsafe {
        NtQueryInformationProcess(h.0, PROCESSINFOCLASS(class), (&mut v as *mut u32).cast(), 4, &mut n)
    }
    .is_ok()
    .then_some(v)
}

/// Ending one of these stops Windows with a blue screen.
pub fn is_critical(id: (u32, i64)) -> bool {
    id.0 <= 4 || open_same(id, PROCESS_QUERY_LIMITED_INFORMATION).is_ok_and(|h| info(&h, 29) == Some(1))
}

pub fn end(id: (u32, i64)) -> Result<(), String> {
    if is_critical(id) {
        return Err("Windows needs this process; ending it would crash the PC".into());
    }
    let h = open_same(id, PROCESS_TERMINATE)?;
    // SAFETY: a valid handle with the right to do this.
    unsafe { TerminateProcess(h.0, 1) }.map_err(|e| message(&e))
}

/// The process and everything it started, children first.
pub fn tree(id: (u32, i64), all: &[Proc]) -> Vec<(u32, i64)> {
    let mut out = vec![id];
    let mut i = 0;
    while i < out.len() {
        let p = out[i];
        // A child is younger than its parent; otherwise the PID was reused.
        for c in all.iter().filter(|c| c.parent == p.0 && c.born >= p.1 && c.pid != p.0) {
            if !out.contains(&c.id()) {
                out.push(c.id());
            }
        }
        i += 1;
    }
    out.reverse();
    out
}

windows_core::link!("ntdll.dll" "system" fn NtSuspendProcess(h: HANDLE) -> NTSTATUS);
windows_core::link!("ntdll.dll" "system" fn NtResumeProcess(h: HANDLE) -> NTSTATUS);

pub fn suspend(id: (u32, i64), on: bool) -> Result<(), String> {
    if on && (is_critical(id) || id.0 == std::process::id()) {
        return Err("This process can't be paused".into());
    }
    let h = open_same(id, PROCESS_SUSPEND_RESUME)?;
    // SAFETY: a valid handle with the right to do this.
    let r = unsafe { if on { NtSuspendProcess(h.0) } else { NtResumeProcess(h.0) } };
    r.ok().map_err(|e| message(&e))
}

pub const PRIORITIES: [(&str, PROCESS_CREATION_FLAGS); 6] = [
    ("Realtime", REALTIME_PRIORITY_CLASS),
    ("High", HIGH_PRIORITY_CLASS),
    ("Above normal", ABOVE_NORMAL_PRIORITY_CLASS),
    ("Normal", NORMAL_PRIORITY_CLASS),
    ("Below normal", BELOW_NORMAL_PRIORITY_CLASS),
    ("Low", IDLE_PRIORITY_CLASS),
];
pub fn set_priority(id: (u32, i64), p: PROCESS_CREATION_FLAGS) -> Result<(), String> {
    let h = open_same(id, PROCESS_SET_INFORMATION)?;
    // SAFETY: a valid handle with the right to do this.
    unsafe { SetPriorityClass(h.0, p) }.map_err(|e| message(&e))
}

/// Efficiency mode: low priority on the power-saving cores.
pub fn set_efficiency(id: (u32, i64), on: bool) -> Result<(), String> {
    let h = open_same(id, PROCESS_SET_INFORMATION)?;
    let s = PROCESS_POWER_THROTTLING_STATE {
        Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
        ControlMask: PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
        StateMask: if on { PROCESS_POWER_THROTTLING_EXECUTION_SPEED } else { 0 },
    };
    // SAFETY: the struct and its size match the information class.
    unsafe {
        SetProcessInformation(h.0, ProcessPowerThrottling, (&s as *const PROCESS_POWER_THROTTLING_STATE).cast(), size_of_val(&s) as u32)
            .and_then(|_| SetPriorityClass(h.0, if on { IDLE_PRIORITY_CLASS } else { NORMAL_PRIORITY_CLASS }))
    }
    .map_err(|e| message(&e))
}

/// (cores it may use, cores there are)
pub fn affinity(id: (u32, i64)) -> Result<(usize, usize), String> {
    let h = open_same(id, PROCESS_QUERY_LIMITED_INFORMATION)?;
    let (mut p, mut s) = (0, 0);
    // SAFETY: two live locals.
    unsafe { GetProcessAffinityMask(h.0, &mut p, &mut s) }.map_err(|e| message(&e))?;
    Ok((p, s))
}
pub fn set_affinity(id: (u32, i64), mask: usize) -> Result<(), String> {
    let h = open_same(id, PROCESS_SET_INFORMATION)?;
    // SAFETY: a valid handle with the right to do this.
    unsafe { SetProcessAffinityMask(h.0, mask) }.map_err(|e| message(&e))
}

pub fn command_line(id: (u32, i64)) -> Option<String> {
    let h = open_same(id, PROCESS_QUERY_LIMITED_INFORMATION).ok()?;
    let mut buf = vec![0u64; 8 * 1024];
    let mut n = 0;
    // SAFETY: answers with a UNICODE_STRING whose text follows it in the buffer.
    unsafe {
        NtQueryInformationProcess(h.0, PROCESSINFOCLASS(60), buf.as_mut_ptr().cast(), (buf.len() * 8) as u32, &mut n)
            .ok()
            .ok()?;
        let s = &*(buf.as_ptr() as *const UNICODE_STRING);
        (!s.Buffer.is_null()).then(|| {
            String::from_utf16_lossy(std::slice::from_raw_parts(s.Buffer.0, s.Length as usize / 2))
        })
    }
}

/// Lets an elevated Noctis reach other accounts' processes, as Task Manager does.
pub fn enable_debug_privilege() {
    // SAFETY: the token is closed by `Owned`; the struct is fully set.
    unsafe {
        let mut t = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY, &mut t).is_err() {
            return;
        }
        let t = Owned(t);
        let mut p = TOKEN_PRIVILEGES { PrivilegeCount: 1, ..Default::default() };
        p.Privileges[0].Attributes = SE_PRIVILEGE_ENABLED;
        if LookupPrivilegeValueW(None, w!("SeDebugPrivilege"), &mut p.Privileges[0].Luid).is_ok() {
            let _ = AdjustTokenPrivileges(t.0, false, Some(&p), 0, None, None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::windows::process::CommandExt;

    fn helper() -> std::process::Child {
        // Our own child, idle for a while, without a window.
        std::process::Command::new("ping")
            .args(["-n", "30", "127.0.0.1"])
            .stdout(std::process::Stdio::null())
            .creation_flags(0x0800_0000)
            .spawn()
            .unwrap()
    }
    fn find(r: &mut Reader, pid: u32) -> Option<Proc> {
        r.read(&HashMap::new()).into_iter().find(|p| p.pid == pid)
    }

    #[test]
    fn sees_itself() {
        let p = find(&mut Reader::default(), std::process::id()).unwrap();
        assert!(p.name.to_lowercase().starts_with("noctis"));
        assert!(p.memory > 100_000 && p.threads > 0);
        assert_eq!(p.path.unwrap().file_name(), std::env::current_exe().unwrap().file_name());
        assert_eq!(p.user.to_lowercase(), std::env::var("USERNAME").unwrap().to_lowercase());
        assert!(command_line((p.pid, p.born)).is_some_and(|c| c.to_lowercase().contains("noctis")));
    }

    #[test]
    fn suspend_resume_and_end() {
        let mut c = helper();
        let mut r = Reader::default();
        let p = find(&mut r, c.id()).unwrap();
        suspend(p.id(), true).unwrap();
        assert!(find(&mut r, c.id()).unwrap().suspended);
        suspend(p.id(), false).unwrap();
        assert!(!find(&mut r, c.id()).unwrap().suspended);
        set_priority(p.id(), BELOW_NORMAL_PRIORITY_CLASS).unwrap();
        set_affinity(p.id(), 1).unwrap();
        assert_eq!(affinity(p.id()).unwrap().0, 1);
        end(p.id()).unwrap();
        assert!(!c.wait().unwrap().success());
    }

    #[test]
    fn never_touches_a_reused_pid_or_a_critical_process() {
        let mut c = helper();
        assert!(end((c.id(), 12345)).is_err(), "another start time is another process");
        assert!(c.try_wait().unwrap().is_none());
        c.kill().unwrap();
        c.wait().unwrap();
        assert!(end((4, 0)).is_err());
        assert!(is_critical((4, 0)));
    }

    #[test]
    fn trees_skip_reused_parents() {
        let p = |pid, parent, born| Proc { pid, parent, born, ..Default::default() };
        let all = [p(10, 1, 100), p(11, 10, 200), p(12, 11, 300), p(13, 10, 50)];
        assert_eq!(tree((10, 100), &all), [(12, 300), (11, 200), (10, 100)]);
    }
}
