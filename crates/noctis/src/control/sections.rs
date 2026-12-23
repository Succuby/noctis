//! What each page of the Control Panel shows, and what can be done there.

use super::admin::Do;
use super::wifi;
use super::wmi::{CIMV2, DEFENDER, STORAGE, Wmi, parts, yes};
use crate::win::{format_size, format_time, from_wide, message, wide};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use windows::Win32::Foundation::*;
use windows::Win32::NetworkManagement::NetManagement::*;
use windows::Win32::NetworkManagement::WindowsFirewall::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::EventLog::*;
use windows::Win32::System::TaskScheduler::*;
use windows::Win32::System::Time::*;
use windows::Win32::System::UpdateAgent::*;
use windows::Win32::System::Variant::VARIANT;
use windows::core::{BSTR, HSTRING, PCWSTR};
use winreg::{RegKey, enums::*};

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Section {
    Network,
    Wifi,
    Devices,
    Printers,
    Disks,
    Updates,
    Security,
    Privacy,
    Accounts,
    Tasks,
    Events,
    Variables,
    Features,
    System,
}
/// Page, icon, name, and words to find it by.
pub const SECTIONS: [(Section, char, &str, &str); 14] = [
    (Section::System, '\u{E770}', "System", "about pc computer name rename windows version activation license processor memory ram bios time zone clock date sync recovery"),
    (Section::Network, '\u{E968}', "Network", "internet ethernet adapter ip address dns server gateway dhcp connection lan cable"),
    (Section::Wifi, '\u{E701}', "Wi-Fi", "wireless wlan wi fi wifi password connect forget networks"),
    (Section::Devices, '\u{E772}', "Devices", "device manager hardware driver bluetooth usb camera keyboard mouse sound graphics disable enable"),
    (Section::Printers, '\u{E749}', "Printers", "print printer scanner default queue test page"),
    (Section::Disks, '\u{EDA2}', "Disks", "disk drive storage volume partition space free health ssd label optimize defragment check errors"),
    (Section::Updates, '\u{E895}', "Windows Update", "updates patch install check driver history"),
    (Section::Security, '\u{E83D}', "Security", "defender antivirus virus scan firewall malware definitions uac secure boot"),
    (Section::Privacy, '\u{E72E}', "Privacy", "permission camera webcam microphone location contacts advertising tracking apps access"),
    (Section::Accounts, '\u{E77B}', "Accounts", "users user account administrator admin rights login"),
    (Section::Tasks, '\u{E7C4}', "Scheduled tasks", "task scheduler schedule run automatic"),
    (Section::Events, '\u{E7BA}', "Events", "event viewer log errors crash problem history reliability"),
    (Section::Variables, '\u{E943}', "Environment", "environment variables path variable system"),
    (Section::Features, '\u{E74C}', "Windows features", "optional features turn on off hyper v sandbox wsl telnet framework"),
];

#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub enum Tone {
    #[default]
    None,
    Good,
    Warn,
    Bad,
}
#[derive(Clone)]
pub struct Field {
    pub label: &'static str,
    pub value: String,
    pub hidden: bool,
    /// Value and text; empty: type anything.
    pub choices: Vec<(String, String)>,
}
impl Field {
    fn new(label: &'static str, value: impl Into<String>) -> Self {
        Self { label, value: value.into(), hidden: false, choices: vec![] }
    }
}
type Make = Arc<dyn Fn(&[String]) -> Do + Send + Sync>;
/// Something that can be done, with what has to be asked first.
#[derive(Clone)]
pub struct Action {
    pub label: &'static str,
    pub ask: String,
    pub fields: Vec<Field>,
    pub make: Make,
}
fn act(label: &'static str, what: Do) -> Action {
    Action { label, ask: String::new(), fields: vec![], make: Arc::new(move |_| what.clone()) }
}
fn ask(label: &'static str, question: impl Into<String>, what: Do) -> Action {
    Action { ask: question.into(), ..act(label, what) }
}
fn form(label: &'static str, text: impl Into<String>, fields: Vec<Field>, make: impl Fn(&[String]) -> Do + Send + Sync + 'static) -> Action {
    Action { label, ask: text.into(), fields, make: Arc::new(make) }
}

#[derive(Clone, Default)]
pub struct Row {
    /// Never the same for two lines of a page, and the same after reading it again.
    pub id: String,
    pub cells: Vec<String>,
    pub tone: Tone,
    pub actions: Vec<Action>,
}
#[derive(Clone, Default)]
pub struct Sheet {
    pub note: String,
    pub columns: Vec<&'static str>,
    pub rows: Vec<Row>,
    pub actions: Vec<Action>,
}
type Res = Result<Sheet, String>;
trait Say<T> {
    fn say(self) -> Result<T, String>;
}
impl<T> Say<T> for windows::core::Result<T> {
    fn say(self) -> Result<T, String> {
        self.map_err(|e| message(&e))
    }
}

/// Slow. The thread must have COM.
pub fn read(s: Section) -> Res {
    let mut sheet = match s {
        Section::Network => network(),
        Section::Wifi => networks(),
        Section::Devices => devices(),
        Section::Printers => printers(),
        Section::Disks => disks(),
        Section::Updates => updates(),
        Section::Security => security(),
        Section::Privacy => Ok(privacy()),
        Section::Accounts => accounts(),
        Section::Tasks => tasks(),
        Section::Events => events(),
        Section::Variables => Ok(environment()),
        Section::Features => features(),
        Section::System => system(),
    }?;
    name_rows(&mut sheet);
    Ok(sheet)
}
/// Gives lines without an id one made of what doesn't change by itself.
fn name_rows(sheet: &mut Sheet) {
    let fixed: Vec<bool> = sheet.columns.iter().map(|c| !["State", "Speed", "Signal", "Last run", "Next run", "Result", "Free", "Health", "Value"].contains(c)).collect();
    let mut seen: HashMap<String, usize> = HashMap::new();
    for r in &mut sheet.rows {
        if r.id.is_empty() {
            r.id = r.cells.iter().zip(&fixed).filter(|c| *c.1).map(|c| c.0.as_str()).collect::<Vec<_>>().join("\n");
        }
        let n = seen.entry(r.id.clone()).or_default();
        *n += 1;
        if *n > 1 {
            r.id.push_str(&format!("\n#{n}"));
        }
    }
}
fn on_off(on: bool) -> String {
    if on { "On" } else { "Off" }.into()
}

// ---- Network ----

