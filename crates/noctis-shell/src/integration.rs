//! "Open folders in Noctis": makes the app the folder handler for this Windows
//! account, and puts back exactly what was there before.
//!
//! Everything is per-user (`HKCU\Software\Classes`). Windows merges that over the
//! machine-wide classes, so removing our values is enough to bring Explorer back.
//! The Windows shell itself (taskbar, desktop, file dialogs) is never replaced.

use std::io;
use std::path::Path;
use winreg::RegKey;
use winreg::enums::*;

/// The class Windows asks for Win+E and the taskbar's File Explorer button.
const WIN_E_CLASS: &str = r"CLSID\{52205fd8-5dfb-447d-801a-d0b52f2e83e1}\shell\opennewwindow";
const VERBS: [(&str, bool); 4] = [
    (r"Folder\shell\open", true),
    (r"Folder\shell\explore", true),
    (r"Folder\shell\opennewwindow", true),
    (WIN_E_CLASS, false),
];
const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_VALUE: &str = "Noctis Win+E";

/// Where the values live. Tests point this at a scratch key.
pub struct Roots {
    pub classes: String,
    pub backup: String,
}

impl Default for Roots {
    fn default() -> Self {
        Self {
            classes: r"Software\Classes".into(),
            backup: r"Software\Noctis\FolderHandlerBackup".into(),
        }
    }
}

fn hkcu() -> RegKey {
    RegKey::predef(HKEY_CURRENT_USER)
}

fn command_line(exe: &Path, takes_path: bool) -> String {
    let exe = exe.display();
    if takes_path { format!("\"{exe}\" \"%1\"") } else { format!("\"{exe}\"") }
}

/// The exe folders are registered to, if a Noctis takeover is active.
pub fn registered_command(roots: &Roots) -> Option<String> {
    hkcu().open_subkey(&roots.backup).ok()?;
    hkcu()
        .open_subkey(format!(r"{}\{}\command", roots.classes, VERBS[0].0))
        .ok()?
        .get_value::<String, _>("")
        .ok()
}

pub fn is_default(roots: &Roots) -> bool {
    registered_command(roots).is_some_and(|c| c.to_lowercase().contains("noctis"))
}

pub fn set_default(roots: &Roots, exe: &Path) -> io::Result<()> {
    if !exe.is_file() {
        return Err(io::Error::new(io::ErrorKind::NotFound, "The Noctis program file is missing"));
    }
    // Save what was there. "Complete" is written last: without it nothing was
    // taken over yet, and a half-made backup is made again.
    if !backup_complete(roots) {
        ignore_missing(hkcu().delete_subkey_all(&roots.backup))?;
    }
    let (backup, _) = hkcu().create_subkey(&roots.backup)?;
    for (i, (verb, takes_path)) in VERBS.iter().enumerate() {
        let (b, _) = backup.create_subkey(i.to_string())?;
        // What is ours already must not replace what was there before us. Another
        // program that registered since then is what to go back to now.
        if !is_ours(&b, &current(roots, verb)?) {
            save(roots, verb, &b)?;
        }
        b.set_value(OURS, &command_line(exe, *takes_path))?;
    }
    backup.set_value(COMPLETE, &1u32)?;
    let write = || -> io::Result<()> {
        for (verb, takes_path) in VERBS {
            let (k, _) = hkcu().create_subkey(format!(r"{}\{verb}\command", roots.classes))?;
            // First, so that a write that fails after this is still known as ours.
            k.set_value("", &command_line(exe, takes_path))?;
            // An empty DelegateExecute hides Explorer's own COM handler for the verb.
            k.set_value("DelegateExecute", &"")?;
        }
        Ok(())
    };
    if let Err(e) = write() {
        let _ = restore(roots);
        return Err(e);
    }
    notify();
    Ok(())
}

const COMPLETE: &str = "Complete";
/// The command we registered, to tell it from one that came later.
const OURS: &str = "Ours";
const SAVED: [(&str, &str); 2] = [("", "Command"), ("DelegateExecute", "DelegateExecute")];

