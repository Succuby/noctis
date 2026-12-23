//! Installing and uninstalling, without any UI. Every place it touches is in
//! `Env`, so the tests can point it at scratch folders and keys.

use crate::win;
use noctis_shell::integration::{self, Roots};
use noctis_shell::{APP_EXE, APP_NAME, VERSION};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use winreg::RegKey;
use winreg::enums::*;

pub const UNINSTALL_EXE: &str = "uninstall.exe";
const APP_LINK: &str = "Noctis.lnk";
const TASKS_LINK: &str = "Noctis Task Manager.lnk";

/// The Win+E helper's switch. The real one writes to a fixed registry key.
pub struct Hotkey {
    pub enabled: fn() -> bool,
    pub set: fn(Option<&Path>) -> io::Result<()>,
    pub start: fn(&Path) -> io::Result<()>,
    /// Asks a running helper to exit.
    pub stop: fn(),
}

pub struct Env {
    pub dir: PathBuf,
    pub start_menu: PathBuf,
    pub desktop: PathBuf,
    pub temp: PathBuf,
    /// What Noctis remembers; only removed when asked to.
    pub settings: PathBuf,
    pub uninstall_key: String,
    pub roots: Roots,
    pub hotkey: Hotkey,
    /// The running setup program, which is also the uninstaller.
    pub self_exe: PathBuf,
}

