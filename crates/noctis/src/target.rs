//! What the command line (and so Windows, as the folder handler) asks to open.

use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    /// Nothing asked for: start, or come to the front.
    Show,
    Home,
    Dir(PathBuf),
    /// Open its folder and select it.
    Select(PathBuf),
    Tasks,
    Control,
    Bin,
    /// Network, libraries…: places only File Explorer can show.
    Explorer(String),
}

const THIS_PC: &str = "::{20d04fe0-3aea-1069-a2d8-08002b30309d}";
const HOME: &str = "::{f874310e-b6b7-47dc-bc84-b9e6b38f5903}";
const BIN: &str = "::{645ff040-5081-101b-9f08-00aa002f954e}";
const QUICK: &str = "::{679f85cb-0220-4080-b29b-5540cc05aab6}";

pub fn parse(args: &[String]) -> Target {
    parse_in(args, std::env::current_dir().ok().as_deref())
}

/// Relative paths start at `base`. Asks the disk: not for the UI thread.
pub fn parse_in(args: &[String], base: Option<&Path>) -> Target {
    let mut select = false;
    for a in args {
        let l = a.to_lowercase();
        match l.as_str() {
            "--taskmgr" => return Target::Tasks,
            "--control" => return Target::Control,
            "--home" => return Target::Home,
            "--select" | "/select," => select = true,
            _ => {
                if let Some(rest) = l.strip_prefix("/select,") {
                    return one(&a[a.len() - rest.len()..], true, base);
                }
                return one(a, select, base);
            }
        }
    }
    Target::Show
}

fn one(arg: &str, select: bool, base: Option<&Path>) -> Target {
    // `"C:\"` reaches us as `C:"`: the backslash escaped the closing quote.
    let s = arg.trim().trim_matches('"').trim();
    let l = s.to_lowercase();
    let id = l.strip_prefix("shell:").filter(|r| r.starts_with("::")).unwrap_or(&l);
    if s.is_empty() || [THIS_PC, HOME, QUICK].contains(&id) {
        return Target::Home;
    }
    if id == BIN || l == "shell:recyclebinfolder" {
        return Target::Bin;
    }
    if l.starts_with("::") || l.starts_with("shell:") {
        return Target::Explorer(if l.starts_with("::") { format!("shell:{s}") } else { s.into() });
    }
    let s = match l.strip_prefix("file:") {
        Some(_) => from_url(&s[5..]),
        None => s.to_owned(),
    };
    let mut p = PathBuf::from(expand(&s.replace('/', "\\")));
    if p.as_os_str().len() == 2 && p.to_string_lossy().ends_with(':') {
        p.push("\\"); // "C:" alone means the current folder on C
    }
    if p.is_relative()
        && let Some(d) = base
    {
        p = d.join(p);
    }
    // Drops "." and doubled separators, so the same folder always looks the same.
    let mut clean = PathBuf::new();
    for c in p.components() {
        // ".." goes up, but never above the drive.
        if c == std::path::Component::ParentDir { clean.pop(); } else { clean.push(c) }
    }
    let p = clean;
    if select || p.is_file() { Target::Select(p) } else { Target::Dir(p) }
}

fn from_url(s: &str) -> String {
    let s = s.trim_start_matches("///");
    let b = s.as_bytes();
    let (mut out, mut i) = (vec![], 0);
    while i < b.len() {
        let hex = |c: u8| (c as char).to_digit(16).map(|d| d as u8);
        if b[i] == b'%'
            && i + 2 < b.len()
            && let (Some(h), Some(l)) = (hex(b[i + 1]), hex(b[i + 2]))
        {
            out.push(h * 16 + l);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// `%APPDATA%\x`, as File Explorer's address bar takes it.
pub fn expand(s: &str) -> String {
    let parts: Vec<&str> = s.split('%').collect();
    if parts.len() < 3 {
        return s.to_owned();
    }
    let mut out = parts[0].to_owned();
    let mut i = 1;
    while i < parts.len() {
        match std::env::var(parts[i]) {
            Ok(v) if i + 1 < parts.len() => {
                out += &v;
                out += parts[i + 1];
                i += 2;
            }
            _ => {
                out.push('%');
                out += parts[i];
                i += 1;
            }
        }
    }
    out
}

/// Hands a place to File Explorer. If Explorer ever hands the same one straight
/// back to us, stop instead of passing it round forever.
pub fn to_explorer(place: &str) -> Result<(), String> {
    let mark = std::env::temp_dir().join("noctis-handoff.txt");
    let recent = mark
        .metadata()
        .and_then(|m| m.modified())
        .is_ok_and(|t| t.elapsed().is_ok_and(|e| e.as_secs() < 3));
    if recent && std::fs::read_to_string(&mark).is_ok_and(|s| s == place) {
        return Err(format!("File Explorer can't show {place}"));
    }
    let _ = std::fs::write(&mark, place);
    std::process::Command::new(explorer()).arg(place).spawn().map(drop).map_err(|e| e.to_string())
}
/// The real one, not whatever `explorer.exe` lies in the current folder.
pub fn explorer() -> PathBuf {
    Path::new(&std::env::var_os("WINDIR").unwrap_or_else(|| "C:\\Windows".into()))
        .join("explorer.exe")
}

#[cfg(test)]
mod tests {
    use super::*;
    fn p(a: &[&str]) -> Target {
        parse(&a.iter().map(|s| s.to_string()).collect::<Vec<_>>())
    }
    #[test]
    fn what_windows_passes() {
        assert_eq!(p(&[]), Target::Show);
        assert_eq!(p(&["C:\""]), Target::Dir("C:\\".into()));
        assert_eq!(p(&["C:\\"]), Target::Dir("C:\\".into()));
        assert_eq!(p(&[r"C:\Windows\"]), Target::Dir(r"C:\Windows".into()));
        assert_eq!(p(&[r"C:\Windows\explorer.exe"]), Target::Select(r"C:\Windows\explorer.exe".into()));
        assert_eq!(p(&[r"/select,C:\Windows\System32"]), Target::Select(r"C:\Windows\System32".into()));
        assert_eq!(p(&["/select,", r"C:\Windows"]), Target::Select(r"C:\Windows".into()));
        assert_eq!(p(&["file:///C:/Program%20Files"]), Target::Dir(r"C:\Program Files".into()));
        assert_eq!(p(&["::{20D04FE0-3AEA-1069-A2D8-08002B30309D}"]), Target::Home);
        assert_eq!(p(&["::{26EE0668-A00A-44D7-9371-BEB064C98683}"]),
            Target::Explorer("shell:::{26EE0668-A00A-44D7-9371-BEB064C98683}".into()));
        assert_eq!(p(&[r"\\server\share\x"]), Target::Dir(r"\\server\share\x".into()));
        for b in ["::{645FF040-5081-101B-9F08-00AA002F954E}", "shell:::{645FF040-5081-101B-9F08-00AA002F954E}", "shell:RecycleBinFolder"] {
            assert_eq!(p(&[b]), Target::Bin);
        }
        assert_eq!(p(&["--taskmgr"]), Target::Tasks);
        assert_eq!(p(&["--control"]), Target::Control);
    }
    #[test]
    fn variables() {
        let w = std::env::var("WINDIR").unwrap();
        assert_eq!(expand(r"%WINDIR%\x"), format!(r"{w}\x"));
        assert_eq!(expand("100% sure"), "100% sure");
        assert_eq!(expand("%nope_x%y"), "%nope_x%y");
    }
}