fn network() -> Res {
    let w = Wmi::open(CIMV2).say()?;
    let all = w.query("Win32_NetworkAdapter WHERE PhysicalAdapter = TRUE", ["__PATH", "NetConnectionID", "Name", "NetConnectionStatus", "NetEnabled", "Speed", "InterfaceIndex", "ConfigManagerErrorCode"]).say()?;
    let config: HashMap<String, [String; 7]> = w
        .query("Win32_NetworkAdapterConfiguration", ["__PATH", "IPAddress", "IPSubnet", "DefaultIPGateway", "DNSServerSearchOrder", "DHCPEnabled", "InterfaceIndex"])
        .say()?.into_iter().map(|c| (c[6].clone(), c)).collect();
    let v4 = |s: &str| parts(s).filter(|a| a.contains('.')).collect::<Vec<_>>().join(", ");
    let rows = all.into_iter().filter(|a| !a[1].is_empty()).map(|a| {
        let off = a[7] == "22";
        let (state, tone) = match a[3].as_str() {
            _ if off => ("Turned off", Tone::None),
            "2" => ("Connected", Tone::Good),
            "1" => ("Connecting", Tone::Warn),
            "7" => ("No cable or network", Tone::None),
            _ => ("Not connected", Tone::None),
        };
        let speed: u64 = a[5].parse().unwrap_or(0);
        let none = Default::default();
        let c = config.get(&a[6]).unwrap_or(&none);
        let (ip, gateway, dns) = (v4(&c[1]), v4(&c[3]), v4(&c[4]));
        let mut actions = vec![if off {
            act("Turn on", Do::Adapter { path: a[0].clone(), on: true })
        } else {
            ask("Turn off", format!("{} stops working until you turn it on here again.", a[1]), Do::Adapter { path: a[0].clone(), on: false })
        }];
        if !c[0].is_empty() && !off {
            let (p, q) = (c[0].clone(), c[0].clone());
            let mask = parts(&c[2]).find(|m| m.contains('.')).unwrap_or("255.255.255.0").to_owned();
            actions.extend([
                form("DNS servers…", "One or more addresses, with commas between them. Empty: what the network says.", vec![Field::new("Servers", dns.clone())], move |f| Do::Dns {
                    path: p.clone(),
                    servers: f[0].split([',', ' ', ';']).filter(|s| !s.is_empty()).map(str::to_owned).collect(),
                }),
                form("Fixed address…", "A wrong address cuts this connection until you choose Automatic address.", vec![
                    Field::new("IP address", ip.split(',').next().unwrap_or("")), Field::new("Subnet mask", mask), Field::new("Gateway", gateway.split(',').next().unwrap_or("")),
                ], move |f| Do::Address { path: q.clone(), ip: f[0].trim().into(), mask: f[1].trim().into(), gateway: f[2].trim().into() }),
                ask("Automatic address", "The router gives this adapter its address.", Do::AutoAddress { path: c[0].clone() }),
            ]);
        }
        Row { id: String::new(),
            cells: vec![
                a[1].clone(), state.into(), if tone == Tone::Good && speed > 0 { format!("{} Mbit/s", speed / 1_000_000) } else { String::new() },
                ip, gateway, dns, if yes(&c[5]) { "Automatic" } else { "Fixed" }.into(), a[2].clone(),
            ],
            tone,
            actions,
        }
    });
    Ok(Sheet { columns: vec!["Connection", "State", "Speed", "IP address", "Gateway", "DNS servers", "Address", "Adapter"], rows: rows.collect(), ..Default::default() })
}

fn networks() -> Res {
    let all = wifi::list().map_err(|e| match e {
        5 => "Windows only shows networks to programs that may use your location. Allow \"Location\" on the Privacy page.".to_owned(),
        1062 => "The Wi-Fi service isn't running, or this PC has no Wi-Fi.".to_owned(),
        2150899714 => "Wi-Fi is turned off. Turn it on under Controls.".to_owned(),
        e => message(&WIN32_ERROR(e).to_hresult().into()),
    })?;
    let rows = all.into_iter().map(|n| {
        let mut actions = vec![];
        let name = n.name.clone();
        if n.connected {
            actions.push(ask("Disconnect", "This PC loses this connection.", Do::WifiDisconnect));
        } else if n.saved {
            actions.push(act("Connect", Do::WifiConnect(name.clone())));
        } else if n.secured {
            let auth = n.auth;
            let mut f = Field::new("Password", "");
            f.hidden = true;
            actions.push(form("Connect…", format!("Password of {name}"), vec![f], move |f| Do::WifiJoin { name: name.clone(), auth, password: f[0].clone() }));
        } else {
            actions.push(ask("Connect", "This network has no password: others nearby can read what isn't encrypted.", Do::WifiJoin { name, auth: 1, password: String::new() }));
        }
        if n.saved {
            actions.push(ask("Forget", format!("Windows forgets {} and its password.", n.name), Do::WifiForget(n.name.clone())));
        }
        Row { id: String::new(),
            cells: vec![
                n.name, if n.connected { "Connected" } else if n.saved { "Saved" } else { "" }.into(), format!("{}%", n.signal),
                match (n.secured, n.auth) { (false, _) => "Open", (_, 9) => "WPA3", (_, 7) => "WPA2", (_, 3 | 6 | 8 | 11) => "Work or school", _ => "Secured" }.into(),
            ],
            tone: if n.connected { Tone::Good } else { Tone::None },
            actions,
        }
    });
    Ok(Sheet { note: "Refresh looks for networks again.".into(), columns: vec!["Network", "State", "Signal", "Security"], rows: rows.collect(), ..Default::default() })
}

// ---- Devices ----

/// Turning these off can keep Windows from starting.
const VITAL: [&str; 10] = ["System", "Computer", "Processor", "DiskDrive", "Volume", "VolumeSnapshot", "HDC", "SCSIAdapter", "SoftwareDevice", "Firmware"];

fn devices() -> Res {
    let w = Wmi::open(CIMV2).say()?;
    let mut v = w.query("Win32_PnPEntity WHERE Present = TRUE", ["__PATH", "Name", "PNPClass", "Manufacturer", "ConfigManagerErrorCode"]).say()?;
    v.sort_by_cached_key(|d| (d[4] == "0", d[2].is_empty(), d[2].to_lowercase(), d[1].to_lowercase()));
    let rows = v.into_iter().map(|[path, name, class, maker, error]| {
        let id = path.clone();
        let (state, tone) = match error.as_str() {
            "0" => ("Working".to_owned(), Tone::Good),
            "22" => ("Turned off".to_owned(), Tone::None),
            "28" => ("No driver".to_owned(), Tone::Bad),
            "45" => ("Not connected".to_owned(), Tone::None),
            e => (format!("Problem (code {e})"), Tone::Bad),
        };
        let actions = if error == "22" {
            vec![act("Turn on", Do::Device { path, on: true })]
        } else if VITAL.contains(&class.as_str()) || class.is_empty() {
            vec![]
        } else {
            let more = match class.as_str() {
                "Keyboard" | "Mouse" | "HIDClass" | "USB" => " If you type or point with it, you may not be able to turn it on again.",
                "Display" | "Monitor" => " The picture may get worse or go away.",
                "Net" => " This PC may lose its network.",
                _ => "",
            };
            vec![ask("Turn off", format!("{name} stops working.{more}"), Do::Device { path, on: false })]
        };
        Row { id, cells: vec![if name.is_empty() { "Unknown device".into() } else { name }, class, state, maker], tone, actions }
    });
    Ok(Sheet { note: "Devices with problems come first. Those that Windows needs to run can't be turned off here.".into(), columns: vec!["Device", "Kind", "State", "Maker"], rows: rows.collect(), ..Default::default() })
}

