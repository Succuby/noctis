//! The everyday Windows settings: reading them all, and changing one.

use super::wmi::{Arg, Wmi};
use crate::win::{Owned, from_wide, message, wide};
use std::collections::HashMap;
use std::time::{Duration, Instant};
use windows::Devices::Radios::{Radio, RadioAccessStatus, RadioKind, RadioState};
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::System::Power::*;
use windows::Win32::System::SystemServices::*;
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{GUID, Interface, PCSTR, PCWSTR, s, w};
use winreg::{RegKey, enums::HKEY_CURRENT_USER};

type Res = Result<(), String>;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Toggle {
    DarkApps,
    DarkWindows,
    Transparency,
    Animations,
    TaskbarLeft,
    TaskView,
    Seconds,
    EndTask,
    Hidden,
    Extensions,
    Clipboard,
    MouseAccel,
    SwapButtons,
    StickyShortcut,
    Notifications,
    GameMode,
    RecentFiles,
    StorageSense,
}
use Toggle::*;
pub const TOGGLES: [(Toggle, &str); 18] = [
    (DarkApps, "Dark apps"),
    (DarkWindows, "Dark taskbar and Start"),
    (Transparency, "Transparency"),
    (Animations, "Animations"),
    (TaskbarLeft, "Start button on the left"),
    (TaskView, "Task view button"),
    (Seconds, "Seconds in the clock"),
    (EndTask, "End task in the taskbar menu"),
    (Hidden, "File Explorer shows hidden files"),
    (Extensions, "File Explorer shows extensions"),
    (Clipboard, "Clipboard history (Win+V)"),
    (MouseAccel, "Enhance pointer precision"),
    (SwapButtons, "Swap left and right buttons"),
    (StickyShortcut, "Sticky Keys when Shift is pressed 5 times"),
    (Notifications, "Notifications"),
    (GameMode, "Game Mode"),
    (RecentFiles, "Recent files in Start and Explorer"),
    (StorageSense, "Clean up temporary files by itself"),
];

/// Key, value name, number for on, number for off, and on when nothing is set.
fn registry(t: Toggle) -> Option<(&'static str, &'static str, u32, u32, bool)> {
    const LOOK: &str = r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize";
    const BAR: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced";
    Some(match t {
        DarkApps => (LOOK, "AppsUseLightTheme", 0, 1, false),
        DarkWindows => (LOOK, "SystemUsesLightTheme", 0, 1, false),
        Transparency => (LOOK, "EnableTransparency", 1, 0, true),
        TaskbarLeft => (BAR, "TaskbarAl", 0, 1, false),
        TaskView => (BAR, "ShowTaskViewButton", 1, 0, true),
        Seconds => (BAR, "ShowSecondsInSystemClock", 1, 0, false),
        EndTask => (
            r"Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced\TaskbarDeveloperSettings",
            "TaskbarEndTask", 1, 0, false,
        ),
        Clipboard => (r"Software\Microsoft\Clipboard", "EnableClipboardHistory", 1, 0, false),
        Notifications => (r"Software\Microsoft\Windows\CurrentVersion\PushNotifications", "ToastEnabled", 1, 0, true),
        GameMode => (r"Software\Microsoft\GameBar", "AutoGameModeEnabled", 1, 0, true),
        RecentFiles => (BAR, "Start_TrackDocs", 1, 0, true),
        StorageSense => (r"Software\Microsoft\Windows\CurrentVersion\StorageSense\Parameters\StoragePolicy", "01", 1, 0, false),
        _ => return None,
    })
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct Sound {
    pub id: String,
    pub name: String,
    pub level: f32,
    pub muted: bool,
}
/// One program's own volume.
#[derive(Clone, Debug, PartialEq)]
pub struct AppSound {
    pub pid: u32,
    pub name: String,
    pub level: f32,
    pub muted: bool,
}
#[derive(Clone, Debug, PartialEq)]
pub struct Wireless {
    pub name: String,
    pub kind: RadioKind,
    pub on: bool,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Default)]
pub struct Mode {
    pub w: u32,
    pub h: u32,
    pub hz: u32,
}
#[derive(Clone, Debug, PartialEq)]
pub struct Screen {
    pub device: String,
    pub name: String,
    pub mode: Mode,
    /// Largest and fastest first.
    pub modes: Vec<Mode>,
}

