//! Small safe wrappers over the Win32 calls used all over the app.

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicIsize, Ordering};
use windows::Win32::Foundation::*;
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Time::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, PWSTR, w};

/// The main window, for dialogs and the clipboard. 0 until it exists.
pub static MAIN_WINDOW: AtomicIsize = AtomicIsize::new(0);
pub fn main_hwnd() -> HWND {
    HWND(MAIN_WINDOW.load(Ordering::Relaxed) as *mut _)
}

pub fn wide(s: impl AsRef<OsStr>) -> Vec<u16> {
    s.as_ref().encode_wide().chain([0]).collect()
}
pub fn from_wide(s: &[u16]) -> String {
    let end = s.iter().position(|c| *c == 0).unwrap_or(s.len());
    String::from_utf16_lossy(&s[..end])
}
/// Windows' own message for an error, without the HRESULT noise.
pub fn message(e: &windows::core::Error) -> String {
    let m = e.message();
    if m.is_empty() { format!("Windows error {:#010x}", e.code().0) } else { m }
}

/// Where the pointer is in our window, and the keys held, asked from Windows itself.
pub fn pointer_and_keys(scale: f32) -> (eframe::egui::Pos2, eframe::egui::Modifiers) {
    use windows::Win32::Graphics::Gdi::ScreenToClient;
    use windows::Win32::UI::Input::KeyboardAndMouse::*;
    let mut p = POINT::default();
    let down = |k: VIRTUAL_KEY| unsafe { GetAsyncKeyState(k.0 as i32) } < 0;
    // SAFETY: writes to a live local.
    unsafe {
        let _ = GetCursorPos(&mut p);
        let _ = ScreenToClient(main_hwnd(), &mut p);
    }
    let ctrl = down(VK_CONTROL);
    (
        eframe::egui::pos2(p.x as f32 / scale, p.y as f32 / scale),
        eframe::egui::Modifiers { ctrl, command: ctrl, shift: down(VK_SHIFT), alt: down(VK_MENU), mac_cmd: false },
    )
}

pub fn set_wallpaper(path: &Path) -> Result<(), String> {
    let p = wide(path);
    // SAFETY: the string outlives the call.
    unsafe { SystemParametersInfoW(SPI_SETDESKWALLPAPER, 0, Some(p.as_ptr() as *mut _), SPIF_UPDATEINIFILE | SPIF_SENDCHANGE) }
        .map_err(|e| message(&e))
}

/// Closes the handle when dropped.
pub struct Owned(pub HANDLE);
impl Drop for Owned {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: we own the handle and nothing uses it afterwards.
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}
// SAFETY: kernel handles may be used from any thread.
unsafe impl Send for Owned {}
unsafe impl Sync for Owned {}

/// Keeps COM running until the program ends. Some Windows objects are kept
/// between threads; they would point nowhere once the last thread using COM ends.
pub fn keep_com() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        // SAFETY: plain call; it is meant to last, so the cookie isn't needed.
        let _ = unsafe { CoIncrementMTAUsage() };
    });
}

/// COM for the current thread, single-threaded apartment.
pub struct Com;
impl Com {
    pub fn new() -> Self {
        // SAFETY: balanced by CoUninitialize in Drop on the same thread (not Send).
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
        }
        Self
    }
}
impl Drop for Com {
    fn drop(&mut self) {
        unsafe { CoUninitialize() }
    }
}

/// FILETIME ticks (100 ns since 1601, UTC) as local "2026-12-23 14:05".
pub fn format_time(ticks: u64) -> String {
    if ticks == 0 {
        return String::new();
    }
    let ft = FILETIME { dwLowDateTime: ticks as u32, dwHighDateTime: (ticks >> 32) as u32 };
    let (mut utc, mut local) = (SYSTEMTIME::default(), SYSTEMTIME::default());
    // SAFETY: all pointers are to live locals.
    unsafe {
        if FileTimeToSystemTime(&ft, &mut utc).is_err()
            || SystemTimeToTzSpecificLocalTime(None, &utc, &mut local).is_err()
        {
            return String::new();
        }
    }
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}",
        local.wYear, local.wMonth, local.wDay, local.wHour, local.wMinute
    )
}

