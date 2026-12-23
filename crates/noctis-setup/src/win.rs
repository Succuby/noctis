//! The few Windows calls the installer needs.

use std::io;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use windows::Win32::Foundation::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Diagnostics::ToolHelp::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, GUID, Interface, PCWSTR, PWSTR};

fn wide(s: impl AsRef<std::ffi::OsStr>) -> Vec<u16> {
    s.as_ref().encode_wide().chain([0]).collect()
}
fn from_wide(buf: &[u16]) -> PathBuf {
    let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    std::ffi::OsString::from_wide(&buf[..n]).into()
}

pub fn known_folder(id: &GUID) -> io::Result<PathBuf> {
    // SAFETY: the returned string is copied, then freed as documented.
    unsafe {
        let p = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None)?;
        let path = from_wide(p.as_wide());
        CoTaskMemFree(Some(p.0 as _));
        Ok(path)
    }
}

/// COM for the current thread, for as long as this lives.
struct Com(bool);
impl Com {
    fn new() -> Self {
        // SAFETY: balanced in Drop when it succeeded.
        Self(unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok())
    }
}
impl Drop for Com {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() }
        }
    }
}

pub fn write_shortcut(lnk: &Path, target: &Path, args: &str, about: &str) -> io::Result<()> {
    let _com = Com::new();
    let (target_w, args, about, lnk) = (wide(target), wide(args), wide(about), wide(lnk));
    // SAFETY: every string is NUL-terminated and outlives the calls.
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        link.SetPath(PCWSTR(target_w.as_ptr()))?;
        link.SetArguments(PCWSTR(args.as_ptr()))?;
        link.SetDescription(PCWSTR(about.as_ptr()))?;
        link.SetIconLocation(PCWSTR(target_w.as_ptr()), 0)?;
        link.cast::<IPersistFile>()?.Save(PCWSTR(lnk.as_ptr()), true)?;
    }
    Ok(())
}

pub fn shortcut_target(lnk: &Path) -> Option<PathBuf> {
    if !lnk.is_file() {
        return None;
    }
    let _com = Com::new();
    let lnk = wide(lnk);
    let mut buf = [0u16; 1024];
    // SAFETY: as above; the buffer's length is passed with it.
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        link.cast::<IPersistFile>().ok()?.Load(PCWSTR(lnk.as_ptr()), STGM_READ).ok()?;
        link.GetPath(&mut buf, std::ptr::null_mut(), SLGP_RAWPATH.0 as u32).ok()?;
    }
    Some(from_wide(&buf))
}

struct Owned(HANDLE);
impl Drop for Owned {
    fn drop(&mut self) {
        // SAFETY: only ever holds a handle we opened.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

pub struct Process {
    pub pid: u32,
    /// It shows a window the user could close.
    pub has_window: bool,
}

/// Running programs whose exe satisfies `want`.
pub fn processes(want: impl Fn(&Path) -> bool) -> Vec<Process> {
    let mut found = vec![];
    // SAFETY: plain snapshot walk; the entry's size is set as required.
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0).map(Owned) else {
            return found;
        };
        let mut e =
            PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut more = Process32FirstW(snap.0, &mut e).is_ok();
        while more {
            if image_of(e.th32ProcessID).is_some_and(|p| want(&p)) {
                let pid = e.th32ProcessID;
                let has_window = threads(pid).into_iter().any(shows_window);
                found.push(Process { pid, has_window });
            }
            more = Process32NextW(snap.0, &mut e).is_ok();
        }
    }
    found
}

fn image_of(pid: u32) -> Option<PathBuf> {
    let mut buf = [0u16; 1024];
    let mut n = buf.len() as u32;
    // SAFETY: the buffer's length is passed with it.
    unsafe {
        let p = Owned(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?);
        let out = PWSTR(buf.as_mut_ptr());
        QueryFullProcessImageNameW(p.0, PROCESS_NAME_WIN32, out, &mut n).ok()?;
    }
    Some(from_wide(&buf[..n as usize]))
}

fn threads(pid: u32) -> Vec<u32> {
    let mut found = vec![];
    // SAFETY: as in `processes`.
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0).map(Owned) else {
            return found;
        };
        let mut e =
            THREADENTRY32 { dwSize: size_of::<THREADENTRY32>() as u32, ..Default::default() };
        let mut more = Thread32First(snap.0, &mut e).is_ok();
        while more {
            if e.th32OwnerProcessID == pid {
                found.push(e.th32ThreadID);
            }
            more = Thread32Next(snap.0, &mut e).is_ok();
        }
    }
    found
}

fn shows_window(thread: u32) -> bool {
    unsafe extern "system" fn each(w: HWND, seen: LPARAM) -> BOOL {
        // SAFETY: `seen` is the bool below, alive for the whole enumeration.
        unsafe {
            if IsWindowVisible(w).as_bool() {
                *(seen.0 as *mut bool) = true;
                return false.into();
            }
        }
        true.into()
    }
    let mut seen = false;
    let _ = unsafe { EnumThreadWindows(thread, Some(each), LPARAM(&raw mut seen as isize)) };
    seen
}

/// Asks a windowless program to leave its message loop, and waits until it has.
/// It exits by itself; nothing is terminated.
pub fn ask_to_quit(pid: u32) -> bool {
    // SAFETY: the handle is owned; posting a thread message passes no pointers.
    unsafe {
        let Ok(p) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid).map(Owned) else { return false };
        for t in threads(pid) {
            let _ = PostThreadMessageW(t, WM_QUIT, WPARAM(0), LPARAM(0));
        }
        WaitForSingleObject(p.0, 5000) == WAIT_OBJECT_0
    }
}

/// So that `--quiet` can print to the console it was started from.
pub fn use_parent_console() {
    use windows::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};
    let _ = unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
}
