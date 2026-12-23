//! Every page of Windows Settings, every Control Panel item and task, and the
//! administration tools, in one searchable list.

use crate::win::{self, Com, main_hwnd, message};
use std::path::PathBuf;
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::UI::Shell::Common::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{HSTRING, PWSTR};

#[derive(Clone, Debug)]
pub enum Open {
    /// Program or address, and arguments.
    Run(&'static str, &'static str),
    /// The shell's own id for an item, as bytes.
    Item(Vec<u8>),
}
#[derive(Clone, Debug)]
pub struct Entry {
    pub name: String,
    pub group: String,
    pub glyph: char,
    /// Where Windows has an icon for it.
    pub icon: Option<PathBuf>,
    pub open: Open,
    /// Lowercase words to search in: name, group and keywords.
    words: Vec<String>,
    name_words: usize,
}
impl Entry {
    fn new(name: &str, group: &str, keys: &str, glyph: char, icon: Option<PathBuf>, open: Open) -> Self {
        let mut words = split(name);
        let name_words = words.len();
        words.extend(split(group));
        words.extend(split(keys));
        Self { name: name.into(), group: group.into(), glyph, icon, open, words, name_words }
    }
    /// One of the many small jobs, not a whole Control Panel item.
    pub fn is_task(&self) -> bool {
        matches!(self.open, Open::Item(_)) && self.group != "Control Panel"
    }
    /// How well it fits, lower is better; `None` when a word is missing.
    fn rank(&self, query: &[String]) -> Option<usize> {
        query.iter().map(|q| self.words.iter().position(|w| w.starts_with(q.as_str()))).sum::<Option<usize>>()
            .map(|_| query.iter().filter(|q| !self.words[..self.name_words].iter().any(|w| w.starts_with(q.as_str()))).count())
    }
    pub fn run(&self) -> Result<(), String> {
        let _com = Com::new();
        match &self.open {
            Open::Run(file, args) => win::shell_execute("", file, args, None).map(drop),
            Open::Item(id) => {
                let mut info = SHELLEXECUTEINFOW {
                    cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
                    fMask: SEE_MASK_INVOKEIDLIST | SEE_MASK_FLAG_NO_UI | SEE_MASK_NOASYNC,
                    hwnd: main_hwnd(),
                    lpIDList: id.as_ptr() as *mut _,
                    nShow: SW_SHOWNORMAL.0,
                    ..Default::default()
                };
                // SAFETY: `id` is a whole id list and outlives the call.
                unsafe { ShellExecuteExW(&mut info) }.map_err(|e| message(&e))
            }
        }
    }
}

pub fn split(s: &str) -> Vec<String> {
    s.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_owned).collect()
}
/// What fits, best first: matches in the name before those in keywords.
pub fn search<'a>(all: &'a [Entry], query: &str) -> Vec<&'a Entry> {
    let q = split(query);
    if q.is_empty() {
        return vec![];
    }
    let mut v: Vec<_> = all.iter().filter_map(|e| Some((e.rank(&q)?, e))).collect();
    v.sort_by_key(|x| x.0);
    v.into_iter().map(|x| x.1).collect()
}

/// Slow (the shell reads many files): not for the UI thread.
pub fn load() -> Vec<Entry> {
    let _com = Com::new();
    let mut v = vec![];
    for (group, glyph, pages) in PAGES {
        for (name, page, keys) in *pages {
            v.push(Entry::new(name, group, &format!("{keys} settings"), *glyph, None, Open::Run(page, "")));
        }
    }
    let panel = shell_items("::{21EC2020-3AEA-1069-A2DD-08002B30309D}", |_, _| Some(("Control Panel".into(), String::new())));
    let tasks = shell_items("::{ED7BA470-8E54-465E-825C-99712043E01C}", |f, id| Some((detail(f, id, 1)?, detail(f, id, 2).unwrap_or_default())));
    v.extend(panel.unwrap_or_default());
    // Some only come with Pro editions. (Terminal is not a file in there.)
    let windows = PathBuf::from(crate::target::expand("%WINDIR%"));
    let here = |f: &str| f == "wt.exe" || windows.join("System32").join(f).exists() || windows.join(f).exists();
    v.extend(TOOLS.iter().filter(|t| here(t.2)).map(|(glyph, name, file)| Entry::new(name, "Administration tools", "admin console", *glyph, None, Open::Run(file, ""))));
    let mut tasks = tasks.unwrap_or_default();
    tasks.sort_by_cached_key(|e| (e.group.to_lowercase(), e.name.to_lowercase()));
    v.extend(tasks);
    v
}