fn printers() -> Res {
    let w = Wmi::open(CIMV2).say()?;
    let rows = w.query("Win32_Printer", ["__PATH", "Name", "Default", "PrinterStatus", "WorkOffline", "DriverName", "PortName"]).say()?.into_iter().map(|[path, name, default, status, offline, driver, port]| {
        let (state, tone) = match status.as_str() {
            _ if yes(&offline) => ("Offline", Tone::Warn),
            "3" => ("Ready", Tone::Good),
            "4" => ("Printing", Tone::Good),
            "5" => ("Warming up", Tone::Good),
            "7" => ("Offline", Tone::Warn),
            _ => ("Unknown", Tone::None),
        };
        let mut actions = vec![];
        if !yes(&default) {
            actions.push(act("Make default", Do::PrinterDefault(path.clone())));
        }
        actions.extend([
            ask("Clear queue", format!("Everything waiting for {name} is thrown away."), Do::PrinterClear(path.clone())),
            ask("Test page", format!("{name} prints one page."), Do::PrinterTest(path.clone())),
            ask("Remove", format!("{name} is removed from this PC. To use it again, it has to be added again."), Do::PrinterRemove(path)),
        ]);
        Row { id: String::new(), cells: vec![name, if yes(&default) { "Default" } else { "" }.into(), state.into(), driver, port], tone, actions }
    });
    Ok(Sheet { columns: vec!["Printer", "", "State", "Driver", "Port"], rows: rows.collect(), ..Default::default() })
}

fn disks() -> Res {
    let w = Wmi::open(STORAGE).say()?;
    let health = |h: &str| match h {
        "0" => ("Healthy", Tone::Good),
        "1" => ("Warning", Tone::Warn),
        "2" => ("Failing", Tone::Bad),
        _ => ("Unknown", Tone::None),
    };
    let size = |s: &str| format_size(s.parse().unwrap_or(0));
    let mut rows: Vec<Row> = w.query("MSFT_PhysicalDisk", ["FriendlyName", "MediaType", "HealthStatus", "Size"]).say()?.into_iter().map(|d| {
        let (state, tone) = health(&d[2]);
        let kind = match d[1].as_str() { "3" => "Hard disk", "4" => "SSD", _ => "Disk" };
        Row { id: String::new(), cells: vec![d[0].clone(), kind.into(), String::new(), size(&d[3]), String::new(), state.into()], tone, actions: vec![] }
    }).collect();
    let mut volumes: Vec<(char, Row)> = w.query("MSFT_Volume", ["__PATH", "DriveLetter", "FileSystemLabel", "FileSystem", "HealthStatus", "Size", "SizeRemaining", "DriveType"]).say()?.into_iter().filter_map(|v| {
        // A letter comes as a character or as its number.
        let c = v[1].parse::<u32>().ok().filter(|n| *n > 9).and_then(char::from_u32).or_else(|| v[1].chars().next())?;
        let (state, tone) = health(&v[4]);
        let mut actions = vec![];
        if v[7] == "3" || v[7] == "2" {
            actions = vec![
                form("Rename…", format!("The name of drive {c}:"), vec![Field::new("Name", v[2].clone())], move |f| Do::Label { drive: c, label: f[0].trim().into() }),
                ask("Check for errors", "Only looks; you can keep working. It can take a few minutes.", Do::CheckDisk(v[0].clone())),
                ask("Optimize", "Trims an SSD or defragments a hard disk. It can take a while.", Do::Optimize(v[0].clone())),
            ];
        }
        Some((c, Row { id: String::new(), cells: vec![format!("{c}:  {}", v[2]), "Drive".into(), v[3].clone(), size(&v[5]), size(&v[6]), state.into()], tone, actions }))
    }).collect();
    volumes.sort_by_key(|v| v.0);
    rows.extend(volumes.into_iter().map(|v| v.1));
    Ok(Sheet { columns: vec!["Name", "Kind", "Format", "Size", "Free", "Health"], rows, ..Default::default() })
}

// ---- Updates ----

pub const WANTED: &str = "IsInstalled=0 and IsHidden=0";
/// Title, id, size of what the last search found.
type Found = Vec<(String, String, u64)>;
static FOUND: Mutex<Option<Found>> = Mutex::new(None);

