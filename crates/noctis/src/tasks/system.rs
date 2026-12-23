//! Services, programs that start with Windows, network connections, sessions.

use super::procs::description;
use crate::win::{from_wide, message, wide};
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::path::PathBuf;
use windows::Win32::Foundation::*;
use windows::Win32::NetworkManagement::IpHelper::*;
use windows::Win32::System::RemoteDesktop::*;
use windows::Win32::System::Services::*;
use windows::core::{PCWSTR, PWSTR};
use winreg::RegKey;
use winreg::enums::*;

// ---- Services ----

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Service {
    pub name: String,
    pub title: String,
    pub about: String,
    pub pid: u32,
    pub state: u32,
    pub start: u32,
}
impl Service {
    pub fn state_name(&self) -> &'static str {
        ["", "Stopped", "Starting", "Stopping", "Running", "Continuing", "Pausing", "Paused"]
            .get(self.state as usize)
            .copied()
            .unwrap_or("")
    }
    pub fn start_name(&self) -> &'static str {
        match self.start {
            2 => "Automatic",
            3 => "Manual",
            4 => "Disabled",
            _ => "",
        }
    }
}

struct Sc(SC_HANDLE);
impl Drop for Sc {
    fn drop(&mut self) {
        // SAFETY: owned and unused afterwards.
        unsafe {
            let _ = CloseServiceHandle(self.0);
        }
    }
}
fn denied(e: windows::core::Error) -> String {
    if e.code() == E_ACCESSDENIED {
        "Access denied. Restart Noctis as administrator to change services".into()
    } else {
        message(&e)
    }
}