type Group = (String, String);
/// The items of a shell folder, with the group and keywords `about` gives them.
fn shell_items(place: &str, about: impl Fn(&IShellFolder2, *const ITEMIDLIST) -> Option<Group>) -> windows::core::Result<Vec<Entry>> {
    let mut out = vec![];
    // SAFETY: COM is initialised by the caller; every id list is freed.
    unsafe {
        let item: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(format!("shell:{place}")), None)?;
        let folder: IShellFolder2 = item.BindToHandler(None, &BHID_SFObject)?;
        let base = SHGetIDListFromObject(&item)?;
        let mut all = None;
        let _ = folder.EnumObjects(main_hwnd(), (SHCONTF_FOLDERS.0 | SHCONTF_NONFOLDERS.0) as u32, &mut all);
        while let Some(all) = &all {
            let mut id = std::ptr::null_mut();
            if all.Next(std::slice::from_mut(&mut id), None).is_err() || id.is_null() {
                break;
            }
            let name = |how| {
                let mut s = STRRET::default();
                folder.GetDisplayNameOf(id, how, &mut s).ok().and_then(|_| text(&mut s, id))
            };
            if let (Some(n), Some((group, keys))) = (name(SHGDN_NORMAL), about(&folder, id)) {
                let full = ILCombine(Some(base), Some(id));
                let bytes = std::slice::from_raw_parts(full as *const u8, ILGetSize(Some(full)) as usize).to_vec();
                CoTaskMemFree(Some(full as *const _));
                out.push(Entry::new(&n, &group, &keys, '\u{E713}', name(SHGDN_FORPARSING).map(Into::into), Open::Item(bytes)));
            }
            CoTaskMemFree(Some(id as *const _));
        }
        CoTaskMemFree(Some(base as *const _));
    }
    Ok(out)
}
fn detail(f: &IShellFolder2, id: *const ITEMIDLIST, column: u32) -> Option<String> {
    let mut d = SHELLDETAILS::default();
    // SAFETY: `id` is an item of `f`.
    unsafe {
        f.GetDetailsOf(id, column, &mut d).ok()?;
        text(&raw mut d.str, id)
    }
    .filter(|s| !s.is_empty())
}
unsafe fn text(s: *mut STRRET, id: *const ITEMIDLIST) -> Option<String> {
    let mut p = PWSTR::null();
    // SAFETY: frees what `s` holds and gives us a new string to free.
    unsafe {
        StrRetToStrW(s, Some(id), &mut p).ok()?;
        let t = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const _));
        t
    }
}

pub const TOOLS: [(char, &str, &str); 24] = [
    ('\u{E772}', "Device Manager", "devmgmt.msc"),
    ('\u{EDA2}', "Disk Management", "diskmgmt.msc"),
    ('\u{E912}', "Services console", "services.msc"),
    ('\u{E7C4}', "Task Scheduler", "taskschd.msc"),
    ('\u{E7BA}', "Event Viewer", "eventvwr.msc"),
    ('\u{E716}', "Computer Management", "compmgmt.msc"),
    ('\u{E9D9}', "Resource Monitor", "resmon.exe"),
    ('\u{E9D9}', "Performance Monitor", "perfmon.msc"),
    ('\u{E9D9}', "Reliability history", "perfmon.exe"),
    ('\u{E946}', "System Information", "msinfo32.exe"),
    ('\u{E8F1}', "Registry Editor", "regedit.exe"),
    ('\u{E713}', "System Configuration", "msconfig.exe"),
    ('\u{E968}', "Network connections", "ncpa.cpl"),
    ('\u{E83D}', "Firewall rules", "wf.msc"),
    ('\u{E72E}', "Certificates", "certmgr.msc"),
    ('\u{E716}', "Shared folders", "fsmgmt.msc"),
    ('\u{E72E}', "Local security policy", "secpol.msc"),
    ('\u{E8F1}', "Group policy", "gpedit.msc"),
    ('\u{E945}', "Power options", "powercfg.cpl"),
    ('\u{E770}', "System properties", "sysdm.cpl"),
    ('\u{E74D}', "Disk Cleanup", "cleanmgr.exe"),
    ('\u{EDA2}', "Optimize drives", "dfrgui.exe"),
    ('\u{E946}', "About Windows", "winver.exe"),
    ('\u{E756}', "Terminal", "wt.exe"),
];