pub fn find_updates() -> windows::core::Result<()> {
    // SAFETY: plain COM calls.
    unsafe {
        let session: IUpdateSession = CoCreateInstance(&UpdateSession, None, CLSCTX_ALL)?;
        let all = session.CreateUpdateSearcher()?.Search(&BSTR::from(WANTED))?.Updates()?;
        let mut v = vec![];
        for i in 0..all.Count()? {
            let u = all.get_Item(i)?;
            let size = u.MaxDownloadSize().map_or(0, |d| d.Anonymous2.Lo64);
            v.push((u.Title()?.to_string(), u.Identity()?.UpdateID()?.to_string(), size));
        }
        *FOUND.lock().unwrap() = Some(v);
    }
    Ok(())
}
fn updates() -> Res {
    const TERMS: &str = " This also accepts the license terms that come with them. Some need a restart afterwards; Noctis doesn't restart by itself.";
    let found = FOUND.lock().unwrap().clone();
    let mut s = Sheet { columns: vec!["Update", "State", "Date", "Size"], ..Default::default() };
    s.actions.push(act("Check for updates", Do::FindUpdates));
    // SAFETY: plain COM calls.
    unsafe {
        let session: IUpdateSession = CoCreateInstance(&UpdateSession, None, CLSCTX_ALL).say()?;
        let searcher = session.CreateUpdateSearcher().say()?;
        let count = searcher.GetTotalHistoryCount().unwrap_or(0).min(60);
        let mut done = vec![];
        if count > 0 {
            let h = searcher.QueryHistory(0, count).say()?;
            for i in 0..h.Count().say()? {
                let e = h.get_Item(i).say()?;
                let title = e.Title().map(|t| t.to_string()).unwrap_or_default();
                if title.is_empty() {
                    continue;
                }
                let (state, tone) = match e.ResultCode() {
                    Ok(r) if r == orcSucceeded => ("Installed", Tone::Good),
                    Ok(r) if r == orcInProgress || r == orcNotStarted => ("In progress", Tone::Warn),
                    Ok(r) if r == orcSucceededWithErrors => ("Installed with errors", Tone::Warn),
                    _ => ("Failed", Tone::Bad),
                };
                done.push(Row { id: String::new(), cells: vec![title, state.into(), e.Date().map(utc_day_time).unwrap_or_default(), String::new()], tone, actions: vec![] });
            }
        }
        // What was found and is not in the history as installed since.
        if let Some(v) = &found {
            let open: Vec<_> = v.iter().collect();
            s.note = if open.is_empty() { "Windows is up to date.".into() } else { format!("{} updates are waiting.", open.len()) };
            if !open.is_empty() {
                let ids = open.iter().map(|u| u.1.clone()).collect();
                s.actions.insert(0, ask("Install all", format!("Downloads and installs {} updates in the background.{TERMS}", open.len()), Do::InstallUpdates(ids)));
            }
            s.rows.extend(open.into_iter().map(|(title, id, size)| Row { id: id.clone(),
                cells: vec![title.clone(), "Waiting".into(), String::new(), if *size > 0 { format!("up to {}", format_size(*size)) } else { String::new() }],
                tone: Tone::Warn,
                actions: vec![ask("Install", format!("Downloads and installs it in the background.{TERMS}"), Do::InstallUpdates(vec![id.clone()]))],
            }));
        } else {
            s.note = "Check for updates asks Microsoft's servers; it can take a minute.".into();
        }
        let info: windows::core::Result<ISystemInformation> = CoCreateInstance(&SystemInformation, None, CLSCTX_ALL);
        if info.and_then(|i| i.RebootRequired()).is_ok_and(|r| r.as_bool()) {
            s.note.push_str(" Restart to finish installing.");
        }
        s.rows.extend(done);
    }
    Ok(s)
}
/// After an installation the old search result is no longer true.
pub fn forget_updates() {
    *FOUND.lock().unwrap() = None;
}

/// A COM date in universal time.
fn utc_day_time(d: f64) -> String {
    // Days since 1899-12-30; Windows counts 100 ns steps since 1601.
    let ticks = (d + 109_205.0) * 864e9;
    if d < 1.0 || ticks < 0.0 { String::new() } else { format_time(ticks.round() as u64) }
}
/// A COM date that already is local time.
fn day_time(d: f64) -> String {
    let mut t = SYSTEMTIME::default();
    // SAFETY: writes to a live local.
    let ok = unsafe { windows::Win32::System::Variant::VariantTimeToSystemTime(d, &mut t) } != 0;
    // Tasks that never ran say 30 November 1999.
    if !ok || t.wYear < 2000 { String::new() } else { format!("{:04}-{:02}-{:02} {:02}:{:02}", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute) }
}

// ---- Security ----

