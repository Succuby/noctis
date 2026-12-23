use super::*;
use std::cell::RefCell;
use std::process::{Child, Command};
use std::time::Duration;

thread_local! {
    static HOTKEY: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
    static STARTED: RefCell<u32> = const { RefCell::new(0) };
}

/// Scratch folders and a scratch key, removed again even when the test fails.
struct Scratch {
    root: PathBuf,
    key: String,
    env: Env,
}
impl Scratch {
    fn new(name: &str) -> Self {
        let id = format!("NoctisTest-{}-setup-{name}", std::process::id());
        let root = std::env::temp_dir().join(&id);
        let key = format!(r"Software\{id}");
        for d in ["menu", "desktop", "temp"] {
            std::fs::create_dir_all(root.join(d)).unwrap();
        }
        let self_exe = root.join("noctis-setup.exe");
        std::fs::write(&self_exe, b"MZ setup").unwrap();
        let (k, _) = hkcu().create_subkey(format!(r"{key}\Classes\Folder\shell\open\command")).unwrap();
        k.set_value("", &"other.exe \"%1\"").unwrap();
        let env = Env {
            dir: root.join("Programs").join("Noctis"),
            start_menu: root.join("menu"),
            desktop: root.join("desktop"),
            temp: root.join("temp"),
            settings: root.join("settings"),
            uninstall_key: format!(r"{key}\Uninstall\Noctis"),
            roots: Roots { classes: format!(r"{key}\Classes"), backup: format!(r"{key}\Backup") },
            hotkey: Hotkey {
                enabled: || HOTKEY.with_borrow(|h| h.is_some()),
                set: |p| {
                    HOTKEY.set(p.map(Path::to_owned));
                    Ok(())
                },
                start: |_| {
                    STARTED.with_borrow_mut(|n| *n += 1);
                    Ok(())
                },
                stop: || {},
            },
            self_exe,
        };
        Self { root, key, env }
    }
    fn install(&self, payload: &[u8], c: Choices) -> Report {
        install(&self.env, payload, c, &mut |_, _| {}).unwrap()
    }
    fn uninstall(&self) -> Result<Report, Stopped> {
        uninstall(&self.env, false, &mut |_, _| {})
    }
    fn handler(&self) -> String {
        let path = format!(r"{}\Classes\Folder\shell\open\command", self.key);
        hkcu().open_subkey(path).unwrap().get_value("").unwrap()
    }
    fn files(&self) -> Vec<String> {
        let Ok(d) = std::fs::read_dir(&self.env.dir) else { return vec![] };
        let mut v: Vec<String> =
            d.map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        v.sort();
        v
    }
    /// Runs a copy of this test program as `dir\name`: windowless, with a message
    /// loop, just like the Win+E helper.
    fn run_as(&self, name: &str) -> Running {
        std::fs::create_dir_all(&self.env.dir).unwrap();
        let exe = self.env.dir.join(name);
        std::fs::copy(std::env::current_exe().unwrap(), &exe).unwrap();
        let ready = self.root.join("ready");
        let child = Command::new(&exe)
            .args(["--ignored", "--exact", "setup::tests::child_message_loop"])
            .env("NOCTIS_TEST_READY", &ready)
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let child = Running(child);
        for _ in 0..200 {
            if ready.exists() {
                return child;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!("the child did not start");
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
        let _ = hkcu().delete_subkey_all(&self.key);
    }
}

/// A child this test started, ended with it.
struct Running(Child);
impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
#[ignore = "started by the other tests as a stand-in for a running noctis.exe"]
fn child_message_loop() {
    use windows::Win32::UI::WindowsAndMessaging::*;
    let Some(ready) = std::env::var_os("NOCTIS_TEST_READY") else { return };
    unsafe {
        let mut msg = MSG::default();
        let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);
        // Never outlives a crashed test run by much.
        SetTimer(None, 0, 60_000, None);
        std::fs::write(ready, "").unwrap();
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 && msg.message != WM_TIMER {}
    }
}

const PLAIN: Choices = Choices { default: false, win_e: false, start_menu: true, desktop: false };
const ALL: Choices = Choices { default: true, win_e: true, start_menu: true, desktop: true };

#[test]
fn fresh_install() {
    let s = Scratch::new("fresh");
    assert_eq!(Choices::current(&s.env), PLAIN);
    let r = s.install(b"MZ one", ALL);
    assert!(r.problems.is_empty(), "{r:?}");
    assert_eq!(s.files(), ["noctis.exe", "uninstall.exe"]);
    assert_eq!(std::fs::read(s.env.exe()).unwrap(), b"MZ one");
    assert_eq!(std::fs::read(s.env.dir.join(UNINSTALL_EXE)).unwrap(), b"MZ setup");
    for l in [s.env.start_menu.join(APP_LINK), s.env.start_menu.join(TASKS_LINK), s.env.desktop.join(APP_LINK)] {
        assert!(s.env.is_ours(&l), "{}", l.display());
    }
    assert!(s.handler().contains(&*s.env.exe().to_string_lossy()));
    assert_eq!(HOTKEY.take(), Some(s.env.exe()));
    assert_eq!(STARTED.take(), 1);
    let k = hkcu().open_subkey(&s.env.uninstall_key).unwrap();
    let cmd: String = k.get_value("QuietUninstallString").unwrap();
    assert_eq!(cmd, format!("\"{}\" --uninstall --quiet", s.env.dir.join(UNINSTALL_EXE).display()));
    assert_eq!(k.get_value::<String, _>("DisplayVersion").unwrap(), VERSION);
    assert_eq!(k.get_value::<u32, _>("NoModify").unwrap(), 1);
}

#[test]
fn plain_install_leaves_the_handler_alone() {
    let s = Scratch::new("plain");
    let before = s.handler();
    assert!(s.install(b"MZ", PLAIN).problems.is_empty());
    assert_eq!(s.handler(), before);
    assert_eq!(HOTKEY.take(), None);
    assert_eq!(STARTED.take(), 0);
    assert!(!s.env.desktop.join(APP_LINK).exists());
}

#[test]
fn upgrade_keeps_choices_and_unticking_turns_them_off() {
    let s = Scratch::new("upgrade");
    let before = s.handler();
    s.install(b"MZ one", ALL);
    assert_eq!(Choices::current(&s.env), ALL);
    assert!(s.install(b"MZ two", Choices::current(&s.env)).problems.is_empty());
    assert_eq!(std::fs::read(s.env.exe()).unwrap(), b"MZ two");
    assert_eq!(s.files(), ["noctis.exe", "uninstall.exe"]);
    assert_eq!(Choices::current(&s.env), ALL);

    let off = Choices { default: false, win_e: false, start_menu: false, desktop: false };
    assert!(s.install(b"MZ three", off).problems.is_empty());
    assert_eq!(s.handler(), before);
    assert_eq!(Choices::current(&s.env), off);
    assert!(!s.env.start_menu.join(TASKS_LINK).exists());
}

#[test]
fn no_payload_changes_nothing() {
    let s = Scratch::new("empty");
    let e = install(&s.env, b"", ALL, &mut |_, _| {}).unwrap_err();
    assert!(e.contains("NOCTIS_PAYLOAD"));
    assert!(!s.env.dir.exists() && !s.env.start_menu.join(APP_LINK).exists());
}

#[test]
fn a_running_exe_is_swapped_and_cleaned_later() {
    let s = Scratch::new("running");
    let child = s.run_as(APP_EXE);
    let r = s.install(b"MZ two", PLAIN);
    assert!(r.problems.is_empty(), "{r:?}");
    assert!(r.notes.iter().any(|n| n.contains("the old version until")), "{r:?}");
    assert_eq!(std::fs::read(s.env.exe()).unwrap(), b"MZ two");
    assert_eq!(s.files(), ["noctis.exe", "noctis.old-1.exe", "uninstall.exe"]);
    // The old one runs from its new name, and still counts as running.
    assert_eq!(s.uninstall().unwrap_err(), Stopped::Running { helper_only: true });
    drop(child);
    s.install(b"MZ three", PLAIN);
    assert_eq!(s.files(), ["noctis.exe", "uninstall.exe"]);
}

#[test]
fn a_failed_swap_puts_the_old_file_back() {
    let s = Scratch::new("rollback");
    s.install(b"MZ one", PLAIN);
    assert!(swap(&s.env.dir.join("missing"), &s.env.exe()).is_err());
    assert_eq!(std::fs::read(s.env.exe()).unwrap(), b"MZ one");
    assert_eq!(s.files(), ["noctis.exe", "uninstall.exe"]);
}

#[test]
fn a_locked_exe_fails_and_keeps_the_old_version() {
    use std::os::windows::fs::OpenOptionsExt;
    let s = Scratch::new("locked");
    s.install(b"MZ one", PLAIN);
    // Shared with nobody: not even a rename is allowed.
    let lock = std::fs::OpenOptions::new().read(true).share_mode(0).open(s.env.exe()).unwrap();
    assert!(install(&s.env, b"MZ two", ALL, &mut |_, _| {}).is_err());
    drop(lock);
    assert_eq!(std::fs::read(s.env.exe()).unwrap(), b"MZ one");
    assert_eq!(s.files(), ["noctis.exe", "uninstall.exe"]);
    assert!(!integration::is_default(&s.env.roots));
}

#[test]
fn uninstall_removes_everything_of_ours() {
    let s = Scratch::new("remove");
    let before = s.handler();
    s.install(b"MZ", ALL);
    let r = s.uninstall().unwrap();
    assert!(r.problems.is_empty(), "{r:?}");
    assert!(!s.env.dir.exists());
    assert_eq!(s.handler(), before);
    assert_eq!(HOTKEY.take(), None);
    assert_eq!(std::fs::read_dir(&s.env.start_menu).unwrap().count(), 0);
    assert_eq!(std::fs::read_dir(&s.env.desktop).unwrap().count(), 0);
    assert!(hkcu().open_subkey(&s.env.uninstall_key).is_err());
}

#[test]
fn settings_go_only_when_asked() {
    let s = Scratch::new("settings");
    let file = s.env.settings.join("settings.json");
    std::fs::create_dir_all(&s.env.settings).unwrap();
    std::fs::write(&file, "{}").unwrap();
    s.install(b"MZ", PLAIN);
    s.uninstall().unwrap();
    assert!(file.exists());
    s.install(b"MZ", PLAIN);
    assert!(uninstall(&s.env, true, &mut |_, _| {}).unwrap().problems.is_empty());
    assert!(!s.env.settings.exists());
}

#[test]
fn uninstall_keeps_strangers_files() {
    let s = Scratch::new("stranger");
    s.install(b"MZ", PLAIN);
    for f in ["notes.txt", "noctis.old-mine.exe"] {
        std::fs::write(s.env.dir.join(f), "mine").unwrap();
    }
    // Same name as ours, but it opens something else.
    let link = s.env.desktop.join(APP_LINK);
    win::write_shortcut(&link, &s.env.self_exe, "", "").unwrap();
    let r = s.uninstall().unwrap();
    assert!(r.problems.is_empty(), "{r:?}");
    assert!(r.notes.iter().any(|n| n.contains("was kept, because")), "{r:?}");
    assert_eq!(s.files(), ["noctis.old-mine.exe", "notes.txt"]);
    assert!(link.exists());
}

#[test]
fn uninstall_stops_when_the_handler_cannot_be_restored() {
    let s = Scratch::new("stuck");
    s.install(b"MZ", ALL);
    // A damaged backup makes restore fail.
    let b = format!(r"{}\0", s.env.roots.backup);
    hkcu().open_subkey_with_flags(b, KEY_ALL_ACCESS).unwrap().delete_value("Key").unwrap();
    assert!(matches!(s.uninstall(), Err(Stopped::Failed(_))));
    assert_eq!(s.files(), ["noctis.exe", "uninstall.exe"]);
    assert!(s.env.start_menu.join(APP_LINK).exists());
    assert!(hkcu().open_subkey(&s.env.uninstall_key).is_ok());
}

#[test]
fn uninstall_refuses_while_running_until_the_helper_is_stopped() {
    let s = Scratch::new("busy");
    s.install(b"MZ", ALL);
    let mut child = s.run_as(APP_EXE);
    let handler = s.handler();
    assert!(in_use(&s.env.exe()));
    assert_eq!(s.uninstall().unwrap_err(), Stopped::Running { helper_only: true });
    assert_eq!(s.handler(), handler);
    assert!(s.env.start_menu.join(APP_LINK).exists());
    assert_eq!(s.files(), ["noctis.exe", "uninstall.exe"]);

    assert!(stop_helper(&s.env));
    assert!(child.0.try_wait().unwrap().unwrap().success(), "it must exit by itself");
    assert!(s.uninstall().unwrap().problems.is_empty());
    assert!(!s.env.dir.exists());
}

#[test]
fn a_running_uninstaller_moves_itself_out() {
    let mut s = Scratch::new("self");
    s.install(b"MZ", PLAIN);
    let _child = s.run_as(UNINSTALL_EXE);
    s.env.self_exe = s.env.dir.join(UNINSTALL_EXE);
    let r = s.uninstall().unwrap();
    assert!(r.problems.is_empty(), "{r:?}");
    assert!(!s.env.dir.exists());
    assert_eq!(std::fs::read_dir(&s.env.temp).unwrap().count(), 1);
}