type Pages = &'static [(&'static str, char, &'static [(&'static str, &'static str, &'static str)])];
/// Name, address and more words to find it by. The addresses are those the
/// Settings app of Windows 11 itself knows.
pub const PAGES: Pages = &[
    ("System", '\u{E770}', &[
        ("Display", "ms-settings:display", "screen monitor resolution scale brightness"),
        ("Night light", "ms-settings:nightlight", "blue warm"),
        ("Graphics", "ms-settings:display-advancedgraphics", "gpu video card"),
        ("Advanced display", "ms-settings:display-advanced", "refresh rate hz"),
        ("HDR", "ms-settings:display-hdr", "color"),
        ("Sound", "ms-settings:sound", "volume speaker microphone audio output input"),
        ("Volume mixer", "ms-settings:apps-volume", "sound app audio"),
        ("Notifications", "ms-settings:notifications", "banner do not disturb"),
        ("Focus", "ms-settings:quiethours", "do not disturb quiet"),
        ("Power and battery", "ms-settings:powersleep", "sleep energy saver"),
        ("Storage", "ms-settings:storagesense", "disk space free cleanup"),
        ("Cleanup recommendations", "ms-settings:storagerecommendations", "disk space temporary files"),
        ("Where new content is saved", "ms-settings:savelocations", "storage default drive"),
        ("Disks and volumes", "ms-settings:disksandvolumes", "partition format drive"),
        ("Nearby sharing", "ms-settings:crossdevice", "share bluetooth"),
        ("Multitasking", "ms-settings:multitasking", "snap desktops alt tab windows"),
        ("Activation", "ms-settings:activation", "license product key"),
        ("Troubleshoot", "ms-settings:troubleshoot", "fix problem repair"),
        ("Recovery", "ms-settings:recovery", "reset pc restore advanced startup"),
        ("Projecting to this PC", "ms-settings:project", "wireless display cast miracast"),
        ("Remote Desktop", "ms-settings:remotedesktop", "rdp connect"),
        ("Clipboard", "ms-settings:clipboard", "history copy paste sync"),
        ("Optional features", "ms-settings:optionalfeatures", "install add windows"),
        ("For developers", "ms-settings:developers", "developer mode"),
        ("About this PC", "ms-settings:about", "computer name rename version specifications ram"),
    ]),
    ("Bluetooth and devices", '\u{E702}', &[
        ("Bluetooth", "ms-settings:bluetooth", "pair wireless headphones"),
        ("Devices", "ms-settings:connecteddevices", "usb connected"),
        ("Printers and scanners", "ms-settings:printers", "print scan"),
        ("Phone Link", "ms-settings:mobile-devices", "android iphone mobile"),
        ("Cameras", "ms-settings:camera", "webcam"),
        ("Mouse", "ms-settings:mousetouchpad", "pointer speed scroll wheel button"),
        ("Touchpad", "ms-settings:devices-touchpad", "gestures scroll"),
        ("Pen and Windows Ink", "ms-settings:pen", "stylus"),
        ("AutoPlay", "ms-settings:autoplay", "usb card cd"),
        ("USB", "ms-settings:usb", "charging"),
    ]),
    ("Network and internet", '\u{E968}', &[
        ("Network status", "ms-settings:network-status", "internet connection"),
        ("Wi-Fi", "ms-settings:network-wifi", "wireless wlan password"),
        ("Known Wi-Fi networks", "ms-settings:network-wifisettings", "forget wlan"),
        ("Ethernet", "ms-settings:network-ethernet", "cable lan ip address dns"),
        ("VPN", "ms-settings:network-vpn", "private"),
        ("Mobile hotspot", "ms-settings:network-mobilehotspot", "share internet tethering"),
        ("Airplane mode", "ms-settings:network-airplanemode", "flight radio"),
        ("Proxy", "ms-settings:network-proxy", "server"),
        ("Advanced network settings", "ms-settings:network-advancedsettings", "adapter reset"),
        ("Advanced sharing", "ms-settings:network-advancedsharing", "file printer discovery"),
        ("Data usage", "ms-settings:datausage", "limit traffic"),
    ]),
    ("Personalization", '\u{E771}', &[
        ("Background", "ms-settings:personalization-background", "wallpaper picture desktop slideshow"),
        ("Colors", "ms-settings:colors", "dark light mode accent transparency"),
        ("Themes", "ms-settings:themes", "desktop icons cursor"),
        ("Dynamic lighting", "ms-settings:personalization-lighting", "rgb keyboard"),
        ("Lock screen", "ms-settings:lockscreen", "picture screen saver"),
        ("Text input", "ms-settings:personalization-textinput", "touch keyboard"),
        ("Start", "ms-settings:personalization-start", "menu recent apps"),
        ("Taskbar", "ms-settings:taskbar", "icons widgets search alignment tray"),
        ("Fonts", "ms-settings:fonts", "typeface install"),
        ("Device usage", "ms-settings:deviceusage", "gaming school creativity"),
    ]),
    ("Apps", '\u{E71D}', &[
        ("Installed apps (Settings)", "ms-settings:appsfeatures", "uninstall remove program repair"),
        ("Default apps", "ms-settings:defaultapps", "browser open with file type"),
        ("Apps for websites", "ms-settings:appsforwebsites", "link"),
        ("Offline maps", "ms-settings:maps", "download"),
        ("Video playback", "ms-settings:videoplayback", "hdr"),
        ("Startup apps", "ms-settings:startupapps", "boot login autostart"),
    ]),
    ("Accounts", '\u{E77B}', &[
        ("Your info", "ms-settings:yourinfo", "account picture microsoft administrator"),
        ("Email and accounts", "ms-settings:emailandaccounts", "mail calendar"),
        ("Sign-in options", "ms-settings:signinoptions", "password pin fingerprint face hello"),
        ("Passkeys", "ms-settings:savedpasskeys", "password sign in"),
        ("Family", "ms-settings:family-group", "child parental control"),
        ("Other users", "ms-settings:otherusers", "add account"),
        ("Windows Backup", "ms-settings:backup", "onedrive sync"),
        ("Access work or school", "ms-settings:workplace", "domain company join"),
    ]),
    ("Time and language", '\u{E775}', &[
        ("Date and time", "ms-settings:dateandtime", "clock time zone"),
        ("Language and region", "ms-settings:regionlanguage", "keyboard layout country format"),
        ("Regional format", "ms-settings:regionformatting", "date number currency"),
        ("Typing", "ms-settings:typing", "autocorrect suggestions spelling"),
        ("Speech", "ms-settings:speech", "voice microphone"),
    ]),
    ("Gaming", '\u{E7FC}', &[
        ("Game Bar", "ms-settings:gaming-gamebar", "xbox controller"),
        ("Captures", "ms-settings:gaming-gamedvr", "record screen video"),
        ("Game Mode", "ms-settings:gaming-gamemode", "performance"),
    ]),
    ("Accessibility", '\u{E776}', &[
        ("Text size and display", "ms-settings:easeofaccess-display", "bigger larger"),
        ("Visual effects", "ms-settings:easeofaccess-visualeffects", "animation scroll bars transparency"),
        ("Mouse pointer and touch", "ms-settings:easeofaccess-mousepointer", "cursor size color"),
        ("Text cursor", "ms-settings:easeofaccess-cursor", "indicator thickness"),
        ("Magnifier", "ms-settings:easeofaccess-magnifier", "zoom"),
        ("Color filters", "ms-settings:easeofaccess-colorfilter", "color blind grayscale"),
        ("Contrast themes", "ms-settings:easeofaccess-highcontrast", "high contrast"),
        ("Narrator", "ms-settings:easeofaccess-narrator", "screen reader"),
        ("Accessible audio", "ms-settings:easeofaccess-audio", "mono flash hearing"),
        ("Captions", "ms-settings:easeofaccess-closedcaptioning", "subtitles live"),
        ("Voice access", "ms-settings:easeofaccess-speechrecognition", "dictation speech"),
        ("Accessible keyboard", "ms-settings:easeofaccess-keyboard", "sticky filter toggle keys on-screen print screen"),
        ("Mouse keys", "ms-settings:easeofaccess-mouse", "numeric keypad"),
        ("Eye control", "ms-settings:easeofaccess-eyecontrol", "tracker"),
    ]),
    ("Privacy and security", '\u{E72E}', &[
        ("Windows Security", "ms-settings:windowsdefender", "virus antivirus defender firewall malware"),
        ("Find my device", "ms-settings:findmydevice", "lost laptop"),
        ("Device encryption", "ms-settings:deviceencryption", "bitlocker"),
        ("General privacy", "ms-settings:privacy-general", "advertising id tracking"),
        ("Speech privacy", "ms-settings:privacy-speech", "online recognition"),
        ("Inking and typing privacy", "ms-settings:privacy-speechtyping", "dictionary"),
        ("Diagnostics and feedback", "ms-settings:privacy-feedback", "telemetry data"),
        ("Activity history", "ms-settings:privacy-activityhistory", "timeline"),
        ("Search permissions", "ms-settings:search-permissions", "history safe search"),
        ("Searching Windows", "ms-settings:cortana-windowssearch", "index indexing files"),
        ("Location access", "ms-settings:privacy-location", "gps permission"),
        ("Camera access", "ms-settings:privacy-webcam", "permission webcam"),
        ("Microphone access", "ms-settings:privacy-microphone", "permission"),
        ("Voice activation", "ms-settings:privacy-voiceactivation", "listen"),
        ("Notification access", "ms-settings:privacy-notifications", "permission"),
        ("Account info access", "ms-settings:privacy-accountinfo", "permission"),
        ("Contacts access", "ms-settings:privacy-contacts", "permission"),
        ("Calendar access", "ms-settings:privacy-calendar", "permission"),
        ("App diagnostics", "ms-settings:privacy-appdiagnostics", "permission"),
        ("Radio control", "ms-settings:privacy-radios", "bluetooth wifi permission"),
        ("Documents access", "ms-settings:privacy-documents", "permission"),
        ("Downloads access", "ms-settings:privacy-downloadsfolder", "permission"),
        ("Pictures access", "ms-settings:privacy-pictures", "permission"),
        ("Videos access", "ms-settings:privacy-videos", "permission"),
        ("File system access", "ms-settings:privacy-broadfilesystemaccess", "permission"),
    ]),
    ("Windows Update", '\u{E895}', &[
        ("Windows Update", "ms-settings:windowsupdate", "check install patch"),
        ("Update history", "ms-settings:windowsupdate-history", "installed patch"),
        ("Uninstall updates", "ms-settings:windowsupdate-uninstallupdates", "remove patch"),
        ("Optional updates", "ms-settings:windowsupdate-optionalupdates", "driver"),
        ("Active hours", "ms-settings:windowsupdate-activehours", "restart"),
        ("Update options", "ms-settings:windowsupdate-options", "advanced pause"),
        ("Delivery optimization", "ms-settings:delivery-optimization", "bandwidth download"),
        ("Windows Insider Program", "ms-settings:windowsinsider", "preview beta"),
    ]),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_by_name_first_and_by_any_word() {
        let e = |n: &str, k: &str| Entry::new(n, "Group", k, ' ', None, Open::Run("", ""));
        let all = [e("Colors", "dark mode"), e("Dark things", ""), e("Mouse", "pointer")];
        let names = |q: &str| search(&all, q).iter().map(|e| e.name.clone()).collect::<Vec<_>>();
        assert_eq!(names("dark"), ["Dark things", "Colors"]);
        assert_eq!(names("MODE, dar"), ["Colors"]);
        assert_eq!(names("ouse"), Vec::<String>::new());
        assert_eq!(names("group").len(), 3);
        assert!(names(" ").is_empty());
    }

    #[test]
    fn loads_what_windows_has() {
        let t = std::time::Instant::now();
        let v = load();
        let mut n = std::collections::BTreeMap::new();
        v.iter().for_each(|e| *n.entry(e.group.clone()).or_insert(0) += 1);
        println!("{} in {:?}: {n:?}", v.len(), t.elapsed());
        assert!(n["Control Panel"] > 5 && v.iter().filter(|e| matches!(e.open, Open::Item(_))).count() > 50);
        let mut pages: Vec<_> = PAGES.iter().flat_map(|g| g.2).map(|p| p.1).collect();
        let all = pages.len();
        pages.sort();
        pages.dedup();
        assert_eq!(pages.len(), all);
        assert!(!search(&v, "mouse").is_empty() && !search(&v, "uninstall").is_empty());
    }
}