fn security() -> Res {
    let mut rows = vec![];
    let mut actions = vec![];
    let mut add = |name: &str, state: String, tone, about: &str, actions| rows.push(Row { id: String::new(), cells: vec![name.into(), state, about.into()], tone, actions });
    if let Ok(products) = Wmi::open(r"ROOT\SecurityCenter2").and_then(|w| w.query("AntiVirusProduct", ["displayName", "productState"])) {
        for [name, state] in products {
            // The second byte says whether it is on, the lowest one whether it is current.
            let n: u32 = state.parse().unwrap_or(0);
            let (on, current) = (n >> 12 & 1 == 1, n & 0x10 == 0);
            let text = match (on, current) { (true, true) => "On", (true, false) => "On, out of date", _ => "Off" };
            add(&name, text.into(), if on && current { Tone::Good } else if on { Tone::Warn } else { Tone::None }, "Antivirus program", vec![]);
        }
    }
    if let Ok(d) = Wmi::open(DEFENDER).and_then(|w| w.query("MSFT_MpComputerStatus", ["RealTimeProtectionEnabled", "AntivirusSignatureLastUpdated", "QuickScanEndTime", "IsTamperProtected"]))
        && let Some([live, updated, scanned, tamper]) = d.into_iter().next()
    {
        let good = |on| if on { Tone::Good } else { Tone::Bad };
        add("Defender: real-time protection", on_off(yes(&live)), good(yes(&live)), "Checks files as they are opened. Windows only lets you switch this in its own security app.", vec![]);
        add("Defender: tamper protection", on_off(yes(&tamper)), good(yes(&tamper)), "Keeps programs from turning Defender off", vec![]);
        add("Defender: virus definitions", cim_time(&updated), Tone::None, "When they were last updated", vec![]);
        add("Defender: last quick scan", cim_time(&scanned), Tone::None, "", vec![]);
        actions = vec![act("Quick scan", Do::Scan), act("Update definitions", Do::Definitions)];
    }
    // SAFETY: plain COM calls.
    unsafe {
        let f: windows::core::Result<INetFwPolicy2> = CoCreateInstance(&NetFwPolicy2, None, CLSCTX_ALL);
        if let Ok(f) = f {
            let used = f.CurrentProfileTypes().unwrap_or(0);
            for (name, p) in [("Firewall: work networks", 1), ("Firewall: private networks", 2), ("Firewall: public networks", 4)] {
                let Ok(on) = f.get_FirewallEnabled(NET_FW_PROFILE_TYPE2(p)).map(|v| v.as_bool()) else { continue };
                let a = if on {
                    ask("Turn off", "Other devices on such networks can then reach programs on this PC. Only do this for a short test.", Do::Firewall { profile: p, on: false })
                } else {
                    act("Turn on", Do::Firewall { profile: p, on: true })
                };
                add(name, on_off(on), if on { Tone::Good } else { Tone::Bad }, if used & p != 0 { "In use now" } else { "" }, vec![a]);
            }
        }
    }
    let number = |key: &str, name: &str| RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey(key).and_then(|k| k.get_value::<u32, _>(name)).ok();
    for (name, key, value, about) in [
        ("User Account Control", r"SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System", "EnableLUA", "Asks before programs get administrator rights"),
        ("Secure Boot", r"SYSTEM\CurrentControlSet\Control\SecureBoot\State", "UEFISecureBootEnabled", "Only starts trusted systems. Set in the PC's firmware"),
    ] {
        if let Some(n) = number(key, value) {
            add(name, on_off(n == 1), if n == 1 { Tone::Good } else { Tone::Warn }, about, vec![]);
        }
    }
    Ok(Sheet { columns: vec!["Protection", "State", "About"], rows, actions, ..Default::default() })
}
/// WMI's `20261223012239.000000+060` (local time and its minutes from UTC).
fn cim_time(s: &str) -> String {
    let n = |r: std::ops::Range<usize>| s.get(r).and_then(|x| x.parse::<i64>().ok());
    let (Some(y), Some(mo), Some(d), Some(h), Some(mi), Some(se)) = (n(0..4), n(4..6), n(6..8), n(8..10), n(10..12), n(12..14)) else { return String::new() };
    let offset = n(21..25).unwrap_or(0);
    format_time(ticks(y, mo, d, h, mi - offset, se))
}
/// Windows' time from a date in UTC.
fn ticks(y: i64, mo: i64, d: i64, h: i64, mi: i64, s: i64) -> u64 {
    // Days since 1970 (Howard Hinnant's civil calendar method).
    let y = if mo <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (mo + if mo > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let days = era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468;
    ((((days * 24 + h) * 60 + mi) * 60 + s + 11_644_473_600) * 10_000_000).max(0) as u64
}

// ---- Privacy ----

pub const CONSENT: &str = r"Software\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore";
/// Name, key, value, number for on, number for off, on when nothing is set.
pub const PRIVACY: [(&str, &str, &str, u32, u32, bool); 5] = [
    ("Advertising ID for apps", r"Software\Microsoft\Windows\CurrentVersion\AdvertisingInfo", "Enabled", 1, 0, true),
    ("Websites see my language list", r"Control Panel\International\User Profile", "HttpAcceptLanguageOptOut", 0, 1, true),
    ("Windows remembers which apps I start", r"Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced", "Start_TrackProgs", 1, 0, true),
    ("Suggested content in Settings", r"Software\Microsoft\Windows\CurrentVersion\ContentDeliveryManager", "SubscribedContent-338393Enabled", 1, 0, true),
    ("Tips and ads based on diagnostic data", r"Software\Microsoft\Windows\CurrentVersion\Privacy", "TailoredExperiencesWithDiagnosticDataEnabled", 1, 0, false),
];
const PERMISSIONS: [(&str, &str); 19] = [
    ("webcam", "Camera"), ("microphone", "Microphone"), ("location", "Location"), ("contacts", "Contacts"), ("appointments", "Calendar"),
    ("email", "Email"), ("chat", "Messages"), ("phoneCall", "Phone calls"), ("phoneCallHistory", "Call history"), ("userAccountInformation", "Account info"),
    ("userNotificationListener", "Notifications"), ("documentsLibrary", "Documents"), ("picturesLibrary", "Pictures"), ("videosLibrary", "Videos"),
    ("broadFileSystemAccess", "All files"), ("appDiagnostics", "Info about other apps"), ("radios", "Switch Wi-Fi and Bluetooth"),
    ("bluetoothSync", "Unpaired devices"), ("userDataTasks", "Tasks"),
];
fn privacy() -> Sheet {
    let user = RegKey::predef(HKEY_CURRENT_USER);
    let mut rows: Vec<Row> = PRIVACY.iter().enumerate().map(|(i, p)| {
        let on = user.open_subkey(p.1).and_then(|k| k.get_value::<u32, _>(p.2)).map_or(p.5, |v| v == p.3);
        Row { id: String::new(),
            cells: vec![p.0.into(), String::new(), on_off(on)],
            tone: if on { Tone::None } else { Tone::Good },
            actions: vec![act(if on { "Turn off" } else { "Turn on" }, Do::PrivacySwitch { which: i, on: !on })],
        }
    }).collect();
    let one = |key: String, name: &str, app: String| {
        let on = match user.open_subkey(format!(r"{CONSENT}\{key}")).and_then(|k| k.get_value::<String, _>("Value")).ok()?.as_str() {
            "Allow" => true,
            "Deny" => false,
            _ => return None,
        };
        let a = act(if on { "Block" } else { "Allow" }, Do::Permission { key, on: !on });
        Some(Row { id: String::new(), cells: vec![name.into(), app, if on { "Allowed" } else { "Blocked" }.into()], tone: if on { Tone::None } else { Tone::Good }, actions: vec![a] })
    };
    for (key, name) in PERMISSIONS {
        rows.extend(one(key.into(), name, "All apps".into()));
        let Ok(k) = user.open_subkey(format!(r"{CONSENT}\{key}")) else { continue };
        for app in k.enum_keys().flatten() {
            // Family names end in "_" and the publisher's code.
            let shown = if app == "NonPackaged" { "Programs not from the Store".into() } else { app.split('_').next().unwrap_or(&app).to_owned() };
            rows.extend(one(format!(r"{key}\{app}"), name, shown));
        }
    }
    Sheet {
        note: "For your account. Blocking \"All apps\" overrules the single apps. Programs not from the Store can find ways around some of these.".into(),
        columns: vec!["Permission", "For", "State"],
        rows,
        ..Default::default()
    }
}

// ---- Accounts ----

/// The administrators group; its name depends on Windows' language.
pub fn administrators(w: &Wmi) -> windows::core::Result<String> {
    let g = w.query("Win32_Group WHERE SID = 'S-1-5-32-544'", ["Name"])?;
    Ok(g.into_iter().next().map_or_else(|| "Administrators".into(), |[n]| n))
}
fn accounts() -> Res {
    let w = Wmi::open(CIMV2).say()?;
    let group = wide(administrators(&w).say()?);
    let mut admins = vec![];
    let (mut p, mut n, mut total) = (std::ptr::null_mut(), 0, 0);
    // SAFETY: level 3 gives `n` of these structs; the block is freed after reading.
    unsafe {
        if NetLocalGroupGetMembers(None, PCWSTR(group.as_ptr()), 3, &mut p, u32::MAX, &mut n, &mut total, None) == 0 {
            for m in std::slice::from_raw_parts(p as *const LOCALGROUP_MEMBERS_INFO_3, n as usize) {
                let full = m.lgrmi3_domainandname.to_string().unwrap_or_default();
                admins.push(full.rsplit('\\').next().unwrap_or("").to_lowercase());
            }
            NetApiBufferFree(Some(p.cast()));
        }
    }
    let me = std::env::var("USERNAME").unwrap_or_default();
    let all = w.query("Win32_UserAccount WHERE LocalAccount = TRUE", ["Name", "FullName", "Disabled", "Lockout", "Description"]).say()?;
    let admin = |n: &str| admins.contains(&n.to_lowercase());
    // Without one, nobody could manage this PC any more.
    let working_admins = all.iter().filter(|u| !yes(&u[2]) && admin(&u[0])).count();
    let rows = all.iter().map(|[name, full, disabled, locked, about]| {
        let (on, mine, is_admin) = (!yes(disabled), name.eq_ignore_ascii_case(&me), admin(name));
        let last = is_admin && on && working_admins <= 1;
        let mut actions = vec![];
        {
            let name = name.clone();
            actions.push(form("Display name…", format!("The name shown for {name}. The folder and the account's own name stay."), vec![Field::new("Name", full.clone())], move |f| Do::FullName { name: name.clone(), full: f[0].trim().into() }));
        }
        if !mine && !last {
            actions.push(if on {
                ask("Turn off", format!("{name} can't sign in until you turn the account on again. Its files stay."), Do::Account { name: name.clone(), on: false })
            } else {
                ask("Turn on", format!("{name} can sign in to this PC."), Do::Account { name: name.clone(), on: true })
            });
            actions.push(if is_admin {
                ask("Take administrator rights", format!("{name} can no longer manage this PC."), Do::Administrator { name: name.clone(), on: false })
            } else {
                ask("Make administrator", format!("{name} can then change everything on this PC."), Do::Administrator { name: name.clone(), on: true })
            });
        }
        Row { id: String::new(),
            cells: vec![
                format!("{name}{}", if mine { " (you)" } else { "" }), full.clone(), if is_admin { "Administrator" } else { "Standard" }.into(),
                if yes(locked) { "Locked" } else if on { "On" } else { "Off" }.into(), about.clone(),
            ],
            tone: if on { Tone::Good } else { Tone::None },
            actions,
        }
    });
    Ok(Sheet { note: "Passwords, PINs and new accounts can only be managed in Windows.".into(), columns: vec!["Account", "Display name", "Kind", "State", "About"], rows: rows.collect(), ..Default::default() })
}

// ---- Scheduled tasks ----

pub fn scheduler() -> windows::core::Result<ITaskService> {
    // SAFETY: plain COM calls.
    unsafe {
        let s: ITaskService = CoCreateInstance(&TaskScheduler, None, CLSCTX_ALL)?;
        let none = VARIANT::default();
        s.Connect(&none, &none, &none, &none)?;
        Ok(s)
    }
}
fn tasks() -> Res {
    let mut rows = vec![];
    // SAFETY: plain COM calls.
    unsafe {
        let mut todo = vec![scheduler().and_then(|s| s.GetFolder(&BSTR::from(r"\"))).say()?];
        while let Some(f) = todo.pop() {
            if let Ok(sub) = f.GetFolders(0) {
                todo.extend((1..=sub.Count().unwrap_or(0)).filter_map(|i| sub.get_Item(&VARIANT::from(i)).ok()));
            }
            // 1: hidden ones too.
            let Ok(all) = f.GetTasks(1) else { continue };
            for t in (1..=all.Count().unwrap_or(0)).filter_map(|i| all.get_Item(&VARIANT::from(i)).ok()) {
                let (Ok(name), Ok(path)) = (t.Name(), t.Path()) else { continue };
                let (name, path) = (name.to_string(), path.to_string());
                let state = t.State().unwrap_or_default();
                let (text, tone) = match state {
                    TASK_STATE_RUNNING => ("Running", Tone::Good),
                    TASK_STATE_DISABLED => ("Off", Tone::None),
                    TASK_STATE_QUEUED => ("Waiting", Tone::Warn),
                    _ => ("Ready", Tone::None),
                };
                let mut actions = vec![];
                if state == TASK_STATE_DISABLED {
                    actions.push(act("Turn on", Do::TaskSwitch { path: path.clone(), on: true }));
                } else {
                    if state == TASK_STATE_RUNNING {
                        actions.push(ask("Stop", format!("Ends {name} now."), Do::TaskStop(path.clone())));
                    } else {
                        actions.push(ask("Run now", format!("Starts {name} now."), Do::TaskRun(path.clone())));
                    }
                    actions.push(ask("Turn off", format!("{name} no longer runs by itself."), Do::TaskSwitch { path: path.clone(), on: false }));
                }
                let last = t.LastRunTime().map(day_time).unwrap_or_default();
                let result = match t.LastTaskResult().unwrap_or(0) {
                    _ if last.is_empty() => String::new(),
                    0 => "Fine".into(),
                    0x41301 => "Running".into(),
                    0x41303 => String::new(),
                    n => format!("{n:#x}"),
                };
                let folder = path.strip_suffix(name.as_str()).unwrap_or(&path).trim_end_matches('\\').to_owned();
                rows.push(Row { id: String::new(), cells: vec![name, text.into(), last, result, t.NextRunTime().map(day_time).unwrap_or_default(), folder], tone, actions });
            }
        }
    }
    // Those of programs before Windows' own.
    rows.sort_by_cached_key(|r| (r.cells[5].starts_with(r"\Microsoft"), r.cells[5].to_lowercase(), r.cells[0].to_lowercase()));
    Ok(Sheet { columns: vec!["Task", "State", "Last run", "Result", "Next run", "Folder"], rows, ..Default::default() })
}

// ---- Events ----

struct Evt(EVT_HANDLE);
impl Drop for Evt {
    fn drop(&mut self) {
        // SAFETY: our own handle.
        unsafe {
            let _ = EvtClose(self.0);
        }
    }
}
fn events() -> Res {
    let mut found = vec![];
    let mut makers: HashMap<String, Option<Evt>> = HashMap::new();
    for log in ["System", "Application"] {
        // SAFETY: buffers are as long as stated; every handle is closed by Evt.
        unsafe {
            let q = Evt(EvtQuery(None, &HSTRING::from(log), &HSTRING::from("*[System[(Level=1 or Level=2)]]"), EvtQueryChannelPath.0 | EvtQueryReverseDirection.0).say()?);
            let (mut h, mut n) = ([0isize; 60], 0);
            if EvtNext(q.0, &mut h, 2000, 0, &mut n).is_err() {
                continue; // none
            }
            for e in h[..n as usize].iter().map(|e| Evt(EVT_HANDLE(*e))) {
                let mut buf = vec![0u16; 32 * 1024];
                let (mut used, mut count) = (0, 0);
                if EvtRender(None, e.0, EvtRenderEventXml.0, (buf.len() * 2) as u32, Some(buf.as_mut_ptr().cast()), &mut used, &mut count).is_err() {
                    continue;
                }
                let x = from_wide(&buf);
                let source = between(&x, "<Provider Name=", ['\'', '"']);
                let maker = makers.entry(source.clone()).or_insert_with(|| EvtOpenPublisherMetadata(None, &HSTRING::from(&source), PCWSTR::null(), 0, 0).ok().map(Evt));
                let mut text = String::new();
                if let Some(m) = maker {
                    let mut used = 0;
                    if EvtFormatMessage(Some(m.0), Some(e.0), 0, None, EvtFormatMessageEvent.0, Some(&mut buf), &mut used).is_ok() {
                        text = from_wide(&buf);
                    }
                }
                if text.is_empty() {
                    // Without the program's texts, at least its data.
                    text = x.split("<Data").skip(1).filter_map(|d| d.split_once('>')?.1.split("</Data>").next()).collect::<Vec<_>>().join("  ");
                }
                let id = x.split("<EventID").nth(1).and_then(|r| r.split_once('>')?.1.split('<').next()).unwrap_or("").to_owned();
                let time = iso_time(&between(&x, "<TimeCreated SystemTime=", ['\'', '"']));
                let critical = x.contains("<Level>1</Level>");
                found.push((time, Row { id: String::new(),
                    cells: vec![format_time(time), if critical { "Critical" } else { "Error" }.into(), source, id, text.split_whitespace().collect::<Vec<_>>().join(" ")],
                    tone: if critical { Tone::Bad } else { Tone::Warn },
                    actions: vec![],
                }));
            }
        }
    }
    found.sort_by_key(|f| std::cmp::Reverse(f.0));
    Ok(Sheet { note: "The latest errors of Windows and its programs. Single ones are normal.".into(), columns: vec!["Time", "Level", "Source", "Event", "Message"], rows: found.into_iter().map(|f| f.1).collect(), ..Default::default() })
}
fn between(s: &str, start: &str, quotes: [char; 2]) -> String {
    s.split(start).nth(1).and_then(|r| r.trim_start_matches(quotes).split(quotes).next()).unwrap_or("").to_owned()
}
/// `2026-12-23T08:51:16.1234567Z`
fn iso_time(s: &str) -> u64 {
    let v: Vec<i64> = s.split(|c: char| !c.is_ascii_digit()).filter_map(|p| p.parse().ok()).collect();
    if v.len() < 6 { 0 } else { ticks(v[0], v[1], v[2], v[3], v[4], v[5]) }
}

// ---- Environment variables ----

pub fn variables(everyone: bool, access: u32) -> std::io::Result<RegKey> {
    if everyone {
        RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey_with_flags(r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment", access)
    } else {
        RegKey::predef(HKEY_CURRENT_USER).open_subkey_with_flags("Environment", access)
    }
}
fn environment() -> Sheet {
    let mut rows = vec![];
    for everyone in [false, true] {
        let Ok(k) = variables(everyone, KEY_READ) else { continue };
        let mut v: Vec<(String, String)> = k.enum_values().flatten().filter_map(|(n, _)| Some((n.clone(), k.get_value::<String, _>(&n).ok()?))).collect();
        v.sort_by_key(|x| x.0.to_lowercase());
        for (name, value) in v {
            let (a, b) = (name.clone(), name.clone());
            rows.push(Row { id: String::new(),
                cells: vec![name, value.clone(), if everyone { "Everyone" } else { "You" }.into()],
                tone: Tone::None,
                actions: vec![
                    form("Edit…", format!("{a}. Programs see the change when they start again."), vec![Field::new("Value", value)], move |f| Do::Variable { everyone, name: a.clone(), value: Some(f[0].clone()) }),
                    ask("Delete", format!("Programs that use {b} may stop working. This can't be undone here."), Do::Variable { everyone, name: b, value: None }),
                ],
            });
        }
    }
    let mut who = Field::new("For", "0");
    who.choices = vec![("0".into(), "You".into()), ("1".into(), "Everyone".into())];
    let new = form("New variable…", "Programs see it when they start again. A variable with this name is replaced.", vec![Field::new("Name", ""), Field::new("Value", ""), who], |f| Do::Variable { everyone: f[2] == "1", name: f[0].trim().into(), value: Some(f[1].clone()) });
    Sheet { columns: vec!["Name", "Value", "For"], rows, actions: vec![new], ..Default::default() }
}

// ---- Windows features ----

fn features() -> Res {
    let mut v = Wmi::open(CIMV2).say()?.query("Win32_OptionalFeature", ["Name", "Caption", "InstallState"]).say()?;
    v.sort_by_cached_key(|f| (f[2] != "1", f[1].to_lowercase()));
    let rows = v.into_iter().filter(|f| f[2] == "1" || f[2] == "2").map(|[name, caption, state]| {
        let on = state == "1";
        let shown = if caption.is_empty() { name.clone() } else { caption };
        let a = if on {
            ask("Turn off", format!("Windows removes {shown}. Programs that need it stop working."), Do::Feature { name: name.clone(), on: false })
        } else {
            ask("Turn on", format!("Windows adds {shown}, and what it needs. This can take some minutes."), Do::Feature { name: name.clone(), on: true })
        };
        Row { id: String::new(), cells: vec![shown, on_off(on), name], tone: if on { Tone::Good } else { Tone::None }, actions: vec![a] }
    });
    Ok(Sheet { columns: vec!["Feature", "State", "Windows' own name"], rows: rows.collect(), ..Default::default() })
}

// ---- System ----

pub fn zones() -> Vec<DYNAMIC_TIME_ZONE_INFORMATION> {
    (0..).map_while(|i| {
        let mut z = DYNAMIC_TIME_ZONE_INFORMATION::default();
        // SAFETY: writes to a live local.
        (unsafe { EnumDynamicTimeZoneInformation(i, &mut z) } == 0).then_some(z)
    }).collect()
}
fn system() -> Res {
    let w = Wmi::open(CIMV2).say()?;
    let mut rows: Vec<Row> = vec![];
    let mut add = |name: &str, value: String, actions: Vec<Action>| {
        if !value.trim().is_empty() {
            rows.push(Row { id: String::new(), cells: vec![name.into(), value.trim().into()], tone: Tone::None, actions });
        }
    };
    let first = |from: &str, p: [&str; 4]| w.query(from, p).ok().and_then(|v| v.into_iter().next()).unwrap_or_default();
    let pc = first("Win32_ComputerSystem", ["DNSHostName", "Manufacturer", "Model", "TotalPhysicalMemory"]);
    let os = first("Win32_OperatingSystem", ["Caption", "BuildNumber", "OSArchitecture", "InstallDate"]);
    let bios = first("Win32_BIOS", ["SMBIOSBIOSVersion", "ReleaseDate", "Manufacturer", "Name"]);
    let version = RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion")
        .map(|k| (k.get_value::<String, _>("DisplayVersion").unwrap_or_default(), k.get_value::<u32, _>("UBR").unwrap_or(0))).unwrap_or_default();
    add("PC name", pc[0].clone(), vec![form("Rename…", "Counts after the next restart.", vec![Field::new("Name", pc[0].clone())], |f| Do::PcName(f[0].trim().into()))]);
    add("Model", format!("{} {}", pc[1], pc[2]), vec![]);
    add("Windows", format!("{} {} (build {}.{}, {})", os[0], version.0, os[1], version.1, os[2]), vec![]);
    add("Installed on", cim_time(&os[3]), vec![]);
    let licence = first("SoftwareLicensingProduct WHERE PartialProductKey IS NOT NULL AND ApplicationID = '55c92734-d682-4d71-983e-d6ec3f16059f'", ["LicenseStatus", "Name", "", ""]);
    add("Activation", match licence[0].as_str() { "1" => "Activated", "" => "", _ => "Not activated" }.into(), vec![]);
    for c in w.query("Win32_Processor", ["Name", "NumberOfCores", "NumberOfLogicalProcessors"]).unwrap_or_default() {
        add("Processor", format!("{} ({} cores, {} threads)", c[0].trim(), c[1], c[2]), vec![]);
    }
    add("Memory", format_size(pc[3].parse().unwrap_or(0)), vec![]);
    for g in w.query("Win32_VideoController", ["Name", "DriverVersion", "DriverDate"]).unwrap_or_default() {
        add("Graphics", format!("{} (driver {}, {})", g[0], g[1], cim_time(&g[2]).chars().take(10).collect::<String>()), vec![]);
    }
    add("Firmware", format!("{} {} ({})", bios[2], bios[0], cim_time(&bios[1]).chars().take(10).collect::<String>()), vec![]);
    let mut z = DYNAMIC_TIME_ZONE_INFORMATION::default();
    // SAFETY: writes to a live local.
    unsafe { GetDynamicTimeZoneInformation(&mut z) };
    let names = RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Time Zones").ok();
    let display = |key: &str| names.as_ref().and_then(|n| n.open_subkey(key).ok()?.get_value::<String, _>("Display").ok()).unwrap_or_else(|| key.to_owned());
    let now = from_wide(&z.TimeZoneKeyName);
    let mut f = Field::new("Time zone", now.clone());
    f.choices = zones().iter().map(|z| from_wide(&z.TimeZoneKeyName)).map(|k| (k.clone(), display(&k))).collect();
    f.choices.sort_by_key(|c| (offset(&c.1), c.1.clone()));
    add("Time zone", display(&now), vec![
        form("Change…", "Clock times change everywhere in Windows.", vec![f], |f| Do::TimeZone(f[0].clone())),
        act("Set the clock from the internet", Do::SyncTime),
    ]);
    let recovery = ask("Restart to recovery options", "This PC restarts right away and shows the repair menu. Save your work in other programs first.", Do::Recovery);
    Ok(Sheet { columns: vec!["", "This PC"], rows, actions: vec![recovery], ..Default::default() })
}
/// Minutes from UTC in "(UTC-03:30) Newfoundland".
fn offset(s: &str) -> i32 {
    let Some((h, m)) = s.strip_prefix("(UTC").and_then(|r| r.split(')').next()?.split_once(':')) else { return 0 };
    let sign = if h.starts_with('-') { -1 } else { 1 };
    sign * (h.trim_start_matches(['+', '-']).parse::<i32>().unwrap_or(0) * 60 + m.parse::<i32>().unwrap_or(0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::win;

    #[test]
    fn dates() {
        assert_eq!(ticks(1601, 1, 1, 0, 0, 0), 0);
        assert_eq!(ticks(1970, 1, 1, 0, 0, 0), 116_444_736_000_000_000);
        assert_eq!(ticks(2024, 3, 1, 0, 0, 0) - ticks(2024, 2, 28, 0, 0, 0), 2 * 864_000_000_000);
        assert_eq!(cim_time("20261223012239.000000+000"), format_time(ticks(2026, 12, 23, 1, 22, 39)));
        assert_eq!(cim_time("20261223012239.000000+060"), format_time(ticks(2026, 12, 23, 0, 22, 39)));
        assert_eq!(cim_time(""), "");
        assert_eq!(iso_time("2026-12-23T08:51:16.1234567Z"), ticks(2026, 12, 23, 8, 51, 16));
        // 46379 days after 1899-12-30 is 2026-12-23.
        assert_eq!(utc_day_time(46379.5), format_time(ticks(2026, 12, 23, 12, 0, 0)));
        assert_eq!(day_time(46379.5), "2026-12-23 12:00");
        assert_eq!((offset("(UTC-03:30) Newfoundland"), offset("(UTC) London"), offset("(UTC+02:00) Athens")), (-210, 0, 120));
    }

    /// Two lines that look alike must not be mistaken for each other.
    #[test]
    fn every_line_has_its_own_id() {
        let row = |c: [&str; 3]| Row { id: String::new(), cells: c.map(str::to_owned).into(), tone: Tone::None, actions: vec![] };
        let mut s = Sheet { columns: vec!["Permission", "For", "State"], rows: vec![row(["Camera", "A", "Allowed"]), row(["Camera", "B", "Allowed"]), row(["Camera", "B", "Allowed"])], ..Default::default() };
        name_rows(&mut s);
        let ids: Vec<_> = s.rows.iter().map(|r| r.id.clone()).collect();
        assert!(ids[0] != ids[1] && ids[1] != ids[2]);
        // The same line after its state changed.
        let mut t = Sheet { rows: vec![row(["Camera", "A", "Blocked"])], ..s.clone() };
        name_rows(&mut t);
        assert_eq!(t.rows[0].id, ids[0]);
    }

    /// Only reads. Every page has to work without administrator rights.
    #[test]
    fn every_page_reads_this_pc() {
        win::keep_com();
        let _com = win::Com::new();
        for (s, _, name, _) in SECTIONS {
            let t = std::time::Instant::now();
            match read(s) {
                Ok(x) => {
                    println!("\n== {name}: {} rows, {} page actions, {:?}. {}", x.rows.len(), x.actions.len(), t.elapsed(), x.note);
                    for r in x.rows.iter().take(if s == Section::System || s == Section::Security { 30 } else { 4 }) {
                        println!("   {:?} {:?} {:?}", r.tone, r.cells.iter().map(|c| c.chars().take(48).collect::<String>()).collect::<Vec<_>>(), r.actions.iter().map(|a| a.label).collect::<Vec<_>>());
                    }
                    let ids: std::collections::HashSet<_> = x.rows.iter().map(|r| &r.id).collect();
                    assert_eq!(ids.len(), x.rows.len(), "{name}");
                    assert!(x.rows.iter().all(|r| r.cells.len() == x.columns.len()), "{name}");
                }
                Err(e) => {
                    println!("\n== {name} FAILED: {e}");
                    // Networks may be hidden from programs by the location setting.
                    assert_eq!(s, Section::Wifi, "{name}: {e}");
                }
            }
        }
    }
}