pub fn format_size(b: u64) -> String {
    const U: [&str; 6] = ["B", "KB", "MB", "GB", "TB", "PB"];
    let (mut v, mut i) = (b as f64, 0);
    while v >= 1000.0 && i < U.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    match i {
        0 => format!("{b} B"),
        _ if v < 10.0 => format!("{v:.2} {}", U[i]),
        _ if v < 100.0 => format!("{v:.1} {}", U[i]),
        _ => format!("{v:.0} {}", U[i]),
    }
}

/// "PNG File", "Text Document"… as Windows names the extension.
pub fn type_name(ext: &str, is_dir: bool) -> String {
    let name = if is_dir { "folder".to_owned() } else { format!("x.{ext}") };
    let name = wide(name);
    let attrs = if is_dir { FILE_ATTRIBUTE_DIRECTORY } else { FILE_ATTRIBUTE_NORMAL };
    let mut info = SHFILEINFOW::default();
    // SAFETY: `name` is NUL-terminated and `info` outlives the call.
    unsafe {
        SHGetFileInfoW(
            PCWSTR(name.as_ptr()),
            attrs,
            Some(&mut info),
            size_of::<SHFILEINFOW>() as u32,
            SHGFI_TYPENAME | SHGFI_USEFILEATTRIBUTES,
        );
    }
    from_wide(&info.szTypeName)
}

#[derive(Clone, Debug, PartialEq)]
pub struct Drive {
    pub root: PathBuf,
    pub label: String,
    pub total: u64,
    pub free: u64,
    pub kind: DriveKind,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum DriveKind {
    Fixed,
    Removable,
    Network,
    Optical,
}

/// Can block on sleeping disks and offline shares: call it off the UI thread.
pub fn drives() -> Vec<Drive> {
    // SAFETY: no arguments.
    let mask = unsafe { GetLogicalDrives() };
    (0..26u8)
        .filter(|i| mask & (1 << i) != 0)
        .filter_map(|i| {
            let letter = (b'A' + i) as char;
            let root = format!("{letter}:\\");
            let w = wide(&root);
            let p = PCWSTR(w.as_ptr());
            let mut label = [0u16; 128];
            let (mut total, mut free) = (0, 0);
            // SAFETY: buffers and the NUL-terminated root outlive the calls.
            let kind = unsafe {
                let kind = match GetDriveTypeW(p) {
                    2 => DriveKind::Removable,
                    3 | 6 => DriveKind::Fixed,
                    4 => DriveKind::Network,
                    5 => DriveKind::Optical,
                    _ => return None,
                };
                let _ = GetVolumeInformationW(p, Some(&mut label), None, None, None, None);
                let _ = GetDiskFreeSpaceExW(p, None, Some(&mut total), Some(&mut free));
                kind
            };
            let mut label = from_wide(&label);
            if label.is_empty() {
                label = match kind {
                    DriveKind::Fixed => "Local Disk",
                    DriveKind::Removable => "Removable",
                    DriveKind::Network => "Network Drive",
                    DriveKind::Optical => "Disc Drive",
                }
                .into();
            }
            Some(Drive { root: root.into(), label, total, free, kind })
        })
        .collect()
}

/// Desktop, Downloads… where they really are (OneDrive may have moved them).
pub fn known_folders() -> Vec<(&'static str, char, PathBuf)> {
    [
        ("Desktop", '\u{E8FC}', &FOLDERID_Desktop),
        ("Downloads", '\u{E896}', &FOLDERID_Downloads),
        ("Documents", '\u{E8A5}', &FOLDERID_Documents),
        ("Pictures", '\u{E8B9}', &FOLDERID_Pictures),
        ("Music", '\u{E8D6}', &FOLDERID_Music),
        ("Videos", '\u{E714}', &FOLDERID_Videos),
    ]
    .into_iter()
    .filter_map(|(name, icon, id)| known_folder(id).map(|p| (name, icon, p)))
    .collect()
}

pub fn known_folder(id: &windows::core::GUID) -> Option<PathBuf> {
    // SAFETY: the returned string is freed exactly once, after it was copied.
    unsafe {
        let p: PWSTR = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const _));
        s.map(PathBuf::from)
    }
}

