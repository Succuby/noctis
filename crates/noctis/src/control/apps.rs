//! Installed programs: the classic ones and those from the Store.

use crate::win::{self, message};
use std::path::PathBuf;
use windows::ApplicationModel::PackageSignatureKind;
use windows::Management::Deployment::{PackageManager, PackageTypes};
use windows::core::HSTRING;
use winreg::{RegKey, enums::*};

#[derive(Clone, Debug, PartialEq)]
pub enum How {
    /// The commands the program registered.
    Classic {
        uninstall: String,
        /// One that asks nothing and shows no window, if there is one.
        quiet: Option<String>,
        modify: Option<String>,
        all_users: bool,
    },
    /// Its full package name.
    Store(String),
}
#[derive(Clone, Debug, PartialEq)]
pub struct App {
    pub name: String,
    pub publisher: String,
    pub version: String,
    /// 2026-12-23, or empty.
    pub date: String,
    pub size: u64,
    /// A file, or a place in the shell, that has its icon.
    pub icon: Option<PathBuf>,
    pub folder: Option<PathBuf>,
    pub how: How,
}
impl App {
    pub fn id(&self) -> &str {
        match &self.how {
            How::Classic { uninstall, .. } => uninstall,
            How::Store(n) => n,
        }
    }
    /// Can be removed without another window.
    pub fn is_quiet(&self) -> bool {
        !matches!(self.how, How::Classic { quiet: None, .. })
    }
    pub fn modify(&self) -> Option<&str> {
        match &self.how {
            How::Classic { modify, .. } => modify.as_deref(),
            How::Store(_) => None,
        }
    }
}

pub fn list() -> Vec<App> {
    let mut v = classic();
    v.extend(store().unwrap_or_default());
    v.sort_by_cached_key(|a| (a.name.to_lowercase(), a.version.clone()));
    v.dedup_by(|a, b| (&a.name, &a.version, a.id()) == (&b.name, &b.version, b.id()));
    v
}

fn classic() -> Vec<App> {
    const KEY: &str = r"Microsoft\Windows\CurrentVersion\Uninstall";
    let mut out = vec![];
    for (hive, at) in [
        (HKEY_LOCAL_MACHINE, format!(r"Software\{KEY}")),
        (HKEY_LOCAL_MACHINE, format!(r"Software\WOW6432Node\{KEY}")),
        (HKEY_CURRENT_USER, format!(r"Software\{KEY}")),
    ] {
        let Ok(all) = RegKey::predef(hive).open_subkey(at) else { continue };
        for k in all.enum_keys().flatten().filter_map(|n| all.open_subkey(n).ok()) {
            let text = |n: &str| k.get_value::<String, _>(n).map(|s| s.trim().to_owned()).ok().filter(|s| !s.is_empty());
            let number = |n: &str| k.get_value::<u32, _>(n).unwrap_or(0);
            // The same things Windows itself leaves out: parts and updates of others.
            if number("SystemComponent") == 1 || text("ParentKeyName").is_some() || text("ReleaseType").is_some_and(|r| r.contains("Update") || r == "Hotfix") {
                continue;
            }
            let (Some(name), Some(uninstall)) = (text("DisplayName"), text("UninstallString")) else { continue };
            out.push(App {
                name,
                publisher: text("Publisher").unwrap_or_default(),
                version: text("DisplayVersion").unwrap_or_default(),
                date: text("InstallDate").map(|d| date(&d)).unwrap_or_default(),
                size: number("EstimatedSize") as u64 * 1024,
                icon: text("DisplayIcon").map(|i| icon(&i)),
                folder: text("InstallLocation").map(|f| PathBuf::from(f.trim_matches('"'))),
                how: How::Classic {
                    quiet: text("QuietUninstallString").or_else(|| quiet_msi(&uninstall)),
                    uninstall: remove_command(&uninstall),
                    modify: text("ModifyPath").filter(|_| number("NoModify") == 0),
                    all_users: hive == HKEY_LOCAL_MACHINE,
                },
            });
        }
    }
    out
}
/// `20261223` as a date; anything else is not worth showing.
fn date(d: &str) -> String {
    if d.len() == 8 && d.bytes().all(|b| b.is_ascii_digit()) {
        format!("{}-{}-{}", &d[..4], &d[4..6], &d[6..])
    } else {
        String::new()
    }
}
/// `"C:\x.exe",0` without the number.
fn icon(s: &str) -> PathBuf {
    let s = match s.rsplit_once(',') {
        Some((p, n)) if n.trim().parse::<i32>().is_ok() => p,
        _ => s,
    };
    PathBuf::from(crate::target::expand(s.trim().trim_matches('"')))
}
/// Many installers register `msiexec /I`, which asks to repair or change first.
fn remove_command(s: &str) -> String {
    let l = s.to_lowercase();
    match l.find("/i{").or_else(|| l.find("/i {")) {
        Some(i) if l.contains("msiexec") => format!("{}/X{}", &s[..i], &s[i + 2..]),
        _ => s.to_owned(),
    }
}