fn open(path: &str) -> io::Result<Option<RegKey>> {
    match hkcu().open_subkey(path) {
        Ok(k) => Ok(Some(k)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// What a verb runs now: `None` when it isn't registered for this account.
fn current(roots: &Roots, verb: &str) -> io::Result<Option<String>> {
    let Some(k) = open(&format!(r"{}\{verb}\command", roots.classes))? else { return Ok(None) };
    match k.get_value::<String, _>("") {
        Ok(s) => Ok(Some(s)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// Whether a command is one we wrote: exactly the recorded one, or any noctis.exe.
fn is_ours(b: &RegKey, command: &Option<String>) -> bool {
    command.as_ref().is_some_and(|c| {
        c.to_lowercase().contains(&format!(r#"\{}""#, crate::APP_EXE))
            || b.get_value::<String, _>(OURS).is_ok_and(|o| o == *c)
    })
}

fn backup_complete(roots: &Roots) -> bool {
    let Ok(b) = hkcu().open_subkey(&roots.backup) else { return false };
    // Early versions had no mark, but took over only after a whole backup.
    b.get_value::<u32, _>(COMPLETE).is_ok()
        || current(roots, VERBS[0].0)
            .is_ok_and(|c| c.is_some_and(|c| c.to_lowercase().contains(&format!(r#"\{}""#, crate::APP_EXE))))
}

fn save(roots: &Roots, verb: &str, b: &RegKey) -> io::Result<()> {
    b.set_value("Key", &verb)?;
    let old = open(&format!(r"{}\{verb}\command", roots.classes))?;
    for (name, saved) in SAVED {
        match old.as_ref().map(|k| k.get_raw_value(name)) {
            Some(Ok(v)) => b.set_raw_value(saved, &v)?,
            Some(Err(e)) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => ignore_missing(b.delete_value(saved))?,
        }
    }
    Ok(())
}

/// Puts back what was there before. Does nothing when there was no takeover.
/// Goes on past a failure, so as few folders as possible still point at us, and
/// then keeps the backup for another try.
pub fn restore(roots: &Roots) -> io::Result<()> {
    let Some(backup) = open(&roots.backup)? else { return Ok(()) };
    let mut result = Ok(());
    if backup_complete(roots) {
        for i in backup.enum_keys() {
            let r = i.and_then(|i| backup.open_subkey(i)).and_then(|b| restore_verb(roots, &b));
            if result.is_ok() {
                result = r;
            }
        }
    }
    drop(backup);
    if result.is_ok() {
        result = ignore_missing(hkcu().delete_subkey_all(&roots.backup));
    }
    notify();
    result
}

fn restore_verb(roots: &Roots, b: &RegKey) -> io::Result<()> {
    let verb: String = b.get_value("Key")?;
    // Registered by another program since: its choice stands.
    let now = current(roots, &verb)?;
    if !is_ours(b, &now) {
        if now.is_none() {
            // A write of ours may have stopped after making the keys.
            remove_empty_up(&roots.classes, &format!(r"{verb}\command"));
        }
        return Ok(());
    }
    let path = format!(r"{}\{verb}\command", roots.classes);
    let k = hkcu().open_subkey_with_flags(&path, KEY_ALL_ACCESS)?;
    // The command goes last: until then this verb still counts as ours.
    for (name, saved) in SAVED.into_iter().rev() {
        match b.get_raw_value(saved) {
            Ok(v) => k.set_raw_value(name, &v)?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => ignore_missing(k.delete_value(name))?,
            Err(e) => return Err(e),
        }
    }
    drop(k);
    remove_empty_up(&roots.classes, &format!(r"{verb}\command"));
    Ok(())
}

fn ignore_missing(r: io::Result<()>) -> io::Result<()> {
    match r {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        r => r,
    }
}

/// Deletes `rel` and its parents (never `root`) for as long as they are empty.
fn remove_empty_up(root: &str, rel: &str) {
    let mut rel = rel;
    loop {
        let full = format!(r"{root}\{rel}");
        if let Ok(k) = hkcu().open_subkey(&full) {
            if k.enum_keys().next().is_some() || k.enum_values().next().is_some() {
                return;
            }
            drop(k);
            if hkcu().delete_subkey(&full).is_err() {
                return;
            }
        }
        match rel.rfind('\\') {
            Some(i) => rel = &rel[..i],
            None => return,
        }
    }
}

fn notify() {
    use windows::Win32::UI::Shell::{SHCNE_ASSOCCHANGED, SHCNF_IDLIST, SHChangeNotify};
    // SAFETY: no pointers are passed for this event.
    unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None) }
}

/// Set to make a running `--hotkey` helper leave.
pub const HOTKEY_QUIT_EVENT: &str = r"Local\NoctisHotkeyQuit";

pub fn stop_hotkey_helper() {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{EVENT_MODIFY_STATE, OpenEventW, SetEvent};
    let name = windows::core::HSTRING::from(HOTKEY_QUIT_EVENT);
    // SAFETY: the handle is closed right after use.
    unsafe {
        if let Ok(h) = OpenEventW(EVENT_MODIFY_STATE, false, &name) {
            let _ = SetEvent(h);
            let _ = CloseHandle(h);
        }
    }
}

/// Newer Windows 11 builds send Win+E straight to Explorer without asking the
/// registry. The small `--hotkey` helper covers those; it starts at sign-in.
pub fn hotkey_enabled() -> bool {
    hkcu().open_subkey(RUN).and_then(|k| k.get_value::<String, _>(RUN_VALUE)).is_ok()
}

pub fn set_hotkey(exe: Option<&Path>) -> io::Result<()> {
    let (k, _) = hkcu().create_subkey(RUN)?;
    match exe {
        Some(exe) => k.set_value(RUN_VALUE, &format!("\"{}\" --hotkey", exe.display())),
        None => ignore_missing(k.delete_value(RUN_VALUE)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A scratch key per test, removed again even when the test fails.
    struct Scratch(String, Roots);
    impl Scratch {
        fn new(name: &str) -> Self {
            let base = format!(r"Software\NoctisTest-{}-{name}", std::process::id());
            let roots =
                Roots { classes: format!(r"{base}\Classes"), backup: format!(r"{base}\Backup") };
            hkcu().create_subkey(&roots.classes).unwrap();
            Self(base, roots)
        }
        fn dump(&self) -> Vec<String> {
            fn walk(k: &RegKey, at: &str, out: &mut Vec<String>) {
                out.push(at.to_owned());
                for (n, v) in k.enum_values().flatten() {
                    out.push(format!("{at}!{n}={v:?}"));
                }
                for s in k.enum_keys().flatten() {
                    walk(&k.open_subkey(&s).unwrap(), &format!("{at}\\{s}"), out);
                }
            }
            let mut out = vec![];
            walk(&hkcu().open_subkey(&self.1.classes).unwrap(), "", &mut out);
            out.sort();
            out
        }
    }
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = hkcu().delete_subkey_all(&self.0);
        }
    }
    fn exe() -> std::path::PathBuf {
        std::env::current_exe().unwrap()
    }

    #[test]
    fn takeover_then_restore_leaves_no_trace() {
        let s = Scratch::new("clean");
        let before = s.dump();
        set_default(&s.1, &exe()).unwrap();
        assert!(registered_command(&s.1).unwrap().ends_with("\"%1\""));
        restore(&s.1).unwrap();
        assert_eq!(before, s.dump());
        assert!(registered_command(&s.1).is_none());
    }

    #[test]
    fn restores_another_file_managers_values() {
        let s = Scratch::new("other");
        let cmd = format!(r"{}\Folder\shell\open\command", s.1.classes);
        let (k, _) = hkcu().create_subkey(&cmd).unwrap();
        k.set_value("", &"other.exe \"%1\"").unwrap();
        let (n, _) = hkcu().create_subkey(format!(r"{}\Folder\shell\mine", s.1.classes)).unwrap();
        n.set_value("x", &"y").unwrap();
        let before = s.dump();
        set_default(&s.1, &exe()).unwrap();
        // Doing it twice must not replace the backup with our own values.
        set_default(&s.1, &exe()).unwrap();
        assert_ne!(before, s.dump());
        restore(&s.1).unwrap();
        assert_eq!(before, s.dump());
    }

    fn command(s: &Scratch, verb: &str) -> RegKey {
        hkcu().create_subkey(format!(r"{}\{verb}\command", s.1.classes)).unwrap().0
    }

    #[test]
    fn leaves_what_another_program_registered_later() {
        let s = Scratch::new("later");
        set_default(&s.1, &exe()).unwrap();
        command(&s, VERBS[0].0).set_value("", &"later.exe \"%1\"").unwrap();
        restore(&s.1).unwrap();
        assert_eq!(command(&s, VERBS[0].0).get_value::<String, _>("").unwrap(), "later.exe \"%1\"");
        assert!(open(&format!(r"{}\{}", s.1.classes, VERBS[1].0)).unwrap().is_none());
        // Taking over from it goes back to it, not to what was there first.
        set_default(&s.1, &exe()).unwrap();
        let before = "later.exe \"%1\"";
        restore(&s.1).unwrap();
        assert_eq!(command(&s, VERBS[0].0).get_value::<String, _>("").unwrap(), before);
    }

    #[test]
    fn a_failure_restores_the_rest_and_keeps_the_backup() {
        let s = Scratch::new("partly");
        set_default(&s.1, &exe()).unwrap();
        let b = format!(r"{}\0", s.1.backup);
        hkcu().open_subkey_with_flags(&b, KEY_ALL_ACCESS).unwrap().delete_value("Key").unwrap();
        assert!(restore(&s.1).is_err());
        for (verb, _) in &VERBS[1..] {
            assert!(open(&format!(r"{}\{verb}", s.1.classes)).unwrap().is_none(), "{verb}");
        }
        assert!(open(&s.1.backup).unwrap().is_some());
        hkcu().open_subkey_with_flags(&b, KEY_ALL_ACCESS).unwrap().set_value("Key", &VERBS[0].0).unwrap();
        restore(&s.1).unwrap();
        assert!(open(&s.1.backup).unwrap().is_none());
    }

    #[test]
    fn a_half_made_backup_is_made_again() {
        let s = Scratch::new("half");
        command(&s, VERBS[0].0).set_value("", &"other.exe \"%1\"").unwrap();
        let before = s.dump();
        // As if the PC lost power after the first verb was noted, without its values.
        let (b, _) = hkcu().create_subkey(format!(r"{}\0", s.1.backup)).unwrap();
        b.set_value("Key", &VERBS[0].0).unwrap();
        set_default(&s.1, &exe()).unwrap();
        restore(&s.1).unwrap();
        assert_eq!(before, s.dump());
    }

    #[test]
    fn restore_without_takeover_changes_nothing() {
        let s = Scratch::new("none");
        let before = s.dump();
        restore(&s.1).unwrap();
        assert_eq!(before, s.dump());
    }

    #[test]
    fn refuses_a_missing_exe() {
        let s = Scratch::new("missing");
        let before = s.dump();
        assert!(set_default(&s.1, Path::new(r"C:\nope\noctis.exe")).is_err());
        assert_eq!(before, s.dump());
    }
}