/// What this PC says now. `None`: it doesn't have that, or won't tell.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct State {
    /// Speakers, microphone.
    pub sound: [Option<Sound>; 2],
    /// Everything that could be used instead: id and name.
    pub devices: [Vec<(String, String)>; 2],
    pub apps: Vec<AppSound>,
    pub brightness: Option<u8>,
    pub wireless: Vec<Wireless>,
    pub screens: Vec<Screen>,
    /// Name, id, in use.
    pub plans: Vec<(String, GUID, bool)>,
    /// Index into `POWER_MODES`, for the power source in use.
    pub power_mode: Option<usize>,
    /// Seconds until screen off / sleep, each plugged in / on battery. 0: never.
    pub timeouts: [[Option<u32>; 2]; 2],
    /// Percent, plugged in.
    pub battery: Option<(u8, bool)>,
    pub toggles: Vec<Option<bool>>,
    pub mouse_speed: Option<u32>,
    pub wheel_lines: Option<u32>,
    pub key_delay: Option<u32>,
    pub key_speed: Option<u32>,
    /// A new screen mode is being tried; it goes back by itself then.
    pub trial: Option<Instant>,
}
impl State {
    pub fn toggle(&mut self, t: Toggle) -> Option<&mut bool> {
        self.toggles.get_mut(TOGGLES.iter().position(|x| x.0 == t)?)?.as_mut()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Change {
    /// Nothing; just look again.
    Read,
    Volume(usize, f32),
    Mute(usize, bool),
    /// Speakers or microphone to use, by id.
    Device(String),
    AppVolume(u32, f32),
    AppMute(u32, bool),
    Brightness(u8),
    Wireless(Wireless),
    Try(String, Mode),
    KeepScreen,
    RevertScreen,
    Plan(GUID),
    PowerMode(usize),
    Timeout(usize, usize, u32),
    Toggle(Toggle, bool),
    MouseSpeed(u32),
    WheelLines(u32),
    KeyDelay(u32),
    KeySpeed(u32),
}
impl Change {
    /// Sliders send many of these; only the newest one counts.
    fn slot(&self) -> Option<usize> {
        Some(match self {
            Change::Volume(i, _) => *i,
            Change::Brightness(_) => 2,
            Change::MouseSpeed(_) => 3,
            Change::WheelLines(_) => 4,
            Change::KeyDelay(_) => 5,
            Change::KeySpeed(_) => 6,
            Change::AppVolume(pid, _) => 100 + *pid as usize,
            _ => return None,
        })
    }
}
/// Leaves out what a later change replaces anyway.
pub fn newest(all: Vec<Change>) -> Vec<Change> {
    let replaced = |i: usize| all[i].slot().is_some_and(|s| all[i + 1..].iter().any(|c| c.slot() == Some(s)));
    (0..all.len()).filter(|i| !replaced(*i)).map(|i| all[i].clone()).collect()
}

pub const TRIAL: Duration = Duration::from_secs(15);

/// Does the changes. Lives on one thread, with COM multi-threaded.
#[derive(Default)]
pub struct Worker {
    /// The screen, the mode it is trying, and when it goes back.
    trial: Option<(String, Mode, Instant)>,
    radios_allowed: Option<bool>,
    wmi: Option<Wmi>,
    /// Names of programs that make sound, by process.
    names: HashMap<u32, String>,
}

impl Worker {
    pub fn deadline(&self) -> Option<Instant> {
        self.trial.as_ref().map(|t| t.2)
    }

    pub fn read(&mut self) -> State {
        let on_ac = battery().is_none_or(|b| b.1);
        let mut s = State {
            sound: [sound(0).ok(), sound(1).ok()],
            devices: [devices(0).unwrap_or_default(), devices(1).unwrap_or_default()],
            apps: self.apps().unwrap_or_default(),
            brightness: self.brightness(),
            wireless: self.radios().iter().filter_map(|r| wireless(r).ok()).collect(),
            screens: screens(),
            plans: plans(),
            power_mode: power_mode(on_ac),
            timeouts: Default::default(),
            battery: battery(),
            toggles: TOGGLES.iter().map(|t| toggle(t.0)).collect(),
            mouse_speed: spi_get(SPI_GETMOUSESPEED),
            wheel_lines: spi_get(SPI_GETWHEELSCROLLLINES),
            key_delay: spi_get(SPI_GETKEYBOARDDELAY),
            key_speed: spi_get(SPI_GETKEYBOARDSPEED),
            trial: self.deadline(),
        };
        if let Some(plan) = active_plan() {
            for what in 0..2 {
                for source in 0..2 {
                    s.timeouts[what][source] = timeout(&plan, what, source);
                }
            }
        }
        s
    }

    pub fn apply(&mut self, c: Change) -> Res {
        match c {
            Change::Read => Ok(()),
            // SAFETY: plain calls on a live interface.
            Change::Volume(i, v) => endpoint(i)
                .and_then(|e| unsafe { e.1.SetMasterVolumeLevelScalar(v.clamp(0.0, 1.0), std::ptr::null()) })
                .map_err(|e| message(&e)),
            Change::Mute(i, on) => {
                endpoint(i).and_then(|e| unsafe { e.1.SetMute(on, std::ptr::null()) }).map_err(|e| message(&e))
            }
            Change::Device(id) => use_device(&id).map_err(|e| message(&e)),
            Change::AppVolume(pid, v) => app_sounds(|p, s| if p == pid { unsafe { s.SetMasterVolume(v.clamp(0.0, 1.0), std::ptr::null()) } } else { Ok(()) }).map_err(|e| message(&e)),
            Change::AppMute(pid, on) => app_sounds(|p, s| if p == pid { unsafe { s.SetMute(on, std::ptr::null()) } } else { Ok(()) }).map_err(|e| message(&e)),
            Change::Brightness(v) => self.set_brightness(v).map_err(|e| message(&e)),
            Change::Wireless(want) => {
                let all = self.radios();
                let r = all.iter().find(|r| wireless(r).is_ok_and(|w| w.kind == want.kind && w.name == want.name));
                let r = r.ok_or("It's not there any more")?;
                let to = if want.on { RadioState::On } else { RadioState::Off };
                match r.SetStateAsync(to).and_then(|a| a.join()) {
                    Ok(RadioAccessStatus::Allowed) => Ok(()),
                    Ok(_) => Err("Windows doesn't let programs switch this. See Settings > Privacy > Radios".into()),
                    Err(e) => Err(message(&e)),
                }
            }
            Change::Try(device, mode) => {
                screen_mode(&device, Some(mode), CDS_TEST)?;
                screen_mode(&device, Some(mode), CDS_TYPE(0))?;
                self.trial = Some((device, mode, Instant::now() + TRIAL));
                Ok(())
            }
            Change::KeepScreen => match self.trial.take() {
                Some((d, m, _)) => screen_mode(&d, Some(m), CDS_UPDATEREGISTRY),
                None => Ok(()),
            },
            Change::RevertScreen => match self.trial.take() {
                Some((d, ..)) => screen_back(&d),
                None => Ok(()),
            },
            // SAFETY: the id outlives the call.
            Change::Plan(id) => unsafe { PowerSetActiveScheme(None, Some(&id)) }.ok().map_err(|e| message(&e)),
            Change::PowerMode(i) => set_power_mode(battery().is_none_or(|b| b.1), i),
            Change::Timeout(what, source, secs) => set_timeout(what, source, secs),
            Change::Toggle(t, on) => set_toggle(t, on),
            Change::MouseSpeed(v) => spi_set(SPI_SETMOUSESPEED, 0, v.clamp(1, 20) as usize),
            Change::WheelLines(v) => spi_set(SPI_SETWHEELSCROLLLINES, v, 0),
            Change::KeyDelay(v) => spi_set(SPI_SETKEYBOARDDELAY, v.min(3), 0),
            Change::KeySpeed(v) => spi_set(SPI_SETKEYBOARDSPEED, v.min(31), 0),
        }
    }

    fn radios(&mut self) -> Vec<Radio> {
        let ok = *self.radios_allowed.get_or_insert_with(|| {
            Radio::RequestAccessAsync().and_then(|a| a.join()).is_ok_and(|a| a == RadioAccessStatus::Allowed)
        });
        if !ok {
            return vec![];
        }
        Radio::GetRadiosAsync().and_then(|a| a.join()).map(|v| v.into_iter().collect()).unwrap_or_default()
    }
}

fn wireless(r: &Radio) -> windows::core::Result<Wireless> {
    Ok(Wireless { name: r.Name()?.to_string(), kind: r.Kind()?, on: r.State()? == RadioState::On })
}

// ---- Sound ----

fn endpoint(i: usize) -> windows::core::Result<(IMMDevice, IAudioEndpointVolume)> {
    // SAFETY: COM is initialised on the worker thread.
    unsafe {
        let all: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let d = all.GetDefaultAudioEndpoint(if i == 0 { eRender } else { eCapture }, eMultimedia)?;
        let v = d.Activate(CLSCTX_ALL, None)?;
        Ok((d, v))
    }
}
fn sound(i: usize) -> windows::core::Result<Sound> {
    let (d, v) = endpoint(i)?;
    // SAFETY: as above.
    unsafe {
        let (id, name) = id_and_name(&d)?;
        Ok(Sound { id, name, level: v.GetMasterVolumeLevelScalar()?, muted: v.GetMute()?.as_bool() })
    }
}

fn id_and_name(d: &IMMDevice) -> windows::core::Result<(String, String)> {
    // SAFETY: the id is copied and freed.
    unsafe {
        let p = d.GetId()?;
        let id = p.to_string().unwrap_or_default();
        CoTaskMemFree(Some(p.0 as *const _));
        Ok((id, d.OpenPropertyStore(STGM_READ)?.GetValue(&PKEY_Device_FriendlyName)?.to_string()))
    }
}
fn devices(i: usize) -> windows::core::Result<Vec<(String, String)>> {
    // SAFETY: as above.
    unsafe {
        let all: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let v = all.EnumAudioEndpoints(if i == 0 { eRender } else { eCapture }, DEVICE_STATE_ACTIVE)?;
        (0..v.GetCount()?).map(|n| id_and_name(&v.Item(n)?)).collect()
    }
}
/// Windows has no documented way to choose the default device; this is what
/// every sound switcher uses. Only the last function used is described.
#[windows::core::interface("f8679f50-850a-41cf-9c72-430f290290c8")]
unsafe trait IPolicyConfig: windows::core::IUnknown {
    unsafe fn a(&self) -> windows::core::HRESULT;
    unsafe fn b(&self) -> windows::core::HRESULT;
    unsafe fn c(&self) -> windows::core::HRESULT;
    unsafe fn d(&self) -> windows::core::HRESULT;
    unsafe fn e(&self) -> windows::core::HRESULT;
    unsafe fn f(&self) -> windows::core::HRESULT;
    unsafe fn g(&self) -> windows::core::HRESULT;
    unsafe fn h(&self) -> windows::core::HRESULT;
    unsafe fn i(&self) -> windows::core::HRESULT;
    unsafe fn j(&self) -> windows::core::HRESULT;
    unsafe fn set_default_endpoint(&self, id: PCWSTR, role: ERole) -> windows::core::HRESULT;
}
fn use_device(id: &str) -> windows::core::Result<()> {
    let id = wide(id);
    // SAFETY: the string outlives the calls.
    unsafe {
        let p: IPolicyConfig = CoCreateInstance(&GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9), None, CLSCTX_ALL)?;
        for role in [eConsole, eMultimedia, eCommunications] {
            p.set_default_endpoint(PCWSTR(id.as_ptr()), role).ok()?;
        }
    }
    Ok(())
}
/// Calls `f` for every program that has a volume of its own. Process 0: Windows' sounds.
fn app_sounds(mut f: impl FnMut(u32, &ISimpleAudioVolume) -> windows::core::Result<()>) -> windows::core::Result<()> {
    // SAFETY: as above.
    unsafe {
        let m: IAudioSessionManager2 = endpoint(0)?.0.Activate(CLSCTX_ALL, None)?;
        let all = m.GetSessionEnumerator()?;
        for i in 0..all.GetCount()? {
            let s: IAudioSessionControl2 = all.GetSession(i)?.cast()?;
            if s.GetState()? != AudioSessionStateExpired {
                let pid = if s.IsSystemSoundsSession() == S_OK { 0 } else { s.GetProcessId().unwrap_or(0) };
                f(pid, &s.cast()?)?;
            }
        }
    }
    Ok(())
}
impl Worker {
    fn apps(&mut self) -> windows::core::Result<Vec<AppSound>> {
        let mut v: Vec<AppSound> = vec![];
        app_sounds(|pid, s| {
            // SAFETY: plain calls.
            let (level, muted) = unsafe { (s.GetMasterVolume()?, s.GetMute()?.as_bool()) };
            if !v.iter().any(|a| a.pid == pid) {
                let name = self.names.entry(pid).or_insert_with(|| program_name(pid)).clone();
                v.push(AppSound { pid, name, level, muted });
            }
            Ok(())
        })?;
        self.names.retain(|p, _| v.iter().any(|a| a.pid == *p));
        v.sort_by_key(|a| (a.pid == 0, a.name.to_lowercase(), a.pid));
        Ok(v)
    }
}
fn program_name(pid: u32) -> String {
    use windows::Win32::System::Threading::*;
    if pid == 0 {
        return "Windows sounds".into();
    }
    let mut buf = [0u16; 1024];
    let mut n = buf.len() as u32;
    // SAFETY: the buffer is as long as stated.
    let path = unsafe {
        OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).map(Owned)
            .and_then(|h| QueryFullProcessImageNameW(h.0, PROCESS_NAME_WIN32, windows::core::PWSTR(buf.as_mut_ptr()), &mut n))
            .map(|_| std::path::PathBuf::from(from_wide(&buf)))
    };
    let Ok(path) = path else { return format!("Process {pid}") };
    crate::tasks::procs::description(&path).unwrap_or_else(|| path.file_stem().unwrap_or_default().to_string_lossy().into_owned())
}

