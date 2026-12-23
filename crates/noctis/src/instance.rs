//! One window: starting Noctis again opens a tab in the one already running.
//! Also the optional Win+E helper.

use crate::win::{Owned, wide};
use std::io::{Read, Write};
use windows::Win32::Foundation::*;
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::Pipes::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::PCWSTR;

fn pipe_name() -> String {
    let mut session = 0;
    unsafe {
        let _ = windows::Win32::System::RemoteDesktop::ProcessIdToSessionId(
            std::process::id(),
            &mut session,
        );
    }
    let user = std::env::var("USERNAME").unwrap_or_default();
    format!(r"\\.\pipe\noctis-{user}-{session}")
}

/// Hands `message` to a running window. `false`: there is none, start one.
pub fn send(message: &str) -> bool {
    send_to(&pipe_name(), message)
}
fn send_to(name: &str, message: &str) -> bool {
    for _ in 0..80 {
        match std::fs::OpenOptions::new().read(true).write(true).open(name) {
            Ok(mut p) => {
                // The running window may come to the front.
                let mut pid = 0;
                unsafe {
                    use std::os::windows::io::AsRawHandle;
                    if GetNamedPipeServerProcessId(HANDLE(p.as_raw_handle()), &mut pid).is_ok() {
                        let _ = AllowSetForegroundWindow(pid);
                    }
                }
                let mut ack = [0u8; 1];
                return p.write_all(message.as_bytes()).is_ok() && p.read(&mut ack).is_ok();
            }
            Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY.0 as i32) => {
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
            Err(_) => return false,
        }
    }
    false
}

/// Held while starting, so two starts at once end in one window: the second waits
/// until the first one listens.
pub struct StartLock(Owned);
impl StartLock {
    pub fn take() -> Option<Self> {
        use windows::Win32::System::Threading::*;
        // SAFETY: the handle is owned; the lock is released by the thread that took it.
        unsafe {
            let h = Owned(CreateMutexW(None, false, windows::core::w!("Local\\NoctisStart")).ok()?);
            // Whoever holds it longer than this hangs; better two windows than none.
            let r = WaitForSingleObject(h.0, 10_000);
            (r == WAIT_OBJECT_0 || r == WAIT_ABANDONED).then_some(Self(h))
        }
    }
}
impl Drop for StartLock {
    fn drop(&mut self) {
        unsafe {
            let _ = windows::Win32::System::Threading::ReleaseMutex(self.0.0);
        }
    }
}

fn open_pipe(name: &str) -> Option<Owned> {
    let name = wide(name);
    // SAFETY: the name outlives the call.
    let h = unsafe {
        CreateNamedPipeW(
            PCWSTR(name.as_ptr()),
            PIPE_ACCESS_DUPLEX,
            PIPE_TYPE_MESSAGE | PIPE_READMODE_MESSAGE | PIPE_REJECT_REMOTE_CLIENTS,
            PIPE_UNLIMITED_INSTANCES,
            16,
            70_000,
            0,
            None,
        )
    };
    (!h.is_invalid()).then_some(Owned(h))
}

/// Listens for `send` from later starts, for as long as the process lives. The
/// pipe exists when this returns.
pub fn listen(on_message: impl Fn(String) + Send + Sync + 'static) {
    listen_on(pipe_name(), on_message);
}
fn listen_on(name: String, on_message: impl Fn(String) + Send + Sync + 'static) {
    let on_message = std::sync::Arc::new(on_message);
    let mut next = open_pipe(&name);
    std::thread::spawn(move || {
        loop {
            let Some(h) = next.take().or_else(|| open_pipe(&name)) else {
                std::thread::sleep(std::time::Duration::from_millis(200));
                continue;
            };
            // SAFETY: the handle is owned.
            let joined = unsafe { ConnectNamedPipe(h.0, None) };
            // Always one waiting, or a start in between would find nobody.
            next = open_pipe(&name);
            if let Err(e) = joined
                && e.code() != ERROR_PIPE_CONNECTED.to_hresult()
            {
                continue;
            }
            // On its own thread: a client that says nothing must not block the others.
            let on_message = on_message.clone();
            std::thread::spawn(move || {
                let h = h; // all of it, not only the raw handle inside
                let mut buf = vec![0u8; 70_000];
                let mut n = 0;
                // SAFETY: the handle is owned by this thread and closed at its end.
                unsafe {
                    if ReadFile(h.0, Some(&mut buf), Some(&mut n), None).is_ok() {
                        let _ = WriteFile(h.0, Some(&[1]), None, None);
                        let _ = FlushFileBuffers(h.0);
                        on_message(String::from_utf8_lossy(&buf[..n as usize]).into_owned());
                    }
                    let _ = DisconnectNamedPipe(h.0);
                }
            });
        }
    });
}