/// Windows Installer can always do it without a window.
fn quiet_msi(s: &str) -> Option<String> {
    let id = s.split_once('{')?.1.split_once('}')?.0;
    let ok = s.to_lowercase().contains("msiexec") && id.len() == 36 && id.chars().all(|c| c.is_ascii_hexdigit() || c == '-');
    ok.then(|| format!("msiexec.exe /X{{{id}}} /qn /norestart"))
}

fn store() -> windows::core::Result<Vec<App>> {
    let mut out = vec![];
    for p in PackageManager::new()?.FindPackagesByUserSecurityIdWithPackageTypes(&HSTRING::new(), PackageTypes::Main)? {
        let one = || -> windows::core::Result<Option<App>> {
            // Without a place in Start it is a part of Windows, not a program.
            let Some(first) = p.GetAppListEntries()?.into_iter().next() else { return Ok(None) };
            if p.SignatureKind()? == PackageSignatureKind::System {
                return Ok(None);
            }
            let id = p.Id()?;
            let v = id.Version()?;
            let date = p.InstalledDate().map_or(0, |d| d.UniversalTime as u64);
            Ok(Some(App {
                name: p.DisplayName()?.to_string(),
                publisher: p.PublisherDisplayName()?.to_string(),
                version: format!("{}.{}.{}.{}", v.Major, v.Minor, v.Build, v.Revision),
                date: win::format_time(date).chars().take(10).collect(),
                size: 0,
                icon: Some(format!(r"shell:AppsFolder\{}", first.AppUserModelId()?).into()),
                folder: p.InstalledPath().ok().map(|p| p.to_string().into()),
                how: How::Store(id.FullName()?.to_string()),
            }))
        };
        out.extend(one().ok().flatten());
    }
    Ok(out)
}

/// Removes it in the background, or starts its own uninstaller when that is the
/// only way. Slow.
pub fn uninstall(a: &App) -> Result<Option<String>, String> {
    match &a.how {
        How::Classic { quiet: Some(q), all_users, .. } => {
            let (file, args) = win::split_command(q);
            match win::run_and_wait(if *all_users { "runas" } else { "" }, file, &args)? {
                None => Ok(None),
                // 1605: it was gone already.
                Some(0 | 1605) => Ok(Some(format!("{} was removed", a.name))),
                Some(1641 | 3010) => Ok(Some(format!("{} was removed. Restart to finish", a.name))),
                Some(n) => Err(format!("Its uninstaller ended with number {n}")),
            }
        }
        How::Classic { uninstall, .. } => run(uninstall).map(|_| None),
        How::Store(name) => {
            let r = PackageManager::new()
                .and_then(|m| m.RemovePackageAsync(&HSTRING::from(name)))
                .and_then(|a| a.join())
                .map_err(|e| message(&e))?;
            match r.ErrorText() {
                Ok(t) if !t.is_empty() => Err(t.to_string()),
                _ => Ok(Some(format!("{} was removed", a.name))),
            }
        }
    }
}
/// Runs a registered command; Windows asks for administrator rights if it needs them.
pub fn run(command: &str) -> Result<(), String> {
    let (file, args) = win::split_command(command);
    win::shell_execute("", file, &args, None).map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registered_values() {
        assert_eq!(date("20261223"), "2026-12-23");
        assert_eq!(date("12/23/2026"), "");
        assert_eq!(icon(r#""C:\a, b\x.exe",0"#), PathBuf::from(r"C:\a, b\x.exe"));
        assert_eq!(icon(r"C:\x.ico,-101"), PathBuf::from(r"C:\x.ico"));
        assert_eq!(icon(r"C:\a, b\x.exe"), PathBuf::from(r"C:\a, b\x.exe"));
        assert_eq!(remove_command("MsiExec.exe /I{4D15}"), "MsiExec.exe /X{4D15}");
        assert_eq!(remove_command("msiexec.exe /I {4D15}"), "msiexec.exe /X {4D15}");
        assert_eq!(quiet_msi("MsiExec.exe /I{4D156C5F-BDDD-4835-A0F3-0D00D8812074}").unwrap(), "msiexec.exe /X{4D156C5F-BDDD-4835-A0F3-0D00D8812074} /qn /norestart");
        assert_eq!(quiet_msi(r"C:\x\un.exe {4D156C5F-BDDD-4835-A0F3-0D00D8812074}"), None);
        assert_eq!(quiet_msi("msiexec /X{no}"), None);
        assert_eq!(remove_command(r"C:\x\un.exe /install"), r"C:\x\un.exe /install");
    }

    #[test]
    fn lists_what_is_installed() {
        win::keep_com();
        let t = std::time::Instant::now();
        let v = list();
        let from_store = v.iter().filter(|a| matches!(a.how, How::Store(_))).count();
        let quiet = v.iter().filter(|a| a.is_quiet()).count();
        println!("{} apps, {from_store} from the Store, {quiet} without a window, {:?}", v.len(), t.elapsed());
        for a in &v {
            assert!(!a.name.is_empty() && !a.id().is_empty());
        }
        // Every command must lead to a program, or uninstalling would fail.
        for a in v.iter().filter(|a| matches!(a.how, How::Classic { .. })) {
            let (f, _) = win::split_command(a.id());
            if !std::path::Path::new(&f).is_file() && f.contains('\\') {
                println!("no such program: {} -> {f}", a.name);
            }
        }
    }
}