// ---- Screen ----

impl Worker {
    /// The part of WMI that has the brightness of a laptop's own screen.
    fn wmi(&mut self) -> windows::core::Result<Wmi> {
        if self.wmi.is_none() {
            self.wmi = Some(Wmi::open(r"ROOT\WMI")?);
        }
        Ok(self.wmi.clone().unwrap())
    }
    fn brightness(&mut self) -> Option<u8> {
        let r = self.wmi().ok()?.query("WmiMonitorBrightness WHERE Active = TRUE", ["CurrentBrightness"]);
        if r.is_err() {
            self.wmi = None; // connect again next time
        }
        r.ok()?.first()?[0].parse::<u8>().ok().map(|v| v.min(100))
    }
    fn set_brightness(&mut self, v: u8) -> windows::core::Result<()> {
        let w = self.wmi()?;
        for [path] in w.query("WmiMonitorBrightnessMethods WHERE Active = TRUE", ["__PATH"])? {
            w.call(&path, "WmiSetBrightness", &[("Timeout", Arg::Number(0)), ("Brightness", Arg::Byte(v.min(100)))])?;
        }
        Ok(())
    }
}

fn screens() -> Vec<Screen> {
    let mut out = vec![];
    let next = |parent: PCWSTR, i: u32| {
        let mut d = DISPLAY_DEVICEW { cb: size_of::<DISPLAY_DEVICEW>() as u32, ..Default::default() };
        // SAFETY: cb is set, the struct is live.
        unsafe { EnumDisplayDevicesW(parent, i, &mut d, 0) }.as_bool().then_some(d)
    };
    for d in (0..).map_while(|i| next(PCWSTR::null(), i)) {
        if !d.StateFlags.contains(DISPLAY_DEVICE_ATTACHED_TO_DESKTOP) {
            continue;
        }
        let device = from_wide(&d.DeviceName);
        let id = wide(&device);
        let read = |n| {
            let mut m = DEVMODEW { dmSize: size_of::<DEVMODEW>() as u16, ..Default::default() };
            // SAFETY: dmSize is set, strings are NUL-terminated.
            let ok = unsafe { EnumDisplaySettingsW(PCWSTR(id.as_ptr()), n, &mut m) }.as_bool();
            ok.then_some((Mode { w: m.dmPelsWidth, h: m.dmPelsHeight, hz: m.dmDisplayFrequency }, m.dmBitsPerPel))
        };
        let Some((mode, _)) = read(ENUM_CURRENT_SETTINGS) else { continue };
        let mut modes: Vec<Mode> = (0..)
            .map_while(|i| read(ENUM_DISPLAY_SETTINGS_MODE(i)))
            .filter(|(m, bits)| *bits == 32 && m.w.min(m.h) >= 600)
            .map(|m| m.0)
            .chain([mode])
            .collect();
        modes.sort_by(|a, b| b.cmp(a));
        modes.dedup();
        let name = next(PCWSTR(id.as_ptr()), 0).map(|m| from_wide(&m.DeviceString)).filter(|n| !n.is_empty());
        out.push(Screen { name: name.unwrap_or_else(|| "Screen".into()), device, mode, modes });
    }
    out
}
fn screen_mode(device: &str, mode: Option<Mode>, how: CDS_TYPE) -> Res {
    let id = wide(device);
    let m = mode.map(|m| DEVMODEW {
        dmSize: size_of::<DEVMODEW>() as u16,
        dmFields: DM_PELSWIDTH | DM_PELSHEIGHT | DM_DISPLAYFREQUENCY,
        dmPelsWidth: m.w,
        dmPelsHeight: m.h,
        dmDisplayFrequency: m.hz,
        ..Default::default()
    });
    // SAFETY: the name and the mode outlive the call.
    let r = unsafe { ChangeDisplaySettingsExW(PCWSTR(id.as_ptr()), m.as_ref().map(|m| &raw const *m), None, how, None) };
    if r == DISP_CHANGE_SUCCESSFUL { Ok(()) } else { Err("The screen doesn't accept this mode".into()) }
}
/// Back to what is saved.
pub fn screen_back(device: &str) -> Res {
    screen_mode(device, None, CDS_TYPE(0))
}

