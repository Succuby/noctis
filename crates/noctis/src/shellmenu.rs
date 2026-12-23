//! The full Windows context menu, shown by a helper process (`--shell-menu`):
//! a crashing shell extension takes the helper down, not the app.

use crate::win::wide;
use std::cell::RefCell;
use std::path::PathBuf;
use windows::Win32::Foundation::*;
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Ole::{OleFlushClipboard, OleInitialize, OleUninitialize};
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{Interface, PCSTR, PCWSTR, w};

/// Starts the helper. `paths` share one folder, or are that folder itself.
pub fn show(paths: &[PathBuf], x: i32, y: i32) -> std::io::Result<()> {
    let child = std::process::Command::new(std::env::current_exe()?)
        .arg("--shell-menu")
        .args([x.to_string(), y.to_string()])
        .args(paths)
        .spawn()?;
    // Without this the menu would open behind and never close by itself.
    unsafe {
        let _ = AllowSetForegroundWindow(child.id());
    }
    Ok(())
}

thread_local! {
    static MENU: RefCell<Option<(Option<IContextMenu3>, Option<IContextMenu2>)>> =
        const { RefCell::new(None) };
}

unsafe extern "system" fn proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    // Submenus such as "Send to" are filled and drawn by the extension.
    if matches!(m, WM_INITMENUPOPUP | WM_DRAWITEM | WM_MEASUREITEM | WM_MENUCHAR) {
        let menus = MENU.with(|c| c.try_borrow().ok().and_then(|b| b.clone()));
        if let Some((m3, m2)) = menus {
            let mut r = LRESULT(0);
            unsafe {
                if let Some(c) = m3 {
                    if c.HandleMenuMsg2(m, wp, lp, Some(&mut r)).is_ok() {
                        return r;
                    }
                } else if let Some(c) = m2
                    && c.HandleMenuMsg(m, wp, lp).is_ok()
                {
                    return LRESULT(if m == WM_INITMENUPOPUP { 0 } else { 1 });
                }
            }
        }
    }
    unsafe { DefWindowProcW(h, m, wp, lp) }
}

/// COM with the clipboard, which plain COM lacks: Copy and Cut need it.
struct Ole;
impl Ole {
    fn new() -> windows::core::Result<Self> {
        // SAFETY: balanced in Drop on the same thread.
        unsafe { OleInitialize(None) }?;
        Ok(Self)
    }
}
impl Drop for Ole {
    fn drop(&mut self) {
        unsafe {
            // What Copy put there must outlive this process.
            let _ = OleFlushClipboard();
            OleUninitialize();
        }
    }
}

/// The helper process itself.
pub fn run(args: &[String]) -> windows::core::Result<()> {
    let num = |i: usize| args.get(i).and_then(|s| s.parse::<i32>().ok()).unwrap_or(0);
    let (x, y) = (num(0), num(1));
    let paths = args.get(2..).unwrap_or(&[]);
    if paths.is_empty() {
        return Ok(());
    }
    let _ole = Ole::new()?;
    // SAFETY: single-threaded; ID lists are freed at the end; the window outlives the menu.
    unsafe {
        let inst: HINSTANCE = GetModuleHandleW(None)?.into();
        let class = w!("NoctisShellMenu");
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(proc),
            hInstance: inst,
            lpszClassName: class,
            ..Default::default()
        });
        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW, class, w!(""), WS_POPUP, x, y, 1, 1, None, None, Some(inst), None,
        )?;
        let mut full: Vec<*mut ITEMIDLIST> = vec![];
        for p in paths {
            let w = wide(p);
            let mut id = std::ptr::null_mut();
            SHParseDisplayName(PCWSTR(w.as_ptr()), None, &mut id, 0, None)?;
            full.push(id);
        }
        let mut children: Vec<*const ITEMIDLIST> = vec![];
        let mut parent: Option<IShellFolder> = None;
        for id in &full {
            let mut last = std::ptr::null_mut();
            parent = Some(SHBindToParent(*id, Some(&mut last))?);
            children.push(last);
        }
        let cm: IContextMenu =
            parent.expect("at least one item").GetUIObjectOf(hwnd, &children, None)?;
        let menu = CreatePopupMenu()?;
        cm.QueryContextMenu(menu, 0, 1, 0x7FFF, CMF_NORMAL | CMF_EXTENDEDVERBS).ok()?;
        MENU.with(|c| *c.borrow_mut() = Some((cm.cast().ok(), cm.cast().ok())));
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        let _ = SetForegroundWindow(hwnd);
        let cmd = TrackPopupMenuEx(menu, (TPM_RETURNCMD | TPM_RIGHTBUTTON).0, x, y, hwnd, None).0;
        if cmd > 0 {
            let info = CMINVOKECOMMANDINFO {
                cbSize: size_of::<CMINVOKECOMMANDINFO>() as u32,
                hwnd,
                lpVerb: PCSTR((cmd - 1) as usize as *const u8),
                nShow: SW_SHOWNORMAL.0,
                ..Default::default()
            };
            let _ = cm.InvokeCommand(&info);
            // Verbs such as Properties keep a window on this thread: stay for it.
            let mut msg = MSG::default();
            let start = std::time::Instant::now();
            loop {
                while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                let mut others = 0i32;
                let _ = EnumThreadWindows(
                    windows::Win32::System::Threading::GetCurrentThreadId(),
                    Some(count_visible),
                    LPARAM(&mut others as *mut i32 as isize),
                );
                if others <= 1 && start.elapsed().as_secs() >= 3 {
                    break;
                }
                MsgWaitForMultipleObjects(None, false, 200, QS_ALLINPUT);
            }
        }
        MENU.with(|c| *c.borrow_mut() = None);
        let _ = DestroyMenu(menu);
        let _ = DestroyWindow(hwnd);
        for id in full {
            CoTaskMemFree(Some(id as *const _));
        }
    }
    Ok(())
}
unsafe extern "system" fn count_visible(h: HWND, n: LPARAM) -> windows::core::BOOL {
    // SAFETY: `n` is the `&mut i32` given to EnumThreadWindows.
    unsafe {
        if IsWindowVisible(h).as_bool() {
            *(n.0 as *mut i32) += 1;
        }
    }
    true.into()
}