/// Runs a shell verb: "open", "openas" (Open with), "properties", "runas"…
/// `Ok(false)`: the user said no, for example to the administrator question.
pub fn shell_execute(
    verb: &str,
    file: impl AsRef<OsStr>,
    args: &str,
    dir: Option<&Path>,
) -> Result<bool, String> {
    let (verb, file, args) = (wide(verb), wide(file), wide(args));
    let dir = dir.map(wide);
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_INVOKEIDLIST | SEE_MASK_FLAG_NO_UI | SEE_MASK_NOASYNC,
        hwnd: main_hwnd(),
        lpVerb: PCWSTR(verb.as_ptr()),
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: PCWSTR(args.as_ptr()),
        lpDirectory: dir.as_ref().map_or(PCWSTR::null(), |d| PCWSTR(d.as_ptr())),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    // SAFETY: every string outlives the call.
    match unsafe { ShellExecuteExW(&mut info) } {
        Ok(()) => Ok(true),
        Err(e) if e.code() == ERROR_CANCELLED.to_hresult() => Ok(false),
        Err(e) => Err(message(&e)),
    }
}

/// Opens a file with its default program, off the UI thread (it can take seconds).
pub fn open_file(path: &Path, report: impl FnOnce(String) + Send + 'static) {
    let path = path.to_owned();
    std::thread::spawn(move || {
        let _com = Com::new();
        // An empty verb means the type's default one.
        let r = shell_execute("", &path, "", path.parent())
            .or_else(|_| shell_execute("openas", &path, "", path.parent()));
        if let Err(e) = r {
            report(format!("Can't open {}: {e}", path.display()));
        }
    });
}

/// The Properties sheet lives on the thread that opened it, so it gets its own
/// thread with a message loop.
pub fn show_properties(path: &Path) {
    let path = path.to_owned();
    std::thread::spawn(move || {
        let _com = Com::new();
        if shell_execute("properties", &path, "", None).is_err() {
            return;
        }
        let me = unsafe { windows::Win32::System::Threading::GetCurrentThreadId() };
        let started = std::time::Instant::now();
        let mut msg = MSG::default();
        loop {
            // SAFETY: a plain message pump for windows of this thread.
            unsafe {
                while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    if !IsDialogMessageW(GetForegroundWindow(), &msg).as_bool() {
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                }
                let mut open = false;
                let _ = EnumThreadWindows(
                    me,
                    Some(any_visible),
                    LPARAM(&mut open as *mut bool as isize),
                );
                if !open && started.elapsed().as_secs() > 5 {
                    return;
                }
                MsgWaitForMultipleObjects(None, false, 300, QS_ALLINPUT);
            }
        }
    });
}
unsafe extern "system" fn any_visible(h: HWND, out: LPARAM) -> windows::core::BOOL {
    // SAFETY: `out` is the `&mut bool` passed to EnumThreadWindows above.
    unsafe {
        if IsWindowVisible(h).as_bool() {
            *(out.0 as *mut bool) = true;
            return false.into();
        }
    }
    true.into()
}

/// Terminal in `dir`: Windows Terminal when installed, else PowerShell.
pub fn open_terminal(dir: &Path) -> Result<(), String> {
    // The folder goes in as the working directory, never into the command line: a
    // ";" in its name would start another command there.
    shell_execute("open", "wt.exe", "-d .", Some(dir))
        .or_else(|_| shell_execute("open", "powershell.exe", "-NoExit", Some(dir)))
        .map(drop)
}