pub fn services() -> Vec<Service> {
    // SAFETY: buffers are as long as told, and strings lie inside them.
    unsafe {
        let Ok(m) = OpenSCManagerW(None, None, SC_MANAGER_ENUMERATE_SERVICE) else { return vec![] };
        let m = Sc(m);
        let mut resume = 0;
        let mut v: Vec<Service> = vec![];
        // Windows gives at most 256 KB at a time; `resume` says where to go on.
        loop {
            let (mut need, mut n) = (0, 0);
            let mut buf = vec![0u64; 32 * 1024];
            let bytes = std::slice::from_raw_parts_mut(buf.as_mut_ptr() as *mut u8, buf.len() * 8);
            let r = EnumServicesStatusExW(
                m.0, SC_ENUM_PROCESS_INFO, SERVICE_WIN32, SERVICE_STATE_ALL, Some(bytes),
                &mut need, &mut n, Some(&mut resume), None,
            );
            let list = std::slice::from_raw_parts(buf.as_ptr() as *const ENUM_SERVICE_STATUS_PROCESSW, n as usize);
            v.extend(list.iter().map(|s| {
                let mut out = Service {
                    name: s.lpServiceName.to_string().unwrap_or_default(),
                    title: s.lpDisplayName.to_string().unwrap_or_default(),
                    pid: s.ServiceStatusProcess.dwProcessId,
                    state: s.ServiceStatusProcess.dwCurrentState.0,
                    ..Default::default()
                };
                if let Ok(h) = OpenServiceW(m.0, PCWSTR(s.lpServiceName.0), SERVICE_QUERY_CONFIG) {
                    let h = Sc(h);
                    let mut b = [0u64; 1024];
                    let mut need = 0;
                    let q = b.as_mut_ptr() as *mut QUERY_SERVICE_CONFIGW;
                    if QueryServiceConfigW(h.0, Some(q), 8192, &mut need).is_ok() {
                        out.start = (*q).dwStartType.0;
                    }
                    let mut b = [0u64; 1024];
                    let raw = std::slice::from_raw_parts_mut(b.as_mut_ptr() as *mut u8, 8192);
                    if QueryServiceConfig2W(h.0, SERVICE_CONFIG_DESCRIPTION, Some(raw), &mut need).is_ok() {
                        let d = (*(b.as_ptr() as *const SERVICE_DESCRIPTIONW)).lpDescription;
                        if !d.is_null() {
                            out.about = d.to_string().unwrap_or_default();
                        }
                    }
                }
                out
            }));
            if r.is_ok() || n == 0 {
                break;
            }
        }
        v.sort_by_key(|s| s.title.to_lowercase());
        v
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ServiceDo {
    Start,
    Stop,
    Restart,
    StartType(u32),
}

/// Waits until the service got there. Not for the UI thread.
pub fn service(name: &str, what: ServiceDo) -> Result<(), String> {
    let w = wide(name);
    // SAFETY: handles are closed by `Sc`; the name outlives the calls.
    unsafe {
        let m = Sc(OpenSCManagerW(None, None, SC_MANAGER_CONNECT).map_err(denied)?);
        let open = |access| OpenServiceW(m.0, PCWSTR(w.as_ptr()), access).map(Sc).map_err(denied);
        if let ServiceDo::StartType(t) = what {
            let h = open(SERVICE_CHANGE_CONFIG)?;
            return ChangeServiceConfigW(
                h.0, ENUM_SERVICE_TYPE(SERVICE_NO_CHANGE), SERVICE_START_TYPE(t),
                SERVICE_ERROR(SERVICE_NO_CHANGE), None, None, None, None, None, None, None,
            )
            .map_err(denied);
        }
        let mut access = SERVICE_QUERY_STATUS;
        if what != ServiceDo::Start {
            access |= SERVICE_STOP;
        }
        if what != ServiceDo::Stop {
            access |= SERVICE_START;
        }
        let h = open(access)?;
        let wait = |goal: SERVICE_STATUS_CURRENT_STATE| {
            for _ in 0..60 {
                let mut s = SERVICE_STATUS::default();
                QueryServiceStatus(h.0, &mut s).map_err(denied)?;
                if s.dwCurrentState == goal {
                    return Ok(());
                }
                if goal == SERVICE_RUNNING && s.dwCurrentState == SERVICE_STOPPED {
                    return Err("The service stopped again right after starting".to_owned());
                }
                std::thread::sleep(std::time::Duration::from_millis(250));
            }
            Err("The service is taking long to respond".to_owned())
        };
        if matches!(what, ServiceDo::Stop | ServiceDo::Restart) {
            let mut s = SERVICE_STATUS::default();
            ControlService(h.0, SERVICE_CONTROL_STOP, &mut s).map_err(denied)?;
            wait(SERVICE_STOPPED)?;
        }
        if matches!(what, ServiceDo::Start | ServiceDo::Restart) {
            StartServiceW(h.0, None).map_err(denied)?;
            wait(SERVICE_RUNNING)?;
        }
    }
    Ok(())
}

// ---- Startup ----

#[derive(Clone, Debug, PartialEq)]
pub struct Startup {
    pub name: String,
    pub command: String,
    pub publisher: String,
    pub enabled: bool,
    pub all_users: bool,
    /// The `StartupApproved` key that switches it on and off.
    approved: String,
}

const CV: &str = r"Software\Microsoft\Windows\CurrentVersion";
const APPROVED: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved";

pub fn startup() -> Vec<Startup> {
    let mut out = vec![];
    let hive = |all| RegKey::predef(if all { HKEY_LOCAL_MACHINE } else { HKEY_CURRENT_USER });
    let enabled = |all, sub: &str, name: &str| {
        hive(all)
            .open_subkey(format!(r"{APPROVED}\{sub}"))
            .and_then(|k| k.get_raw_value(name))
            // An odd first byte means switched off.
            .map_or(true, |v| v.bytes.first().is_none_or(|b| b & 1 == 0))
    };
    let mut add = |name: String, command: String, all, sub: &str| {
        out.push(Startup {
            enabled: enabled(all, sub, &name),
            publisher: program(&command).and_then(|p| description(&p)).unwrap_or_default(),
            name,
            command,
            all_users: all,
            approved: format!(r"{APPROVED}\{sub}"),
        });
    };
    for (all, path, sub) in [
        (false, format!(r"{CV}\Run"), "Run"),
        (true, format!(r"{CV}\Run"), "Run"),
        (true, r"Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Run".to_owned(), "Run32"),
    ] {
        if let Ok(k) = hive(all).open_subkey(&path) {
            for name in k.enum_values().flatten().map(|v| v.0) {
                if let Ok(cmd) = k.get_value::<String, _>(&name) {
                    add(name, cmd, all, sub);
                }
            }
        }
    }
    use windows::Win32::UI::Shell::{FOLDERID_CommonStartup, FOLDERID_Startup};
    for (all, id) in [(false, &FOLDERID_Startup), (true, &FOLDERID_CommonStartup)] {
        let files = crate::win::known_folder(id).and_then(|d| std::fs::read_dir(d).ok());
        for f in files.into_iter().flatten().flatten() {
            let name = f.file_name().to_string_lossy().into_owned();
            if !name.eq_ignore_ascii_case("desktop.ini") {
                add(name, f.path().display().to_string(), all, "StartupFolder");
            }
        }
    }
    out.sort_by_key(|s| s.name.to_lowercase());
    out
}

/// The program a command line starts.
pub fn program(cmd: &str) -> Option<PathBuf> {
    let cmd = crate::target::expand(cmd.trim());
    if let Some(r) = cmd.strip_prefix('"') {
        return r.split('"').next().map(PathBuf::from);
    }
    // Unquoted paths may hold spaces: take the shortest start that is a file.
    cmd.match_indices(' ')
        .map(|(i, _)| &cmd[..i])
        .chain([cmd.as_str()])
        .map(PathBuf::from)
        .find(|p| p.is_file())
}

pub fn set_startup(s: &Startup, on: bool) -> Result<(), String> {
    let hive = RegKey::predef(if s.all_users { HKEY_LOCAL_MACHINE } else { HKEY_CURRENT_USER });
    let mut bytes = vec![if on { 2u8 } else { 3 }, 0, 0, 0];
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| (d.as_nanos() / 100) as u64 + 116_444_736_000_000_000);
    bytes.extend(if on { 0u64 } else { now }.to_le_bytes());
    let v = winreg::RegValue { bytes: bytes.into(), vtype: REG_BINARY };
    hive.create_subkey(&s.approved).and_then(|(k, _)| k.set_raw_value(&s.name, &v)).map_err(|e| {
        if e.kind() == std::io::ErrorKind::PermissionDenied {
            "This starts for all users. Restart Noctis as administrator to change it".into()
        } else {
            e.to_string()
        }
    })
}

// ---- Network connections ----

#[derive(Clone, Debug, PartialEq)]
pub struct Conn {
    pub pid: u32,
    pub tcp: bool,
    pub local: String,
    pub remote: String,
    pub state: &'static str,
}

const TCP_STATES: [&str; 13] = [
    "", "Closed", "Listening", "SYN sent", "SYN received", "Established", "FIN wait 1",
    "FIN wait 2", "Close wait", "Closing", "Last ACK", "Time wait", "Delete TCB",
];

pub fn connections() -> Vec<Conn> {
    let table = |tcp: bool, v6: bool| -> Vec<u32> {
        let mut n = 0u32;
        let mut buf: Vec<u32> = vec![];
        for _ in 0..5 {
            let p = (!buf.is_empty()).then_some(buf.as_mut_ptr().cast());
            let af = if v6 { 23 } else { 2 };
            // SAFETY: `n` is never more than the buffer's size when it is passed.
            let r = unsafe {
                if tcp {
                    GetExtendedTcpTable(p, &mut n, false, af, TCP_TABLE_OWNER_PID_ALL, 0)
                } else {
                    GetExtendedUdpTable(p, &mut n, false, af, UDP_TABLE_OWNER_PID, 0)
                }
            };
            if r == 0 && !buf.is_empty() {
                return buf;
            }
            n += 4096;
            buf = vec![0; n as usize / 4];
            n = (buf.len() * 4) as u32;
        }
        vec![0]
    };
    let port = |v: u32| u16::from_be(v as u16);
    let v4 = |v: u32| IpAddr::V4(Ipv4Addr::from(u32::from_be(v)));
    let v6 = |w: &[u32]| {
        let b: Vec<u8> = w.iter().flat_map(|x| x.to_ne_bytes()).collect();
        IpAddr::V6(Ipv6Addr::from(<[u8; 16]>::try_from(b).expect("four words")))
    };
    let show = |ip: IpAddr, p: u16| std::net::SocketAddr::new(ip, p).to_string();
    let far = |ip: IpAddr, p: u16| if p == 0 && ip.is_unspecified() { String::new() } else { show(ip, p) };
    let mut out = vec![];
    // Each table is a count, then rows of 32-bit words.
    let rows = |t: &[u32], w: usize| -> Vec<Vec<u32>> {
        t[1..].chunks_exact(w).take(t[0] as usize).map(<[u32]>::to_vec).collect()
    };
    let state = |s: u32| TCP_STATES.get(s as usize).copied().unwrap_or("");
    for r in rows(&table(true, false), 6) {
        out.push(Conn { pid: r[5], tcp: true, local: show(v4(r[1]), port(r[2])), remote: far(v4(r[3]), port(r[4])), state: state(r[0]) });
    }
    for r in rows(&table(true, true), 14) {
        out.push(Conn { pid: r[13], tcp: true, local: show(v6(&r[0..4]), port(r[5])), remote: far(v6(&r[6..10]), port(r[11])), state: state(r[12]) });
    }
    for r in rows(&table(false, false), 3) {
        out.push(Conn { pid: r[2], tcp: false, local: show(v4(r[0]), port(r[1])), remote: String::new(), state: "" });
    }
    for r in rows(&table(false, true), 7) {
        out.push(Conn { pid: r[6], tcp: false, local: show(v6(&r[0..4]), port(r[5])), remote: String::new(), state: "" });
    }
    out
}

// ---- Signed-in users ----

#[derive(Clone, Debug, PartialEq)]
pub struct Session {
    pub id: u32,
    pub user: String,
    pub active: bool,
    pub me: bool,
}

pub fn sessions() -> Vec<Session> {
    let mut out = vec![];
    let mut mine = 0;
    // SAFETY: what Windows allocates is freed once, after copying.
    unsafe {
        let _ = ProcessIdToSessionId(std::process::id(), &mut mine);
        let (mut p, mut n) = (std::ptr::null_mut(), 0);
        if WTSEnumerateSessionsW(None, 0, 1, &mut p, &mut n).is_err() {
            return out;
        }
        for s in std::slice::from_raw_parts(p, n as usize) {
            let (mut name, mut len) = (PWSTR::null(), 0);
            if WTSQuerySessionInformationW(None, s.SessionId, WTSUserName, &mut name, &mut len).is_ok() {
                let user = from_wide(std::slice::from_raw_parts(name.0, len as usize / 2));
                WTSFreeMemory(name.0.cast());
                if !user.is_empty() {
                    out.push(Session { id: s.SessionId, user, active: s.State == WTSActive, me: s.SessionId == mine });
                }
            }
        }
        WTSFreeMemory(p.cast());
    }
    out
}
pub fn end_session(id: u32, sign_out: bool) -> Result<(), String> {
    // SAFETY: plain values.
    unsafe {
        if sign_out { WTSLogoffSession(None, id, false) } else { WTSDisconnectSession(None, id, false) }
    }
    .map_err(|e| message(&e))
}

pub fn by_pid(s: &[Service]) -> HashMap<u32, Vec<String>> {
    let mut m: HashMap<u32, Vec<String>> = HashMap::new();
    for x in s.iter().filter(|x| x.pid != 0) {
        m.entry(x.pid).or_default().push(x.title.clone());
    }
    m
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn lists_services() {
        let s = services();
        let rpc = s.iter().find(|s| s.name.eq_ignore_ascii_case("RpcSs")).unwrap();
        assert_eq!((rpc.state_name(), rpc.start_name()), ("Running", "Automatic"));
        assert!(rpc.pid > 0 && !rpc.about.is_empty() && s.len() > 50);
    }
    #[test]
    fn finds_our_own_listener() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let l6 = std::net::TcpListener::bind("[::1]:0").unwrap();
        let u = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let c = connections();
        for (addr, tcp) in [(l.local_addr(), true), (l6.local_addr(), true), (u.local_addr(), false)] {
            let a = addr.unwrap().to_string();
            let x = c.iter().find(|c| c.local == a && c.tcp == tcp).unwrap_or_else(|| panic!("{a}"));
            assert_eq!(x.pid, std::process::id());
            assert_eq!(x.state, if tcp { "Listening" } else { "" });
        }
    }
    #[test]
    fn programs_in_command_lines() {
        assert_eq!(program(r#""C:\a b\c.exe" --x"#), Some(r"C:\a b\c.exe".into()));
        let w = std::env::var("WINDIR").unwrap();
        assert_eq!(program(r"%WINDIR%\explorer.exe /x"), Some(format!(r"{w}\explorer.exe").into()));
    }
    #[test]
    fn someone_is_signed_in() {
        assert!(sessions().iter().any(|s| s.me));
    }
    #[test]
    fn startup_switch_round_trip() {
        let base = format!(r"Software\NoctisTest-startup-{}", std::process::id());
        let s = Startup {
            name: "x".into(), command: String::new(), publisher: String::new(),
            enabled: true, all_users: false, approved: base.clone(),
        };
        let first = |b: &str| RegKey::predef(HKEY_CURRENT_USER).open_subkey(b).unwrap().get_raw_value("x").unwrap().bytes[0];
        set_startup(&s, false).unwrap();
        assert_eq!(first(&base), 3);
        set_startup(&s, true).unwrap();
        assert_eq!(first(&base), 2);
        RegKey::predef(HKEY_CURRENT_USER).delete_subkey_all(&base).unwrap();
    }
}