impl Env {
    pub fn real() -> io::Result<Self> {
        use windows::Win32::UI::Shell::*;
        Ok(Self {
            dir: win::known_folder(&FOLDERID_LocalAppData)?.join("Programs").join(APP_NAME),
            start_menu: win::known_folder(&FOLDERID_Programs)?,
            desktop: win::known_folder(&FOLDERID_Desktop)?,
            temp: std::env::temp_dir(),
            settings: win::known_folder(&FOLDERID_RoamingAppData)?.join(APP_NAME),
            uninstall_key: format!(
                r"Software\Microsoft\Windows\CurrentVersion\Uninstall\{APP_NAME}"
            ),
            roots: Roots::default(),
            hotkey: Hotkey {
                enabled: integration::hotkey_enabled,
                set: integration::set_hotkey,
                start: |exe| std::process::Command::new(exe).arg("--hotkey").spawn().map(drop),
                stop: integration::stop_hotkey_helper,
            },
            self_exe: std::env::current_exe()?,
        })
    }
    pub fn exe(&self) -> PathBuf {
        self.dir.join(APP_EXE)
    }
    pub fn installed(&self) -> bool {
        self.exe().is_file()
    }
    /// A shortcut of that name that opens our copy, not somebody else's file.
    fn is_ours(&self, link: &Path) -> bool {
        win::shortcut_target(link).is_some_and(|t| same_file(&t, &self.exe()))
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Choices {
    pub default: bool,
    pub win_e: bool,
    pub start_menu: bool,
    pub desktop: bool,
}

impl Choices {
    /// What is on now, or the defaults for a first install.
    pub fn current(env: &Env) -> Self {
        Self {
            default: integration::is_default(&env.roots),
            win_e: (env.hotkey.enabled)(),
            start_menu: !env.installed() || env.is_ours(&env.start_menu.join(APP_LINK)),
            desktop: env.is_ours(&env.desktop.join(APP_LINK)),
        }
    }
}

#[derive(Default, Debug)]
pub struct Report {
    /// Steps that failed although the rest went through.
    pub problems: Vec<String>,
    pub notes: Vec<String>,
}
impl Report {
    fn check(&mut self, what: &str, r: io::Result<()>) -> bool {
        if let Err(e) = &r {
            self.problems.push(format!("{what}: {e}"));
        }
        r.is_ok()
    }
}

pub type Progress<'a> = &'a mut dyn FnMut(f32, &str);

fn hkcu() -> RegKey {
    RegKey::predef(HKEY_CURRENT_USER)
}

fn same_file(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase(),
    }
}

/// `Err`: Noctis itself could not be put in place, and what was there still is.
pub fn install(
    env: &Env,
    payload: &[u8],
    want: Choices,
    progress: Progress,
) -> Result<Report, String> {
    if !payload.starts_with(b"MZ") {
        return Err("This setup file was built without Noctis inside (NOCTIS_PAYLOAD was not set), \
                    so there is nothing to install. Nothing was changed."
            .into());
    }
    let mut report = Report::default();
    let exe = env.exe();

    progress(0.05, "Copying Noctis");
    let had_dir = env.dir.is_dir();
    let copied = std::fs::create_dir_all(&env.dir).and_then(|_| put_file(&env.dir, APP_EXE, payload));
    if let Err(e) = copied {
        if !had_dir {
            let _ = std::fs::remove_dir(&env.dir);
        }
        return Err(format!("Could not copy Noctis to {}: {e}", env.dir.display()));
    }
    let running = ours_running(env);
    if running.iter().any(|p| p.has_window) {
        report.notes.push(
            "The old version is still open. Close and reopen Noctis to use the new one.".into(),
        );
    } else if !running.is_empty() {
        report.notes.push("The Win+E helper runs the old version until your next sign-in.".into());
    }

    progress(0.4, "Copying the uninstaller");
    let uninstaller = env.dir.join(UNINSTALL_EXE);
    let copied = if same_file(&env.self_exe, &uninstaller) {
        Ok(())
    } else {
        std::fs::read(&env.self_exe).and_then(|b| put_file(&env.dir, UNINSTALL_EXE, &b))
    };
    if report.check("The uninstaller could not be copied", copied) {
        progress(0.55, "Registering the uninstaller");
        report.check("Noctis could not be added to Installed apps", write_uninstall_entry(env));
    }

    progress(0.65, "Shortcuts");
    for (on, link, args, about) in [
        (want.start_menu, env.start_menu.join(APP_LINK), "", "Files and folders"),
        (want.start_menu, env.start_menu.join(TASKS_LINK), "--taskmgr", "Noctis Task Manager"),
        (want.desktop, env.desktop.join(APP_LINK), "", "Files and folders"),
    ] {
        let r = if on {
            win::write_shortcut(&link, &exe, args, about)
        } else {
            remove_shortcut(env, &link)
        };
        report.check(&format!("Shortcut {}", link.display()), r);
    }

    progress(0.8, "Default file manager");
    if want.default {
        report.check(
            "Noctis could not become the default file manager",
            integration::set_default(&env.roots, &exe),
        );
    } else if integration::is_default(&env.roots) {
        report.check(
            "File Explorer could not be made the default again",
            integration::restore(&env.roots),
        );
    }

    progress(0.9, "Win+E");
    if want.win_e {
        if report.check("Win+E could not be set up", (env.hotkey.set)(Some(&exe))) {
            report.check(
                "The Win+E helper did not start now; it will at your next sign-in",
                (env.hotkey.start)(&exe),
            );
        }
    } else if (env.hotkey.enabled)()
        && report.check("Win+E could not be turned off", (env.hotkey.set)(None))
    {
        (env.hotkey.stop)();
    }
    progress(1.0, "Done");
    Ok(report)
}

/// Writes `dir\name` beside the old file, then swaps it in.
fn put_file(dir: &Path, name: &str, bytes: &[u8]) -> io::Result<()> {
    clean_old(dir);
    let new = dir.join(new_name(name));
    let written = std::fs::File::create(&new).and_then(|mut f| {
        f.write_all(bytes)?;
        f.sync_all()
    });
    let r = written.and_then(|_| swap(&new, &dir.join(name)));
    if r.is_err() {
        let _ = std::fs::remove_file(&new);
    }
    clean_old(dir);
    r
}

fn new_name(name: &str) -> String {
    name.replace(".exe", ".new.exe")
}

/// A running exe can't be overwritten or deleted, but it can be renamed.
fn swap(new: &Path, target: &Path) -> io::Result<()> {
    if !target.exists() {
        return std::fs::rename(new, target);
    }
    let old = (1..)
        .map(|n| target.with_extension(format!("old-{n}.exe")))
        .find(|p| !p.exists())
        .unwrap();
    std::fs::rename(target, &old)?;
    if let Err(e) = std::fs::rename(new, target) {
        return Err(match std::fs::rename(&old, target) {
            Ok(()) => e,
            Err(back) => io::Error::other(format!(
                "{e}; and the old version could not be put back ({back}). It is at {}",
                old.display()
            )),
        });
    }
    Ok(())
}

/// `noctis.old-3.exe`: a version that was running while it was replaced.
fn is_old(name: &str) -> bool {
    [APP_EXE, UNINSTALL_EXE].iter().any(|exe| {
        name.strip_prefix(exe.trim_end_matches("exe"))
            .and_then(|r| r.strip_prefix("old-"))
            .and_then(|r| r.strip_suffix(".exe"))
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    })
}
fn old_files(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else { return vec![] };
    entries
        .flatten()
        .filter(|e| e.file_name().to_str().is_some_and(is_old))
        .map(|e| e.path())
        .collect()
}
/// Best effort: one that still runs stays until next time.
fn clean_old(dir: &Path) {
    for f in old_files(dir) {
        let _ = std::fs::remove_file(f);
    }
}

fn write_uninstall_entry(env: &Env) -> io::Result<()> {
    let uninstaller = env.dir.join(UNINSTALL_EXE);
    let run = format!("\"{}\" --uninstall", uninstaller.display());
    let bytes: u64 =
        [env.exe(), uninstaller].iter().filter_map(|f| f.metadata().ok()).map(|m| m.len()).sum();
    let (k, _) = hkcu().create_subkey(&env.uninstall_key)?;
    k.set_value("DisplayName", &APP_NAME)?;
    k.set_value("DisplayVersion", &VERSION)?;
    k.set_value("Publisher", &APP_NAME)?;
    k.set_value("DisplayIcon", &env.exe().as_os_str())?;
    k.set_value("InstallLocation", &env.dir.as_os_str())?;
    k.set_value("UninstallString", &run)?;
    k.set_value("QuietUninstallString", &format!("{run} --quiet"))?;
    k.set_value("EstimatedSize", &((bytes / 1024) as u32))?;
    k.set_value("NoModify", &1u32)?;
    k.set_value("NoRepair", &1u32)
}

fn remove_shortcut(env: &Env, link: &Path) -> io::Result<()> {
    if env.is_ours(link) { std::fs::remove_file(link) } else { Ok(()) }
}

/// Installed copies that are running now, versions set aside by an upgrade included.
fn ours_running(env: &Env) -> Vec<win::Process> {
    let dir = env.dir.canonicalize().ok();
    win::processes(|image| {
        let name = image.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
        (name == APP_EXE || is_old(&name) && name.starts_with("noctis."))
            && image.parent().and_then(|p| p.canonicalize().ok()) == dir
    })
}

#[derive(Debug, PartialEq)]
pub enum Stopped {
    /// Nothing was changed. `helper_only`: just the windowless Win+E helper is left.
    Running { helper_only: bool },
    Failed(String),
}

/// Windows refuses to open a running exe for writing.
fn in_use(exe: &Path) -> bool {
    const ERROR_SHARING_VIOLATION: i32 = 32;
    std::fs::OpenOptions::new()
        .write(true)
        .open(exe)
        .is_err_and(|e| e.raw_os_error() == Some(ERROR_SHARING_VIOLATION))
}

/// Asks the windowless Win+E helper to exit. Only after the user said so.
pub fn stop_helper(env: &Env) -> bool {
    (env.hotkey.stop)();
    ours_running(env).iter().filter(|p| !p.has_window).all(|p| win::ask_to_quit(p.pid))
}

pub fn uninstall(env: &Env, remove_settings: bool, progress: Progress) -> Result<Report, Stopped> {
    progress(0.05, "Checking");
    let running = ours_running(env);
    if !running.is_empty() || in_use(&env.exe()) {
        let helper_only = !running.is_empty() && running.iter().all(|p| !p.has_window);
        return Err(Stopped::Running { helper_only });
    }

    // Folders must open in Explorer again before anything they point at goes away.
    progress(0.15, "Giving folders back to File Explorer");
    integration::restore(&env.roots).map_err(|e| {
        Stopped::Failed(format!(
            "File Explorer could not be made the default again ({e}), so Noctis was not removed."
        ))
    })?;
    (env.hotkey.set)(None).map_err(|e| {
        Stopped::Failed(format!(
            "Folders open in File Explorer again, but Win+E could not be turned off ({e}), \
             so Noctis was not removed."
        ))
    })?;

    let mut report = Report::default();
    progress(0.4, "Removing shortcuts");
    for link in [
        env.start_menu.join(APP_LINK),
        env.start_menu.join(TASKS_LINK),
        env.desktop.join(APP_LINK),
    ] {
        report.check(&format!("Shortcut {}", link.display()), remove_shortcut(env, &link));
    }

    progress(0.6, "Removing the Installed apps entry");
    report.check(
        "The Installed apps entry could not be removed",
        gone_is_fine(hkcu().delete_subkey_all(&env.uninstall_key)),
    );

    progress(0.75, "Removing files");
    let uninstaller = env.dir.join(UNINSTALL_EXE);
    let mut files = vec![
        env.exe(),
        env.dir.join(new_name(APP_EXE)),
        env.dir.join(new_name(UNINSTALL_EXE)),
    ];
    files.extend(old_files(&env.dir));
    // A running program can't delete itself, but it can move itself out of the way.
    if uninstaller.exists() && same_file(&env.self_exe, &uninstaller) {
        let aside = env.temp.join(format!("noctis-uninstall-{}.exe", std::process::id()));
        if report.check("The uninstaller could not move itself", std::fs::rename(&uninstaller, &aside))
        {
            report.notes.push(format!(
                "This uninstaller is still running, so it moved itself to {}. You can delete it.",
                aside.display()
            ));
        }
    } else {
        files.push(uninstaller);
    }
    for f in files {
        report.check(&f.display().to_string(), gone_is_fine(std::fs::remove_file(&f)));
    }
    // Fails when it isn't empty, which is what we want.
    if env.dir.exists() && std::fs::remove_dir(&env.dir).is_err() {
        report.notes.push(format!(
            "{} was kept, because it still has files in it.",
            env.dir.display()
        ));
    }
    if remove_settings {
        let r = gone_is_fine(std::fs::remove_file(env.settings.join("settings.json")));
        report.check("Your settings could not be removed", r);
        let _ = std::fs::remove_dir(&env.settings); // only when empty
    } else {
        report.notes.push(r"Your settings in %APPDATA%\Noctis were kept.".into());
    }
    progress(1.0, "Done");
    Ok(report)
}

fn gone_is_fine(r: io::Result<()>) -> io::Result<()> {
    match r {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        r => r,
    }
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