// ---- Power ----

pub const POWER_MODES: [(&str, GUID); 3] = [
    ("Best efficiency", GUID::from_u128(0x961cc777_2547_4f9d_8174_7d86181b8a7a)),
    ("Balanced", GUID::zeroed()),
    ("Best performance", GUID::from_u128(0xded574b5_45a0_4f42_8737_46345c09c238)),
];

fn battery() -> Option<(u8, bool)> {
    let mut s = SYSTEM_POWER_STATUS::default();
    // SAFETY: writes to a live local.
    unsafe { GetSystemPowerStatus(&mut s) }.ok()?;
    (s.BatteryFlag & 128 == 0 && s.BatteryLifePercent <= 100).then_some((s.BatteryLifePercent, s.ACLineStatus != 0))
}
fn active_plan() -> Option<GUID> {
    let mut p: *mut GUID = std::ptr::null_mut();
    // SAFETY: Windows allocates the id; it is copied and freed.
    unsafe {
        PowerGetActiveScheme(None, &mut p).ok().ok()?;
        let id = *p;
        LocalFree(Some(HLOCAL(p.cast())));
        Some(id)
    }
}
fn plans() -> Vec<(String, GUID, bool)> {
    let active = active_plan();
    let one = |i| {
        let (mut id, mut n) = (GUID::zeroed(), size_of::<GUID>() as u32);
        // SAFETY: buffer and size match.
        unsafe { PowerEnumerate(None, None, None, ACCESS_SCHEME, i, Some((&raw mut id).cast()), &mut n) }.ok().ok()?;
        let mut name = [0u16; 256];
        let mut n = 512u32;
        // SAFETY: as above, in bytes.
        let _ = unsafe { PowerReadFriendlyName(None, Some(&id), None, None, Some(name.as_mut_ptr().cast()), &mut n) };
        Some((from_wide(&name), id, Some(id) == active))
    };
    (0..).map_while(one).collect()
}
const TIMEOUTS: [(GUID, GUID); 2] =
    [(GUID_VIDEO_SUBGROUP, GUID_VIDEO_POWERDOWN_TIMEOUT), (GUID_SLEEP_SUBGROUP, GUID_STANDBY_TIMEOUT)];

