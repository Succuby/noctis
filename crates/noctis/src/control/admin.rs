//! Changing Windows from the Control Panel's pages. What needs administrator
//! rights runs in a second, windowless Noctis that Windows asks the user about.

use super::wmi::{self, Arg, Wmi};
use super::{quick, sections, wifi};
use crate::win::{self, message, wide};
use serde::{Deserialize, Serialize};
use std::net::Ipv4Addr;
use std::os::windows::process::CommandExt;
use windows::Win32::Foundation::*;
use windows::Win32::NetworkManagement::NetManagement::*;
use windows::Win32::NetworkManagement::WindowsFirewall::*;
use windows::Win32::Storage::FileSystem::SetVolumeLabelW;
use windows::Win32::System::Com::*;
use windows::Win32::System::SystemInformation::{ComputerNamePhysicalDnsHostname, SetComputerNameExW};
use windows::Win32::System::TaskScheduler::*;
use windows::Win32::System::Time::*;
use windows::Win32::System::UpdateAgent::*;
use windows::Win32::System::Variant::VARIANT;
use windows::core::{BSTR, HSTRING, PCWSTR, PWSTR, w};
use winreg::{RegKey, enums::*};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Do {
    Adapter { path: String, on: bool },
    AutoAddress { path: String },
    Address { path: String, ip: String, mask: String, gateway: String },
    /// No servers: whatever the network says.
    Dns { path: String, servers: Vec<String> },
    WifiConnect(String),
    WifiJoin { name: String, auth: i32, password: String },
    WifiForget(String),
    WifiDisconnect,
    Device { path: String, on: bool },
    PrinterDefault(String),
    PrinterClear(String),
    PrinterTest(String),
    PrinterRemove(String),
    Label { drive: char, label: String },
    CheckDisk(String),
    Optimize(String),
    FindUpdates,
    InstallUpdates(Vec<String>),
    Firewall { profile: i32, on: bool },
    Scan,
    Definitions,
    Account { name: String, on: bool },
    Administrator { name: String, on: bool },
    FullName { name: String, full: String },
    TaskRun(String),
    TaskStop(String),
    TaskSwitch { path: String, on: bool },
    /// No value: delete it.
    Variable { everyone: bool, name: String, value: Option<String> },
    Permission { key: String, on: bool },
    PrivacySwitch { which: usize, on: bool },
    Feature { name: String, on: bool },
    PcName(String),
    TimeZone(String),
    SyncTime,
    Recovery,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Done {
    Ok,
    /// It counts after the next restart.
    Restart,
}
/// An error as Windows' number, so it survives the way back from the second Noctis.
#[derive(Clone, Debug)]
pub struct Fail {
    code: i32,
    text: String,
}
impl From<windows::core::Error> for Fail {
    fn from(e: windows::core::Error) -> Self {
        Self { code: e.code().0, text: message(&e) }
    }
}
impl From<std::io::Error> for Fail {
    fn from(e: std::io::Error) -> Self {
        Self { code: WIN32_ERROR(e.raw_os_error().unwrap_or(1) as u32).to_hresult().0, text: e.to_string() }
    }
}
impl From<&str> for Fail {
    fn from(t: &str) -> Self {
        Self { code: E_INVALIDARG.0, text: t.into() }
    }
}
type Res = Result<Done, Fail>;

/// A result number of a WMI method, marked as one.
const METHOD: i32 = 0x2004_0000;
fn code(c: i32) -> Fail {
    let text = if c & 0x7fff_0000 == METHOD && c > 0 {
        format!("Windows refused with number {}", c & 0xffff)
    } else {
        message(&windows::core::HRESULT(c).into())
    };
    Fail { code: c, text }
}
fn win32(e: u32) -> Res {
    if e == 0 { Ok(Done::Ok) } else { Err(code(WIN32_ERROR(e).to_hresult().0)) }
}
fn method(r: windows::core::Result<u32>) -> Res {
    match r? {
        0 => Ok(Done::Ok),
        1 => Ok(Done::Restart),
        // 91: the network classes' own number for "access denied".
        5 | 91 => Err(code(E_ACCESSDENIED.0)),
        n => Err(code(METHOD | (n as i32 & 0xffff))),
    }
}

impl Fail {
    fn denied(&self) -> bool {
        [
            E_ACCESSDENIED.0,
            0x8004_1003u32 as i32, // WMI: access denied
            0x8004_1062u32 as i32, // WMI: a privilege is missing
            0x8024_0044u32 as i32, // Windows Update: not for this user
            ERROR_ELEVATION_REQUIRED.to_hresult().0,
            ERROR_PRIVILEGE_NOT_HELD.to_hresult().0,
        ]
        .contains(&self.code)
    }
}

impl Do {
    /// Always needs rights; trying without only wastes time.
    fn needs_admin(&self) -> bool {
        matches!(self, Do::InstallUpdates(_) | Do::Feature { .. } | Do::SyncTime | Do::CheckDisk(_) | Do::Optimize(_) | Do::PcName(_))
    }
    /// A command line can be read by other programs: never put a password there.
    fn may_ask(&self) -> bool {
        !matches!(self, Do::WifiJoin { .. })
    }
    pub fn encode(&self) -> String {
        serde_json::to_vec(self).unwrap_or_default().iter().map(|b| format!("{b:02x}")).collect()
    }
    pub fn decode(s: &str) -> Option<Self> {
        let b: Option<Vec<u8>> = s.as_bytes().chunks(2).map(|c| u8::from_str_radix(std::str::from_utf8(c).ok()?, 16).ok()).collect();
        serde_json::from_slice(&b?).ok()
    }

    /// Does it, asking for administrator rights when they are needed. `None`:
    /// the user said no. Can take minutes; the thread must have COM.
    pub fn run(&self) -> Result<Option<Done>, String> {
        if !self.needs_admin() || win::is_elevated() {
            match self.here() {
                Err(e) if e.denied() && self.may_ask() && !win::is_elevated() => {}
                r => return r.map(Some).map_err(|e| e.text),
            }
        }
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        match win::run_and_wait("runas", &exe, &format!("--admin-do {}", self.encode()))? {
            None => Ok(None),
            Some(0) => Ok(Some(Done::Ok)),
            Some(3010) => Ok(Some(Done::Restart)),
            Some(c) => Err(code(c as i32).text),
        }
    }

    fn here(&self) -> Res {
        let cim = || Wmi::open(wmi::CIMV2);
        match self {
            Do::Adapter { path, on } | Do::Device { path, on } => method(cim()?.call(path, if *on { "Enable" } else { "Disable" }, &[])),
            Do::AutoAddress { path } => method(cim()?.call(path, "EnableDHCP", &[])),
            Do::Address { path, ip, mask, gateway } => {
                for (what, v) in [("address", ip), ("subnet mask", mask), ("gateway", gateway)] {
                    if v.parse::<Ipv4Addr>().is_err() && !(what == "gateway" && v.is_empty()) {
                        return Err(Fail::from(format!("\"{v}\" is not a valid {what}").as_str()));
                    }
                }
                let w = cim()?;
                let r = method(w.call(path, "EnableStatic", &[("IPAddress", Arg::Texts(std::slice::from_ref(ip))), ("SubnetMask", Arg::Texts(std::slice::from_ref(mask)))]))?;
                if gateway.is_empty() {
                    return Ok(r);
                }
                method(w.call(path, "SetGateways", &[("DefaultIPGateway", Arg::Texts(std::slice::from_ref(gateway)))]))
            }
            Do::Dns { path, servers } => {
                if let Some(bad) = servers.iter().find(|s| s.parse::<Ipv4Addr>().is_err()) {
                    return Err(Fail::from(format!("\"{bad}\" is not a valid server address").as_str()));
                }
                let args = [("DNSServerSearchOrder", Arg::Texts(servers))];
                method(cim()?.call(path, "SetDNSServerSearchOrder", if servers.is_empty() { &[] } else { &args }))
            }
            Do::WifiConnect(n) => win32(wifi::connect(n)),
            Do::WifiJoin { name, auth, password } => win32(wifi::join(name, *auth, password)?),
            Do::WifiForget(n) => win32(wifi::forget(n)),
            Do::WifiDisconnect => win32(wifi::disconnect()),
            Do::PrinterDefault(p) => method(cim()?.call(p, "SetDefaultPrinter", &[])),
            Do::PrinterClear(p) => method(cim()?.call(p, "CancelAllJobs", &[])),
            Do::PrinterTest(p) => method(cim()?.call(p, "PrintTestPage", &[])),
            Do::PrinterRemove(p) => Ok(cim()?.delete(p).map(|_| Done::Ok)?),
            Do::Label { drive, label } => {
                // SAFETY: strings outlive the call.
                unsafe { SetVolumeLabelW(&HSTRING::from(format!(r"{drive}:\")), &HSTRING::from(label)) }?;
                Ok(Done::Ok)
            }
            Do::CheckDisk(p) => method(Wmi::open(wmi::STORAGE)?.call(p, "Repair", &[("Scan", Arg::Bool(true))])),
            Do::Optimize(p) => method(Wmi::open(wmi::STORAGE)?.call(p, "Optimize", &[])),
            Do::FindUpdates => Ok(sections::find_updates().map(|_| Done::Ok)?),
            Do::InstallUpdates(ids) => install(ids),
            Do::Firewall { profile, on } => {
                // SAFETY: plain COM calls.
                unsafe {
                    let f: INetFwPolicy2 = CoCreateInstance(&NetFwPolicy2, None, CLSCTX_ALL)?;
                    f.put_FirewallEnabled(NET_FW_PROFILE_TYPE2(*profile), VARIANT_BOOL::from(*on))?;
                }
                Ok(Done::Ok)
            }
            // 1: a quick scan.
            Do::Scan => method(Wmi::open(wmi::DEFENDER)?.call("MSFT_MpScan", "Start", &[("ScanType", Arg::Byte(1))])),
            Do::Definitions => method(Wmi::open(wmi::DEFENDER)?.call("MSFT_MpSignature", "Update", &[])),
            Do::Account { name, on } => {
                let n = wide(name);
                let mut p = std::ptr::null_mut();
                // SAFETY: level 1 gives a USER_INFO_1; it is freed after reading.
                let flags = unsafe {
                    win32(NetUserGetInfo(None, PCWSTR(n.as_ptr()), 1, &mut p))?;
                    let f = (*(p as *const USER_INFO_1)).usri1_flags;
                    NetApiBufferFree(Some(p.cast()));
                    f
                };
                let new = USER_INFO_1008 {
                    usri1008_flags: if *on { USER_ACCOUNT_FLAGS(flags.0 & !UF_ACCOUNTDISABLE.0) } else { flags | UF_ACCOUNTDISABLE },
                };
                // SAFETY: level 1008 takes this struct.
                win32(unsafe { NetUserSetInfo(None, PCWSTR(n.as_ptr()), 1008, (&raw const new).cast(), None) })
            }
            Do::FullName { name, full } => {
                let (n, mut f) = (wide(name), wide(full));
                let new = USER_INFO_1011 { usri1011_full_name: PWSTR(f.as_mut_ptr()) };
                // SAFETY: level 1011 takes this struct.
                win32(unsafe { NetUserSetInfo(None, PCWSTR(n.as_ptr()), 1011, (&raw const new).cast(), None) })
            }
            Do::Administrator { name, on } => {
                let group = sections::administrators(&cim()?)?;
                let (g, mut n) = (wide(group), wide(name));
                let m = LOCALGROUP_MEMBERS_INFO_3 { lgrmi3_domainandname: PWSTR(n.as_mut_ptr()) };
                // SAFETY: level 3 takes this struct.
                win32(unsafe {
                    if *on {
                        NetLocalGroupAddMembers(None, PCWSTR(g.as_ptr()), 3, (&raw const m).cast(), 1)
                    } else {
                        NetLocalGroupDelMembers(None, PCWSTR(g.as_ptr()), 3, (&raw const m).cast(), 1)
                    }
                })
            }
            // SAFETY: plain COM calls.
            Do::TaskRun(p) => unsafe { Ok(task(p)?.Run(&VARIANT::default()).map(|_| Done::Ok)?) },
            Do::TaskStop(p) => unsafe { Ok(task(p)?.Stop(0).map(|_| Done::Ok)?) },
            Do::TaskSwitch { path, on } => unsafe { Ok(task(path)?.SetEnabled(VARIANT_BOOL::from(*on)).map(|_| Done::Ok)?) },
            Do::Variable { everyone, name, value } => {
                if name.is_empty() || name.contains('=') {
                    return Err("That is not a valid name".into());
                }
                let k = sections::variables(*everyone, KEY_READ | KEY_WRITE)?;
                match value {
                    None => k.delete_value(name)?,
                    Some(v) => {
                        // Values with %OTHER% in them only work as the expanding kind; one that was stays so.
                        let bytes: Vec<u8> = wide(v).iter().flat_map(|c| c.to_le_bytes()).collect();
                        let was = k.get_raw_value(name).is_ok_and(|r| r.vtype == REG_EXPAND_SZ);
                        let vtype = if was || v.contains('%') { REG_EXPAND_SZ } else { REG_SZ };
                        k.set_raw_value(name, &winreg::RegValue { bytes: bytes.into(), vtype })?;
                    }
                }
                quick::tell(w!("Environment"));
                Ok(Done::Ok)
            }
            Do::Permission { key, on } => {
                let k = RegKey::predef(HKEY_CURRENT_USER).open_subkey_with_flags(format!(r"{}\{key}", sections::CONSENT), KEY_WRITE)?;
                k.set_value("Value", &if *on { "Allow" } else { "Deny" })?;
                Ok(Done::Ok)
            }
            Do::PrivacySwitch { which, on } => {
                let s = sections::PRIVACY.get(*which).ok_or("There is no such switch")?;
                let (k, _) = RegKey::predef(HKEY_CURRENT_USER).create_subkey(s.1)?;
                k.set_value(s.2, &if *on { s.3 } else { s.4 })?;
                Ok(Done::Ok)
            }
            Do::Feature { name, on } => {
                if !name.chars().all(|c| c.is_alphanumeric() || "-_. ".contains(c)) {
                    return Err("That is not a Windows feature".into());
                }
                let mut c = system("dism.exe");
                c.args(["/online", "/norestart", "/quiet", if *on { "/enable-feature" } else { "/disable-feature" }]);
                c.arg(format!("/featurename:{name}"));
                if *on {
                    c.arg("/all");
                }
                exit(c)
            }
            Do::PcName(n) => {
                if n.is_empty() || n.len() > 15 || !n.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') || n.chars().all(|c| c.is_ascii_digit()) {
                    return Err("Use up to 15 letters, digits and hyphens, not only digits".into());
                }
                // SAFETY: the string outlives the call.
                unsafe { SetComputerNameExW(ComputerNamePhysicalDnsHostname, &HSTRING::from(n)) }?;
                Ok(Done::Restart)
            }
            Do::TimeZone(key) => {
                let z = sections::zones().into_iter().find(|z| win::from_wide(&z.TimeZoneKeyName) == *key).ok_or("Windows doesn't know this time zone")?;
                win::enable_privilege(w!("SeTimeZonePrivilege"));
                // SAFETY: the struct is live.
                unsafe { SetDynamicTimeZoneInformation(&z) }?;
                quick::tell(w!("intl"));
                Ok(Done::Ok)
            }
            Do::SyncTime => {
                // The service is often not running.
                let _ = system("net.exe").args(["start", "w32time"]).output();
                let mut c = system("w32tm.exe");
                c.args(["/resync", "/force"]);
                exit(c)
            }
            Do::Recovery => {
                let mut c = system("shutdown.exe");
                c.args(["/r", "/o", "/t", "0"]);
                exit(c)
            }
        }
    }
}

/// What the second Noctis does: one thing, and its result as the exit code.
pub fn helper(encoded: &str) -> i32 {
    let Some(what) = Do::decode(encoded).filter(|_| win::is_elevated()) else { return E_ACCESSDENIED.0 };
    win::keep_com();
    let _com = win::Com::new();
    match what.here() {
        Ok(Done::Ok) => 0,
        Ok(Done::Restart) => 3010,
        Err(e) => if e.code == 0 { E_FAIL.0 } else { e.code },
    }
}

/// A program of Windows itself, by its full path, without a console window.
fn system(exe: &str) -> std::process::Command {
    let mut c = std::process::Command::new(std::path::Path::new(&crate::target::expand("%WINDIR%")).join("System32").join(exe));
    c.creation_flags(0x0800_0000);
    c
}
fn exit(mut c: std::process::Command) -> Res {
    match c.output()?.status.code().unwrap_or(-1) {
        0 => Ok(Done::Ok),
        3010 => Ok(Done::Restart),
        // Either already an HRESULT or a plain Windows error.
        n if n < 0 => Err(code(n)),
        n => win32(n as u32),
    }
}
fn task(path: &str) -> windows::core::Result<IRegisteredTask> {
    // SAFETY: plain COM calls.
    unsafe { sections::scheduler()?.GetFolder(&BSTR::from(r"\"))?.GetTask(&BSTR::from(path)) }
}

fn install(ids: &[String]) -> Res {
    // SAFETY: plain COM calls.
    unsafe {
        let session: IUpdateSession = CoCreateInstance(&UpdateSession, None, CLSCTX_ALL)?;
        let found = session.CreateUpdateSearcher()?.Search(&BSTR::from(sections::WANTED))?.Updates()?;
        let chosen: IUpdateCollection = CoCreateInstance(&UpdateCollection, None, CLSCTX_ALL)?;
        for i in 0..found.Count()? {
            let u = found.get_Item(i)?;
            if ids.contains(&u.Identity()?.UpdateID()?.to_string()) {
                if !u.EulaAccepted()?.as_bool() {
                    u.AcceptEula()?;
                }
                chosen.Add(&u)?;
            }
        }
        if chosen.Count()? == 0 {
            return Ok(Done::Ok); // installed meanwhile
        }
        let d = session.CreateUpdateDownloader()?;
        d.SetUpdates(&chosen)?;
        d.Download()?;
        let i = session.CreateUpdateInstaller()?;
        i.SetUpdates(&chosen)?;
        let r = i.Install()?;
        match r.ResultCode()? {
            c if c == orcSucceeded && r.RebootRequired()?.as_bool() => Ok(Done::Restart),
            c if c == orcSucceeded => Ok(Done::Ok),
            _ => Err(code(r.HResult().ok().filter(|h| *h != 0).unwrap_or(E_FAIL.0))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn survives_the_command_line() {
        for d in [
            Do::Variable { everyone: true, name: "Pfad ä".into(), value: Some(r#"C:\a "b";%X%"#.into()) },
            Do::InstallUpdates(vec!["1".into(), "2".into()]),
            Do::Recovery,
        ] {
            let e = d.encode();
            assert!(e.bytes().all(|b| b.is_ascii_hexdigit()));
            assert_eq!(Do::decode(&e), Some(d));
        }
        assert_eq!(Do::decode("zz"), None);
        assert_eq!(Do::decode(""), None);
    }

    #[test]
    fn passwords_never_reach_a_command_line() {
        assert!(!Do::WifiJoin { name: "a".into(), auth: 7, password: "secret".into() }.may_ask());
    }

    #[test]
    fn bad_input_is_refused_before_anything_changes() {
        win::keep_com();
        let bad = |d: Do| d.here().unwrap_err().code == E_INVALIDARG.0;
        assert!(bad(Do::PcName("has space".into())) && bad(Do::PcName("123".into())) && bad(Do::PcName("sixteen-letters-x".into())));
        assert!(bad(Do::Address { path: "x".into(), ip: "300.1.1.1".into(), mask: "255.255.255.0".into(), gateway: "".into() }));
        assert!(bad(Do::Dns { path: "x".into(), servers: vec!["one".into()] }));
        assert!(bad(Do::Feature { name: "a /b".into(), on: true }));
        assert!(bad(Do::Variable { everyone: false, name: "a=b".into(), value: None }));
        assert!(bad(Do::TimeZone("Nowhere".into())));
    }

    #[test]
    fn refusals_ask_for_rights() {
        assert!(method(Ok(5)).unwrap_err().denied() && method(Ok(91)).unwrap_err().denied() && win32(5).unwrap_err().denied());
        assert!(!method(Ok(66)).unwrap_err().denied());
        assert_eq!(code(METHOD | 66).text, "Windows refused with number 66");
        assert_eq!(method(Ok(1)).unwrap(), Done::Restart);
    }
}