/// `--hotkey`: Win+E opens Noctis. Looks at E only while a Windows key is held,
/// and records nothing.
pub fn run_hotkey_helper() {
    // SAFETY: a named mutex keeps it to one helper; the hook lives as long as the loop.
    unsafe {
        let _one = windows::Win32::System::Threading::CreateMutexW(
            None,
            true,
            windows::core::w!("Local\\NoctisHotkey"),
        );
        if GetLastError() == ERROR_ALREADY_EXISTS {
            return;
        }
        let Ok(hook) = SetWindowsHookExW(WH_KEYBOARD_LL, Some(on_key), None, 0) else { return };
        let quit = windows::Win32::System::Threading::CreateEventW(
            None,
            true,
            false,
            &windows::core::HSTRING::from(noctis_shell::integration::HOTKEY_QUIT_EVENT),
        );
        let Ok(quit) = quit.map(Owned) else { return };
        let mut msg = MSG::default();
        // 0: the quit event; 1: messages, which also keep the hook answered.
        while MsgWaitForMultipleObjects(Some(&[quit.0]), false, u32::MAX, QS_ALLINPUT).0 == 1 {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.message == WM_APP
                    && let Ok(exe) = std::env::current_exe()
                {
                    let _ = std::process::Command::new(exe).spawn();
                }
            }
        }
        let _ = UnhookWindowsHookEx(hook);
    }
}
unsafe extern "system" fn on_key(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        if code >= 0 && matches!(wp.0 as u32, WM_KEYDOWN | WM_SYSKEYDOWN) {
            let k = &*(lp.0 as *const KBDLLHOOKSTRUCT);
            let down = |v: VIRTUAL_KEY| GetAsyncKeyState(v.0 as i32) < 0;
            if k.vkCode == VK_E.0 as u32
                && (down(VK_LWIN) || down(VK_RWIN))
                && !down(VK_CONTROL)
                && !down(VK_MENU)
                && !down(VK_SHIFT)
            {
                // An unassigned key, so releasing Win doesn't open the Start menu.
                let tap = |flags| INPUT {
                    r#type: INPUT_KEYBOARD,
                    Anonymous: INPUT_0 {
                        ki: KEYBDINPUT { wVk: VIRTUAL_KEY(0xE8), dwFlags: flags, ..Default::default() },
                    },
                };
                SendInput(&[tap(KEYBD_EVENT_FLAGS(0)), tap(KEYEVENTF_KEYUP)], size_of::<INPUT>() as i32);
                // Started from the message loop: a hook has to return at once.
                let me = windows::Win32::System::Threading::GetCurrentThreadId();
                let _ = PostThreadMessageW(me, WM_APP, WPARAM(0), LPARAM(0));
                return LRESULT(1);
            }
        }
        CallNextHookEx(None, code, wp, lp)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

    #[test]
    fn every_message_arrives_even_past_a_silent_client() {
        let name = format!(r"\\.\pipe\noctis-test-{}", std::process::id());
        static GOT: AtomicUsize = AtomicUsize::new(0);
        listen_on(name.clone(), |m| {
            assert_eq!(m, "home");
            GOT.fetch_add(1, Relaxed);
        });
        let _silent = std::fs::OpenOptions::new().read(true).write(true).open(&name).unwrap();
        std::thread::scope(|s| {
            for _ in 0..5 {
                s.spawn(|| (0..50).for_each(|_| assert!(send_to(&name, "home"))));
            }
        });
        for _ in 0..100 {
            if GOT.load(Relaxed) == 250 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(GOT.load(Relaxed), 250);
    }
}