fn timeout(plan: &GUID, what: usize, source: usize) -> Option<u32> {
    let (group, setting) = &TIMEOUTS[what];
    let mut v = 0;
    // SAFETY: ids and the result are live.
    let e = unsafe {
        if source == 0 {
            PowerReadACValueIndex(None, Some(plan), Some(group), Some(setting), &mut v).0
        } else {
            PowerReadDCValueIndex(None, Some(plan), Some(group), Some(setting), &mut v)
        }
    };
    (e == 0).then_some(v)
}
fn set_timeout(what: usize, source: usize, secs: u32) -> Res {
    let plan = active_plan().ok_or("There is no active power plan")?;
    let (group, setting) = &TIMEOUTS[what];
    // SAFETY: as above. Setting the plan again makes the new value count.
    unsafe {
        let e = if source == 0 {
            PowerWriteACValueIndex(None, &plan, Some(group), Some(setting), secs)
        } else {
            WIN32_ERROR(PowerWriteDCValueIndex(None, &plan, Some(group), Some(setting), secs))
        };
        e.ok().and_then(|_| PowerSetActiveScheme(None, Some(&plan)).ok()).map_err(|e| message(&e))
    }
}

/// Only in newer Windows versions, so looked up instead of linked.
fn power_fn(name: PCSTR) -> Option<unsafe extern "system" fn(*mut GUID) -> u32> {
    // SAFETY: all four functions take one GUID pointer and return a Win32 error.
    unsafe {
        let lib = LoadLibraryW(w!("powrprof.dll")).ok()?;
        GetProcAddress(lib, name).map(|f| std::mem::transmute(f))
    }
}
fn power_mode(on_ac: bool) -> Option<usize> {
    let f = power_fn(if on_ac { s!("PowerGetUserConfiguredACPowerMode") } else { s!("PowerGetUserConfiguredDCPowerMode") })?;
    let mut id = GUID::zeroed();
    // SAFETY: writes one GUID.
    (unsafe { f(&mut id) } == 0).then_some(())?;
    POWER_MODES.iter().position(|m| m.1 == id)
}
fn set_power_mode(on_ac: bool, i: usize) -> Res {
    let f = power_fn(if on_ac { s!("PowerSetUserConfiguredACPowerMode") } else { s!("PowerSetUserConfiguredDCPowerMode") })
        .ok_or("This Windows version has no power modes")?;
    let mut id = POWER_MODES[i].1;
    // SAFETY: reads one GUID.
    WIN32_ERROR(unsafe { f(&mut id) }).ok().map_err(|e| message(&e))
}