/// Black-blue title bar, matching the theme.
pub fn style_title_bar(hwnd: HWND) {
    use windows::Win32::Graphics::Dwm::*;
    let set = |attr, v: u32| unsafe {
        // SAFETY: each attribute used here takes a 4-byte value.
        let _ = DwmSetWindowAttribute(hwnd, attr, &v as *const u32 as *const _, 4);
    };
    let rgb = |c: eframe::egui::Color32| {
        c.r() as u32 | (c.g() as u32) << 8 | (c.b() as u32) << 16
    };
    set(DWMWA_USE_IMMERSIVE_DARK_MODE, 1);
    set(DWMWA_CAPTION_COLOR, rgb(noctis_shell::theme::BG));
    set(DWMWA_BORDER_COLOR, rgb(noctis_shell::theme::LINE));
    set(DWMWA_TEXT_COLOR, rgb(noctis_shell::theme::MUTED));
}

/// This account's number, as Windows writes it in paths and the registry.
pub fn own_sid() -> Option<String> {
    use windows::Win32::Security::{Authorization::ConvertSidToStringSidW, *};
    use windows::Win32::System::Threading::*;
    // SAFETY: the buffer is aligned and as long as stated; the text is freed after copying.
    unsafe {
        let mut t = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut t).ok()?;
        let t = Owned(t);
        let (mut buf, mut n) = ([0u64; 32], 0);
        GetTokenInformation(t.0, TokenUser, Some(buf.as_mut_ptr().cast()), size_of_val(&buf) as u32, &mut n).ok()?;
        let mut p = windows::core::PWSTR::null();
        ConvertSidToStringSidW((*(buf.as_ptr() as *const TOKEN_USER)).User.Sid, &mut p).ok()?;
        let s = p.to_string().ok();
        let _ = LocalFree(Some(HLOCAL(p.0.cast())));
        s
    }
}

/// Switches on a right this program has but isn't using.
pub fn enable_privilege(name: PCWSTR) {
    use windows::Win32::Security::*;
    use windows::Win32::System::Threading::*;
    // SAFETY: the token is closed by `Owned`; the struct is fully set.
    unsafe {
        let mut t = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY, &mut t).is_err() {
            return;
        }
        let t = Owned(t);
        let mut p = TOKEN_PRIVILEGES { PrivilegeCount: 1, ..Default::default() };
        p.Privileges[0].Attributes = SE_PRIVILEGE_ENABLED;
        if LookupPrivilegeValueW(None, name, &mut p.Privileges[0].Luid).is_ok() {
            let _ = AdjustTokenPrivileges(t.0, false, Some(&p), 0, None, None);
        }
    }
}

/// Starts a program without a window and waits for its exit code. `None`: the
/// user said no to administrator rights.
pub fn run_and_wait(verb: &str, file: impl AsRef<OsStr>, args: &str) -> Result<Option<u32>, String> {
    use windows::Win32::System::Threading::*;
    let (verb, file, args) = (wide(verb), wide(file), wide(args));
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_FLAG_NO_UI | SEE_MASK_NOASYNC,
        hwnd: main_hwnd(),
        lpVerb: PCWSTR(verb.as_ptr()),
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: PCWSTR(args.as_ptr()),
        nShow: SW_HIDE.0,
        ..Default::default()
    };
    // SAFETY: every string outlives the call; the process handle is ours.
    unsafe {
        match ShellExecuteExW(&mut info) {
            Ok(()) => {}
            Err(e) if e.code() == ERROR_CANCELLED.to_hresult() => return Ok(None),
            Err(e) => return Err(message(&e)),
        }
        if info.hProcess.is_invalid() {
            return Err("Windows started nothing".into());
        }
        let p = Owned(info.hProcess);
        WaitForSingleObject(p.0, INFINITE);
        let mut code = 0;
        GetExitCodeProcess(p.0, &mut code).map_err(|e| message(&e))?;
        Ok(Some(code))
    }
}

pub fn is_elevated() -> bool {
    use windows::Win32::Security::*;
    use windows::Win32::System::Threading::*;
    let mut token = HANDLE::default();
    let mut e = TOKEN_ELEVATION::default();
    let mut n = 0;
    // SAFETY: the buffer is exactly the size this class returns.
    unsafe {
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return false;
        }
        let token = Owned(token);
        GetTokenInformation(
            token.0,
            TokenElevation,
            Some(&mut e as *mut _ as *mut _),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut n,
        )
        .is_ok()
            && e.TokenIsElevated != 0
    }
}