// ---- Switches ----

fn toggle(t: Toggle) -> Option<bool> {
    if let Some((key, name, on, _, default)) = registry(t) {
        let v = RegKey::predef(HKEY_CURRENT_USER).open_subkey(key).and_then(|k| k.get_value::<u32, _>(name));
        return Some(v.map_or(default, |v| v == on));
    }
    match t {
        Animations => spi_get(SPI_GETCLIENTAREAANIMATION).map(|v| v != 0),
        MouseAccel => mouse_accel().map(|v| v[2] != 0),
        // SAFETY: plain call.
        SwapButtons => Some(unsafe { GetSystemMetrics(SM_SWAPBUTTON) } != 0),
        StickyShortcut => sticky().map(|s| s.dwFlags.contains(SKF_HOTKEYACTIVE)),
        _ => {
            let mut s = SHELLSTATEA::default();
            // SAFETY: reads into a live local.
            unsafe { SHGetSetSettings(Some(&mut s), SSF_SHOWALLOBJECTS | SSF_SHOWEXTENSIONS, false) };
            let bits = s._bitfield1;
            Some(bits & if t == Hidden { 1 } else { 2 } != 0)
        }
    }
}
fn set_toggle(t: Toggle, on: bool) -> Res {
    if let Some((key, name, yes, no, _)) = registry(t) {
        let (k, _) = RegKey::predef(HKEY_CURRENT_USER).create_subkey(key).map_err(|e| e.to_string())?;
        k.set_value(name, &if on { yes } else { no }).map_err(|e| e.to_string())?;
        tell(match t {
            DarkApps | DarkWindows | Transparency => w!("ImmersiveColorSet"),
            _ => w!("TraySettings"),
        });
        return Ok(());
    }
    match t {
        Animations => spi_set(SPI_SETCLIENTAREAANIMATION, 0, on as usize),
        MouseAccel => {
            let mut v = mouse_accel().unwrap_or_default();
            if on && v[0] == 0 {
                v = [6, 10, 1]; // Windows' own thresholds
            }
            v[2] = on as i32;
            spi_set(SPI_SETMOUSE, 0, v.as_mut_ptr() as usize)
        }
        SwapButtons => spi_set(SPI_SETMOUSEBUTTONSWAP, on as u32, 0),
        StickyShortcut => {
            let mut s = sticky().ok_or("Windows doesn't say how Sticky Keys is set")?;
            s.dwFlags.0 = if on { s.dwFlags.0 | SKF_HOTKEYACTIVE.0 } else { s.dwFlags.0 & !SKF_HOTKEYACTIVE.0 };
            spi_set(SPI_SETSTICKYKEYS, s.cbSize, &raw mut s as usize)
        }
        _ => {
            let (bit, mask) = if t == Hidden { (1, SSF_SHOWALLOBJECTS) } else { (2, SSF_SHOWEXTENSIONS) };
            let mut s = SHELLSTATEA { _bitfield1: if on { bit } else { 0 }, ..Default::default() };
            // SAFETY: only the masked field is read. Open Explorer windows are told.
            unsafe { SHGetSetSettings(Some(&mut s), mask, true) };
            Ok(())
        }
    }
}
fn mouse_accel() -> Option<[i32; 3]> {
    let mut v = [0i32; 3];
    // SAFETY: this setting is three numbers.
    unsafe { SystemParametersInfoW(SPI_GETMOUSE, 0, Some(v.as_mut_ptr().cast()), Default::default()) }.ok()?;
    Some(v)
}
fn sticky() -> Option<STICKYKEYS> {
    let mut s = STICKYKEYS { cbSize: size_of::<STICKYKEYS>() as u32, ..Default::default() };
    // SAFETY: cbSize is set.
    unsafe { SystemParametersInfoW(SPI_GETSTICKYKEYS, s.cbSize, Some((&raw mut s).cast()), Default::default()) }.ok()?;
    Some(s)
}
/// For settings that are one number.
fn spi_get(what: SYSTEM_PARAMETERS_INFO_ACTION) -> Option<u32> {
    let mut v = 0u32;
    // SAFETY: only used for actions that write a 32-bit number.
    unsafe { SystemParametersInfoW(what, 0, Some((&raw mut v).cast()), Default::default()) }.ok()?;
    Some(v)
}
fn spi_set(what: SYSTEM_PARAMETERS_INFO_ACTION, n: u32, p: usize) -> Res {
    // SAFETY: `p` is a number or a live pointer, as the action wants it. Windows
    // would wait for every program to hear of it (over a second), so we tell
    // them ourselves, without waiting; that message holds no pointer.
    unsafe {
        SystemParametersInfoW(what, n, Some(p as *mut _), SPIF_UPDATEINIFILE).map_err(|e| message(&e))?;
        let _ = SendNotifyMessageW(HWND_BROADCAST, WM_SETTINGCHANGE, WPARAM(what.0 as usize), LPARAM(0));
    }
    Ok(())
}
/// Tells every window that a setting changed.
pub fn tell(area: PCWSTR) {
    let area = area.0 as isize;
    // On its own thread: each window is waited for, if only briefly.
    std::thread::spawn(move || {
        // SAFETY: the string is static.
        unsafe {
            SendMessageTimeoutW(HWND_BROADCAST, WM_SETTINGCHANGE, WPARAM(0), LPARAM(area), SMTO_ABORTIFHUNG, 300, None);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn worker() -> Worker {
        crate::win::keep_com();
        // SAFETY: test threads end with the process.
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        Worker::default()
    }

    #[test]
    fn sliders_only_send_the_newest() {
        use Change::*;
        let v = newest(vec![Volume(0, 0.1), Mute(0, true), Volume(1, 0.5), Volume(0, 0.2), Mute(0, false)]);
        assert_eq!(v, [Mute(0, true), Volume(1, 0.5), Volume(0, 0.2), Mute(0, false)]);
    }

    #[test]
    fn reads_this_pc() {
        let mut w = worker();
        let t = Instant::now();
        let mut s = w.read();
        let first = t.elapsed();
        let t = Instant::now();
        w.read();
        println!("first {first:?}, then {:?}\n{s:#?}", t.elapsed());
        assert!(s.toggles.iter().all(Option::is_some) && s.toggle(StickyShortcut).is_some());
        assert!((1..=20).contains(&s.mouse_speed.unwrap()) && s.key_delay.unwrap() <= 3);
        for x in &s.screens {
            assert!(x.modes.contains(&x.mode) && x.modes.is_sorted_by(|a, b| a > b));
            screen_mode(&x.device, Some(x.mode), CDS_TEST).unwrap();
            assert!(screen_mode(&x.device, Some(Mode { w: 123, h: 45, hz: 6 }), CDS_TEST).is_err());
        }
        assert!(s.plans.iter().filter(|p| p.2).count() <= 1);
    }

    /// A small change, looked at, and taken back at once. By hand, as below.
    #[test]
    #[ignore = "changes volume, brightness and wheel lines for a moment"]
    fn there_and_back() {
        let mut w = worker();
        let before = w.read();
        let mut pairs = vec![];
        if let Some(s) = &before.sound[0] {
            pairs.push((Change::Volume(0, (s.level - 0.05).abs()), Change::Volume(0, s.level)));
        }
        if let Some(b) = before.brightness {
            pairs.push((Change::Brightness(if b > 50 { b - 10 } else { b + 10 }), Change::Brightness(b)));
        }
        let lines = before.wheel_lines.unwrap();
        pairs.push((Change::WheelLines(lines + 1), Change::WheelLines(lines)));
        let mut worked = vec![];
        for (there, back) in pairs {
            let a = w.apply(there.clone());
            std::thread::sleep(Duration::from_millis(300));
            let changed = w.read() != before;
            let b = w.apply(back);
            println!("{there:?}: {a:?}, changed: {changed}, back: {b:?}");
            worked.push(changed);
        }
        std::thread::sleep(Duration::from_millis(300));
        let after = w.read();
        assert_eq!((after.brightness, after.wheel_lines), (before.brightness, before.wheel_lines));
        assert!((after.sound[0].as_ref().map_or(0.0, |s| s.level) - before.sound[0].as_ref().map_or(0.0, |s| s.level)).abs() < 0.01);
        assert!(worked.iter().all(|w| *w));
    }

    /// Writes to this PC, but only what is there already. By hand:
    /// `cargo test -p noctis same_again -- --ignored --nocapture`
    #[test]
    #[ignore = "writes settings of this PC (their current values)"]
    fn same_again() {
        let mut w = worker();
        let before = w.read();
        let mut all = vec![];
        for (i, s) in before.sound.iter().enumerate() {
            if let Some(s) = s {
                all.extend([Change::Volume(i, s.level), Change::Mute(i, s.muted)]);
            }
        }
        all.extend(before.brightness.map(Change::Brightness));
        all.extend(before.wireless.iter().cloned().map(Change::Wireless));
        all.extend(before.plans.iter().filter(|p| p.2).map(|p| Change::Plan(p.1)));
        all.extend(before.power_mode.map(Change::PowerMode));
        for (what, t) in before.timeouts.iter().enumerate() {
            all.extend(t.iter().enumerate().filter_map(|(source, v)| Some(Change::Timeout(what, source, (*v)?))));
        }
        all.extend(TOGGLES.iter().zip(&before.toggles).filter(|t| registry(t.0.0).is_none()).map(|(t, on)| Change::Toggle(t.0, on.unwrap())));
        all.extend([
            Change::MouseSpeed(before.mouse_speed.unwrap()),
            Change::WheelLines(before.wheel_lines.unwrap()),
            Change::KeyDelay(before.key_delay.unwrap()),
            Change::KeySpeed(before.key_speed.unwrap()),
        ]);
        for c in all {
            let t = Instant::now();
            println!("{c:?}: {:?} {:?}", w.apply(c.clone()), t.elapsed());
        }
        assert_eq!(w.read(), before);
    }
}