pub fn error_box(text: &str) {
    let t = wide(text);
    // SAFETY: NUL-terminated strings that outlive the call.
    unsafe {
        MessageBoxW(None, PCWSTR(t.as_ptr()), w!("Noctis"), MB_OK | MB_ICONERROR);
    }
}

/// Calls `changed` whenever something in `dir` changes, until dropped.
pub struct Watcher {
    stop: std::sync::Arc<Owned>,
}
impl Watcher {
    pub fn new(dir: &Path, changed: impl Fn() + Send + 'static) -> Option<Self> {
        use windows::Win32::System::Threading::*;
        let dir = wide(dir);
        // SAFETY: the event is owned by the Arc shared with the thread.
        let stop = std::sync::Arc::new(Owned(
            unsafe { CreateEventW(None, true, false, None) }.ok()?,
        ));
        let stop2 = stop.clone();
        std::thread::spawn(move || {
            // SAFETY: both handles stay valid until this thread is done with them.
            unsafe {
                let Ok(h) = FindFirstChangeNotificationW(
                    PCWSTR(dir.as_ptr()),
                    false,
                    FILE_NOTIFY_CHANGE_FILE_NAME
                        | FILE_NOTIFY_CHANGE_DIR_NAME
                        | FILE_NOTIFY_CHANGE_SIZE
                        | FILE_NOTIFY_CHANGE_LAST_WRITE
                        | FILE_NOTIFY_CHANGE_ATTRIBUTES,
                ) else {
                    return;
                };
                while WaitForMultipleObjects(&[stop2.0, h], false, INFINITE).0 == 1 {
                    // Let a burst of changes settle, then report it once.
                    if WaitForSingleObject(stop2.0, 200) == WAIT_OBJECT_0 {
                        break;
                    }
                    changed();
                    if FindNextChangeNotification(h).is_err() {
                        break;
                    }
                }
                let _ = FindCloseChangeNotification(h);
            }
        });
        Some(Self { stop })
    }
}
impl Drop for Watcher {
    fn drop(&mut self) {
        // SAFETY: the event is still owned by `self.stop`.
        unsafe {
            let _ = windows::Win32::System::Threading::SetEvent(self.stop.0);
        }
    }
}

/// `"C:\a b\x.exe" -y` into program and arguments. Paths with spaces are often
/// not quoted: then the shortest start that is a program counts.
pub fn split_command(cmd: &str) -> (String, String) {
    let c = crate::target::expand(cmd.trim());
    if let Some(r) = c.strip_prefix('"') {
        let (f, a) = r.split_once('"').unwrap_or((r, ""));
        return (f.into(), a.trim().into());
    }
    if Path::new(&c).exists() {
        return (c, String::new());
    }
    let is_program = |p: &str| Path::new(p).is_file() || p.contains('\\') && Path::new(&format!("{p}.exe")).is_file();
    let at = c.match_indices(' ').map(|(i, _)| i).find(|i| is_program(&c[..*i])).or_else(|| c.find(' '));
    match at {
        Some(i) => (c[..i].into(), c[i..].trim().into()),
        None => (c, String::new()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sizes_read_like_explorer() {
        assert_eq!(format_size(0), "0 B");
        assert_eq!(format_size(999), "999 B");
        assert_eq!(format_size(1536), "1.50 KB");
        assert_eq!(format_size(5 << 30), "5.00 GB");
        assert_eq!(format_size(u64::MAX), "16384 PB");
    }
    #[test]
    fn finds_the_system_drive() {
        let d = drives();
        let c = d.iter().find(|d| d.root == Path::new("C:\\")).unwrap();
        assert!(c.total > c.free && c.free > 0);
    }
    #[test]
    fn watcher_reports_a_new_file() {
        let dir = std::env::temp_dir().join(format!("noctis-watch-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let w = Watcher::new(&dir, move || { let _ = tx.send(()); }).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(200));
        std::fs::write(dir.join("a.txt"), "x").unwrap();
        assert!(rx.recv_timeout(std::time::Duration::from_secs(5)).is_ok());
        drop(w);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
