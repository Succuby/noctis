//! Copy, move, rename, recycle and delete through Windows' own engine
//! (`IFileOperation`): its progress window, conflict questions and UAC prompts.
//! Every operation runs on its own thread; undo works from what really happened.

use crate::win::{self, Com, wide};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use windows::Win32::Foundation::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::DataExchange::*;
use windows::Win32::System::Memory::*;
use windows::Win32::System::Ole::{CF_HDROP, CF_UNICODETEXT, DROPEFFECT_COPY, DROPEFFECT_MOVE};
use windows::Win32::UI::Shell::*;
use windows::core::{HRESULT, PCWSTR, Ref, implement, w};

#[derive(Clone, Debug, PartialEq)]
pub enum Op {
    Copy { from: Vec<PathBuf>, to: PathBuf },
    Move { from: Vec<PathBuf>, to: PathBuf },
    Rename { path: PathBuf, name: String },
    Recycle(Vec<PathBuf>),
    /// For good, without the Recycle Bin.
    Delete(Vec<PathBuf>),
    /// Moves each item to an exact path. Only used to undo.
    PutBack(Vec<(PathBuf, PathBuf)>),
}

impl Op {
    fn label(&self) -> &'static str {
        match self {
            Op::Copy { .. } => "Copy",
            Op::Move { .. } => "Move",
            Op::Rename { .. } => "Rename",
            Op::Recycle(_) => "Delete",
            Op::Delete(_) => "Permanent delete",
            Op::PutBack(_) => "Undo",
        }
    }

    /// What is left of an undo that failed or was stopped halfway.
    pub fn remaining(self) -> Option<Op> {
        let there = |p: &PathBuf| p.symlink_metadata().is_ok();
        match self {
            Op::PutBack(mut v) => {
                v.retain(|x| there(&x.0));
                (!v.is_empty()).then_some(Op::PutBack(v))
            }
            Op::Recycle(mut v) => {
                v.retain(there);
                (!v.is_empty()).then_some(Op::Recycle(v))
            }
            op => Some(op),
        }
    }
}

pub struct Outcome {
    pub label: &'static str,
    pub error: Option<String>,
    /// What takes this back, when it can be taken back.
    pub undo: Option<Op>,
    /// What to select afterwards.
    pub created: Vec<PathBuf>,
    /// The user stopped it, maybe halfway.
    pub cancelled: bool,
    /// Something is different now, whether or not it can be undone.
    pub changed: bool,
}

#[derive(Default)]
struct Log {
    /// (where it was, where it is now)
    moved: Vec<(PathBuf, PathBuf)>,
    created: Vec<PathBuf>,
    cancelled: bool,
    changed: bool,
}

fn path_of(item: &IShellItem) -> Option<PathBuf> {
    // SAFETY: the returned string is freed once, after copying.
    unsafe {
        let p = item
            .GetDisplayName(SIGDN_FILESYSPATH)
            .or_else(|_| item.GetDisplayName(SIGDN_DESKTOPABSOLUTEPARSING))
            .ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const _));
        s.map(PathBuf::from)
    }
}

#[implement(IFileOperationProgressSink)]
struct Sink {
    log: Rc<RefCell<Log>>,
    /// Only the items asked for count; Windows also reports their children.
    asked: Vec<PathBuf>,
    /// Destinations that already existed: undoing onto those would take away
    /// more than this operation added (a merged folder, a replaced file).
    existed: Vec<PathBuf>,
}
impl Sink_Impl {
    fn note(&self, item: Ref<IShellItem>, new: Ref<IShellItem>, hr: HRESULT, copy: bool) {
        if hr.is_err() {
            return;
        }
        let mut log = self.log.borrow_mut();
        log.changed = true;
        let (Some(item), Some(new)) = (item.as_ref(), new.as_ref()) else { return };
        let (Some(old), Some(new)) = (path_of(item), path_of(new)) else { return };
        // Windows reports the case on disk, which may not be the one asked with.
        if !self.asked.iter().any(|a| same_path(a, &old)) {
            return;
        }
        log.created.push(new.clone());
        let clash = self.existed.iter().any(|p| same_path(p, &new));
        if !copy && !clash {
            log.moved.push((old, new));
        } else if clash {
            // Remember that this one can't be undone.
            log.moved.push((PathBuf::new(), new));
        }
    }
}
type R = windows::core::Result<()>;
type Item<'a> = Ref<'a, IShellItem>;
#[allow(non_snake_case)]
impl IFileOperationProgressSink_Impl for Sink_Impl {
    fn StartOperations(&self) -> R { Ok(()) }
    fn FinishOperations(&self, _: HRESULT) -> R { Ok(()) }
    fn PreRenameItem(&self, _: u32, _: Item, _: &PCWSTR) -> R { Ok(()) }
    fn PostRenameItem(&self, _: u32, i: Item, _: &PCWSTR, hr: HRESULT, new: Item) -> R {
        self.note(i, new, hr, false);
        Ok(())
    }
    fn PreMoveItem(&self, _: u32, _: Item, _: Item, _: &PCWSTR) -> R { Ok(()) }
    fn PostMoveItem(&self, _: u32, i: Item, _: Item, _: &PCWSTR, hr: HRESULT, new: Item) -> R {
        self.note(i, new, hr, false);
        Ok(())
    }
    fn PreCopyItem(&self, _: u32, _: Item, _: Item, _: &PCWSTR) -> R { Ok(()) }
    fn PostCopyItem(&self, _: u32, i: Item, _: Item, _: &PCWSTR, hr: HRESULT, new: Item) -> R {
        self.note(i, new, hr, true);
        Ok(())
    }
    fn PreDeleteItem(&self, _: u32, _: Item) -> R { Ok(()) }
    fn PostDeleteItem(&self, _: u32, i: Item, hr: HRESULT, new: Item) -> R {
        self.note(i, new, hr, false);
        Ok(())
    }
    fn PreNewItem(&self, _: u32, _: Item, _: &PCWSTR) -> R { Ok(()) }
    fn PostNewItem(
        &self, _: u32, _: Item, _: &PCWSTR, _: &PCWSTR, _: u32, _: HRESULT, _: Item,
    ) -> R { Ok(()) }
    fn UpdateProgress(&self, _: u32, _: u32) -> R { Ok(()) }
    fn ResetTimer(&self) -> R { Ok(()) }
    fn PauseTimer(&self) -> R { Ok(()) }
    fn ResumeTimer(&self) -> R { Ok(()) }
}

pub fn same_path(a: &Path, b: &Path) -> bool {
    a.as_os_str().to_string_lossy().to_lowercase() == b.as_os_str().to_string_lossy().to_lowercase()
}

fn shell_item(p: &Path) -> windows::core::Result<IShellItem> {
    let w = wide(p);
    // SAFETY: NUL-terminated and alive for the call.
    unsafe { SHCreateItemFromParsingName(PCWSTR(w.as_ptr()), None) }
}

/// Why this can't work, before Windows is asked. Windows refuses these too, but
/// some only after part of the work is done.
fn check(op: &Op) -> Result<(), String> {
    let into_itself = |from: &[PathBuf], to: &Path| {
        let to = to.to_string_lossy().to_lowercase();
        from.iter().find(|f| {
            let f = f.to_string_lossy().to_lowercase();
            to == f || to.starts_with(&format!("{}\\", f.trim_end_matches('\\')))
        }).cloned()
    };
    match op {
        Op::Copy { from, to } | Op::Move { from, to } => match into_itself(from, to) {
            Some(p) => Err(format!("\"{}\" can't go into itself", p.display())),
            None => Ok(()),
        },
        Op::Rename { name, .. } => match valid_name(name) {
            Some(e) => Err(e.into()),
            None => Ok(()),
        },
        _ => Ok(()),
    }
}

pub fn valid_name(name: &str) -> Option<&'static str> {
    if name.trim().is_empty() {
        Some("The name can't be empty")
    } else if name.chars().any(|c| matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|') || c < ' ') {
        Some("A name can't contain \\ / : * ? \" < > |")
    } else if name.ends_with(['.', ' ']) {
        Some("A name can't end with a dot or a space")
    } else {
        None
    }
}

/// Whether deleting there really goes to the Recycle Bin. It doesn't on network
/// drives, when a policy says so, or when the drive's bin is switched off in the
/// Recycle Bin's properties; Windows then deletes for good without a word.
pub fn recycles(path: &Path) -> bool {
    use windows::Win32::Storage::FileSystem::*;
    use winreg::RegKey;
    use winreg::enums::*;
    const EXPLORER: &str = r"Software\Microsoft\Windows\CurrentVersion";
    let on = |root, key: String, value: &str| {
        RegKey::predef(root).open_subkey(key).and_then(|k| k.get_value::<u32, _>(value)).is_ok_and(|v| v != 0)
    };
    for root in [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE] {
        if on(root, format!(r"{EXPLORER}\Policies\Explorer"), "NoRecycleFiles") {
            return false;
        }
    }
    let (p, mut mount, mut volume) = (wide(path), [0u16; 512], [0u16; 64]);
    // SAFETY: buffers with their lengths, and a NUL-terminated path.
    unsafe {
        if GetVolumePathNameW(PCWSTR(p.as_ptr()), &mut mount).is_err() {
            return false;
        }
        let m = PCWSTR(mount.as_ptr());
        // 3: a fixed disk. Others have no bin of their own.
        if GetDriveTypeW(m) != 3 || GetVolumeNameForVolumeMountPointW(m, &mut volume).is_err() {
            return false;
        }
    }
    let volume = win::from_wide(&volume);
    let Some(id) = volume.find('{').and_then(|a| Some(&volume[a..=volume.find('}')?])) else {
        return false;
    };
    !on(HKEY_CURRENT_USER, format!(r"{EXPLORER}\Explorer\BitBucket\Volume\{id}"), "NukeOnDelete")
}

/// Runs on the calling thread, which must not be the UI thread.
pub fn run(op: &Op, quiet: bool) -> Outcome {
    let _com = Com::new();
    let log = Rc::new(RefCell::new(Log::default()));
    let result = check(op).and_then(|_| execute(op, quiet, &log));
    let log = std::mem::take(&mut *log.borrow_mut());
    let undoable = !log.created.is_empty() && log.moved.iter().all(|m| m.0 != Path::new(""));
    let undo = match op {
        _ if !undoable => None,
        Op::Copy { .. } => Some(Op::Recycle(log.created.clone())),
        Op::Move { .. } | Op::Rename { .. } | Op::Recycle(_) => {
            Some(Op::PutBack(log.moved.into_iter().map(|(old, new)| (new, old)).collect()))
        }
        Op::Delete(_) | Op::PutBack(_) => None,
    };
    let created = if matches!(op, Op::Recycle(_) | Op::Delete(_)) { vec![] } else { log.created };
    Outcome { label: op.label(), error: result.err(), undo, created, cancelled: log.cancelled, changed: log.changed }
}

fn execute(op: &Op, quiet: bool, log: &Rc<RefCell<Log>>) -> Result<(), String> {
    let err = |e: windows::core::Error| win::message(&e);
    let (mut asked, dest): (Vec<PathBuf>, Option<&Path>) = match op {
        Op::Copy { from, to } | Op::Move { from, to } => (from.clone(), Some(to)),
        Op::Rename { path, .. } => (vec![path.clone()], None),
        Op::Recycle(v) | Op::Delete(v) => (v.clone(), None),
        Op::PutBack(v) => (v.iter().map(|x| x.0.clone()).collect(), None),
    };
    let inside = |a: &PathBuf| dest.is_some_and(|d| a.parent().is_some_and(|p| same_path(p, d)));
    if matches!(op, Op::Move { .. }) {
        asked.retain(|a| !inside(a)); // already there
        if asked.is_empty() {
            return Ok(());
        }
    }
    let same_folder = asked.iter().any(inside);
    let existed = match dest {
        // Windows merges a folder renamed onto another one.
        None if let Op::Rename { path, name } = op => {
            let to = path.with_file_name(name);
            if !same_path(&to, path) && to.symlink_metadata().is_ok() { vec![to] } else { vec![] }
        }
        Some(d) if !same_folder => asked
            .iter()
            .filter_map(|a| a.file_name().map(|n| d.join(n)))
            .filter(|p| p.symlink_metadata().is_ok())
            .collect(),
        _ => vec![],
    };
    // SAFETY: COM is initialized on this thread; every string outlives its call.
    unsafe {
        let fo: IFileOperation =
            CoCreateInstance(&FileOperation, None, CLSCTX_ALL).map_err(err)?;
        let mut flags = FOF_NOCONFIRMMKDIR | FOFX_SHOWELEVATIONPROMPT;
        match op {
            Op::Recycle(_) => flags |= FOF_ALLOWUNDO | FOFX_RECYCLEONDELETE | FOF_WANTNUKEWARNING,
            // The app asked already.
            Op::Delete(_) => flags |= FOF_NOCONFIRMATION,
            _ => flags |= FOF_ALLOWUNDO,
        }
        if same_folder {
            flags |= FOF_RENAMEONCOLLISION; // "name - Copy"
        }
        if quiet {
            flags |= FOF_SILENT | FOF_NOERRORUI | FOF_NOCONFIRMATION;
            flags &= !FOFX_SHOWELEVATIONPROMPT;
        }
        fo.SetOperationFlags(flags).map_err(err)?;
        if !quiet && !win::main_hwnd().is_invalid() {
            let _ = fo.SetOwnerWindow(win::main_hwnd());
        }
        let sink: IFileOperationProgressSink =
            Sink { log: log.clone(), asked: asked.clone(), existed }.into();
        let cookie = fo.Advise(&sink).map_err(err)?;
        let target = dest.map(shell_item).transpose().map_err(err)?;
        let mut failed = vec![];
        let mut queued = 0;
        for p in &asked {
            let item = match shell_item(p) {
                Ok(i) => i,
                // One item that is gone must not keep the others from coming back.
                Err(e) if matches!(op, Op::PutBack(_)) => {
                    failed.push(format!("{}: {}", p.display(), err(e)));
                    continue;
                }
                Err(e) => return Err(format!("{}: {}", p.display(), err(e))),
            };
            match op {
                Op::Copy { .. } => fo.CopyItem(&item, target.as_ref(), None, None),
                Op::Move { .. } => fo.MoveItem(&item, target.as_ref(), None, None),
                Op::Rename { name, .. } => {
                    let n = wide(name);
                    fo.RenameItem(&item, PCWSTR(n.as_ptr()), None)
                }
                Op::Recycle(_) | Op::Delete(_) => fo.DeleteItem(&item, None),
                Op::PutBack(v) => {
                    let Some((_, to)) = v.iter().find(|x| x.0 == *p) else { continue };
                    let (Some(dir), Some(name)) = (to.parent(), to.file_name()) else { continue };
                    let n = wide(name);
                    let dir = match shell_item(dir) {
                        Ok(d) => d,
                        Err(e) => {
                            failed.push(format!("{}: {}", dir.display(), err(e)));
                            continue;
                        }
                    };
                    fo.MoveItem(&item, &dir, PCWSTR(n.as_ptr()), None)
                }
            }
            .map_err(err)?;
            queued += 1;
        }
        let r = if queued > 0 { fo.PerformOperations() } else { Ok(()) };
        let aborted = queued > 0 && fo.GetAnyOperationsAborted().is_ok_and(|b| b.as_bool());
        let _ = fo.Unadvise(cookie);
        let stopped = |e: &windows::core::Error| {
            e.code() == COPYENGINE_E_USER_CANCELLED || e.code() == HRESULT::from_win32(ERROR_CANCELLED.0)
        };
        match r {
            // The user pressed Cancel: not an error to report.
            Err(e) if stopped(&e) => log.borrow_mut().cancelled = true,
            r => {
                log.borrow_mut().cancelled = aborted;
                r.map_err(err)?;
            }
        }
        if failed.is_empty() { Ok(()) } else { Err(failed.join("\n")) }
    }
}

/// "New folder", "New folder (2)"…
pub fn free_name(dir: &Path, stem: &str, ext: &str) -> PathBuf {
    let dot = if ext.is_empty() { String::new() } else { format!(".{ext}") };
    (1..)
        .map(|i| match i {
            1 => dir.join(format!("{stem}{dot}")),
            i => dir.join(format!("{stem} ({i}){dot}")),
        })
        .find(|p| p.symlink_metadata().is_err())
        .expect("an unused name")
}

// ---- Clipboard, in the format every Windows program understands ----

struct Clipboard;
impl Clipboard {
    fn open() -> Option<Self> {
        for _ in 0..10 {
            // SAFETY: closed in Drop.
            if unsafe { OpenClipboard(Some(win::main_hwnd())) }.is_ok() {
                return Some(Self);
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        None
    }
    fn put(&self, format: u32, bytes: &[u8]) -> bool {
        // SAFETY: the block is `bytes.len()` long; Windows owns it once set.
        unsafe {
            let Ok(h) = GlobalAlloc(GMEM_MOVEABLE, bytes.len()) else { return false };
            let p = GlobalLock(h) as *mut u8;
            if p.is_null() {
                return false;
            }
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len());
            let _ = GlobalUnlock(h);
            SetClipboardData(format, Some(HANDLE(h.0))).is_ok()
        }
    }
}
impl Drop for Clipboard {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseClipboard();
        }
    }
}
fn effect_format() -> u32 {
    unsafe { RegisterClipboardFormatW(w!("Preferred DropEffect")) }
}

pub fn clipboard_set(paths: &[PathBuf], cut: bool) -> bool {
    let Some(c) = Clipboard::open() else { return false };
    // DROPFILES: offset of the list, point, fNC, fWide; then the names.
    let mut b: Vec<u8> = [20u32, 0, 0, 0, 1].iter().flat_map(|v| v.to_le_bytes()).collect();
    for p in paths {
        b.extend(wide(p).iter().flat_map(|c| c.to_le_bytes()));
    }
    b.extend([0, 0]);
    let effect = if cut { DROPEFFECT_MOVE.0 } else { DROPEFFECT_COPY.0 };
    unsafe {
        let _ = EmptyClipboard();
    }
    c.put(CF_HDROP.0 as u32, &b) && c.put(effect_format(), &effect.to_le_bytes())
}

/// Changes whenever any program puts something on the clipboard.
pub fn clipboard_number() -> u32 {
    unsafe { GetClipboardSequenceNumber() }
}

/// The files on the clipboard, and whether they were cut.
pub fn clipboard_get() -> Option<(Vec<PathBuf>, bool)> {
    let _c = Clipboard::open()?;
    // SAFETY: the handles belong to the clipboard, which stays open meanwhile.
    unsafe {
        let drop = HDROP(GetClipboardData(CF_HDROP.0 as u32).ok()?.0);
        let paths = (0..DragQueryFileW(drop, u32::MAX, None))
            .map(|i| {
                let mut buf = vec![0u16; DragQueryFileW(drop, i, None) as usize + 1];
                let n = DragQueryFileW(drop, i, Some(&mut buf)) as usize;
                use std::os::windows::ffi::OsStringExt;
                PathBuf::from(std::ffi::OsString::from_wide(&buf[..n]))
            })
            .collect::<Vec<_>>();
        let cut = GetClipboardData(effect_format()).ok().is_some_and(|h| {
            let g = HGLOBAL(h.0);
            let p = GlobalLock(g) as *const u32;
            let cut = !p.is_null() && GlobalSize(g) >= 4 && *p & DROPEFFECT_MOVE.0 != 0;
            let _ = GlobalUnlock(g);
            cut
        });
        (!paths.is_empty()).then_some((paths, cut))
    }
}

pub fn clipboard_text() -> Option<String> {
    let _c = Clipboard::open()?;
    // SAFETY: as above; the length is bounded by the block's size.
    unsafe {
        let g = HGLOBAL(GetClipboardData(CF_UNICODETEXT.0 as u32).ok()?.0);
        let p = GlobalLock(g) as *const u16;
        if p.is_null() {
            return None;
        }
        let s = win::from_wide(std::slice::from_raw_parts(p, GlobalSize(g) / 2));
        let _ = GlobalUnlock(g);
        Some(s)
    }
}

/// After a cut was pasted, so it can't be pasted twice.
pub fn clipboard_clear() {
    if let Some(_c) = Clipboard::open() {
        unsafe {
            let _ = EmptyClipboard();
        }
    }
}

/// Drags files out into other programs. Blocks until the drop; UI thread only.
pub fn drag_out(paths: &[PathBuf]) {
    // SAFETY: the ID lists are freed after the array has copied them.
    unsafe {
        let ids: Vec<_> = paths
            .iter()
            .filter_map(|p| {
                let w = wide(p);
                let mut id = std::ptr::null_mut();
                SHParseDisplayName(PCWSTR(w.as_ptr()), None, &mut id, 0, None).ok()?;
                Some(id as *const _)
            })
            .collect();
        if ids.is_empty() {
            return;
        }
        if let Ok(items) = SHCreateShellItemArrayFromIDLists(&ids)
            && let Ok(data) = items.BindToHandler::<_, IDataObject>(None, &BHID_DataObject)
        {
            let _ = SHDoDragDrop(
                Some(win::main_hwnd()),
                &data,
                None,
                DROPEFFECT_COPY | DROPEFFECT_MOVE,
            );
        }
        for id in ids {
            CoTaskMemFree(Some(id as *const _));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    struct Dir(PathBuf);
    impl Dir {
        fn new(name: &str) -> Self {
            let base = std::env::var_os("NOCTIS_TEST_DIR").map_or_else(std::env::temp_dir, PathBuf::from);
            let d = base.join(format!("noctis-op-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&d);
            fs::create_dir_all(&d).unwrap();
            // Windows reports long names; the temp folder may be a short one.
            Self(PathBuf::from(fs::canonicalize(&d).unwrap().to_string_lossy().trim_start_matches(r"\\?\")))
        }
        fn file(&self, rel: &str, text: &str) -> PathBuf {
            let p: PathBuf = self.0.join(rel).components().collect();
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(&p, text).unwrap();
            p
        }
    }
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    fn go(op: Op) -> Outcome {
        let o = run(&op, true);
        assert_eq!(o.error, None, "{op:?}");
        o
    }

    #[test]
    fn copy_and_undo() {
        let d = Dir::new("copy");
        let (a, to) = (d.file("src/sub/a.txt", "hi"), d.0.join("dst"));
        fs::create_dir(&to).unwrap();
        let o = go(Op::Copy { from: vec![d.0.join("src")], to: to.clone() });
        assert_eq!(fs::read_to_string(to.join("src/sub/a.txt")).unwrap(), "hi");
        assert_eq!(o.created, [to.join("src")]);
        go(o.undo.unwrap());
        assert!(!to.join("src").exists() && a.exists());
    }

    #[test]
    fn move_rename_and_undo() {
        let d = Dir::new("move");
        let (a, to) = (d.file("a.txt", "hi"), d.0.join("dst"));
        fs::create_dir(&to).unwrap();
        let o = go(Op::Move { from: vec![a.clone()], to: to.clone() });
        assert!(!a.exists() && to.join("a.txt").exists());
        go(o.undo.unwrap());
        assert!(a.exists() && !to.join("a.txt").exists());
        let o = go(Op::Rename { path: a.clone(), name: "b.md".into() });
        assert!(d.0.join("b.md").exists());
        go(o.undo.unwrap());
        assert!(a.exists());
    }

    #[test]
    fn recycle_and_undo() {
        let d = Dir::new("bin");
        let (a, b) = (d.file("a.txt", "hi"), d.file("folder/b.txt", "yo"));
        let o = go(Op::Recycle(vec![a.clone(), d.0.join("folder")]));
        assert!(!a.exists() && !b.exists());
        if !recycles(&d.0) {
            // This PC deletes for good; then nothing may claim otherwise.
            assert!(o.undo.is_none());
            println!("NOTE: the Recycle Bin is off for {}", d.0.display());
            return;
        }
        go(o.undo.expect("recycling can be undone"));
        assert_eq!(fs::read_to_string(&a).unwrap(), "hi");
        assert_eq!(fs::read_to_string(&b).unwrap(), "yo");
    }

    #[test]
    fn delete_for_good() {
        let d = Dir::new("del");
        let a = d.file("a.txt", "hi");
        let o = go(Op::Delete(vec![a.clone()]));
        assert!(!a.exists() && o.undo.is_none());
    }

    #[test]
    fn merging_is_not_undone_by_deleting_the_old_folder() {
        let d = Dir::new("merge");
        d.file("src/new.txt", "new");
        let old = d.file("dst/src/old.txt", "old");
        let o = go(Op::Copy { from: vec![d.0.join("src")], to: d.0.join("dst") });
        assert!(d.0.join("dst/src/new.txt").exists());
        assert!(o.undo.is_none(), "undo would take old.txt away too");
        assert!(old.exists());
    }

    #[test]
    fn copy_beside_itself_gets_a_new_name() {
        let d = Dir::new("dup");
        let a = d.file("a.txt", "hi");
        let o = go(Op::Copy { from: vec![a.clone()], to: d.0.clone() });
        assert!(a.exists());
        assert_eq!(fs::read_dir(&d.0).unwrap().count(), 2);
        assert_ne!(o.created[0], a);
    }

    #[test]
    fn a_folder_never_goes_into_itself() {
        let d = Dir::new("self");
        d.file("a/b/c.txt", "hi");
        for op in [
            Op::Move { from: vec![d.0.join("a")], to: d.0.join("a/b").components().collect() },
            Op::Copy { from: vec![d.0.join("a")], to: d.0.join("a") },
        ] {
            assert!(run(&op, true).error.is_some());
        }
        assert!(d.0.join("a/b/c.txt").exists());
        // "a2" only starts with the same letters.
        fs::create_dir(d.0.join("a2")).unwrap();
        go(Op::Copy { from: vec![d.0.join("a")], to: d.0.join("a2") });
    }

    #[test]
    fn renaming_onto_a_folder_is_not_undone_by_moving_its_files() {
        let d = Dir::new("onto");
        d.file("a/new.txt", "new");
        let old = d.file("b/old.txt", "old");
        let o = run(&Op::Rename { path: d.0.join("a"), name: "b".into() }, true);
        assert!(o.undo.is_none(), "undo would take old.txt away too");
        assert!(old.exists());
        // Only changing the case is a normal rename.
        let o = go(Op::Rename { path: d.0.join("b"), name: "B".into() });
        assert!(o.undo.is_some());
    }

    #[test]
    fn moves_the_rest_when_one_is_already_there() {
        let d = Dir::new("some");
        let (a, b) = (d.file("dst/a.txt", "a"), d.file("src/b.txt", "b"));
        let o = go(Op::Move { from: vec![a.clone(), b.clone()], to: d.0.join("dst") });
        assert!(a.exists() && !b.exists() && d.0.join("dst/b.txt").exists());
        go(o.undo.unwrap());
        assert!(a.exists() && b.exists());
    }

    #[test]
    fn undo_works_when_the_case_differs() {
        let d = Dir::new("case");
        let a = d.file("a.txt", "a");
        fs::create_dir(d.0.join("dst")).unwrap();
        let o = go(Op::Move { from: vec![d.0.join("A.TXT")], to: d.0.join("DST") });
        assert!(o.changed);
        go(o.undo.expect("can be undone"));
        assert!(a.exists());
    }

    #[test]
    fn a_missing_item_does_not_stop_the_rest_of_an_undo() {
        let d = Dir::new("rest");
        let (a, b, dst) = (d.file("a.txt", "a"), d.file("b.txt", "b"), d.0.join("dst"));
        fs::create_dir(&dst).unwrap();
        let undo = go(Op::Move { from: vec![a.clone(), b.clone()], to: dst.clone() }).undo.unwrap();
        fs::remove_file(dst.join("a.txt")).unwrap();
        let o = run(&undo, true);
        assert!(o.error.unwrap().contains("a.txt"));
        assert!(b.exists());
        assert_eq!(undo.remaining(), None);
    }

    #[test]
    fn a_permanent_delete_counts_as_a_change() {
        let d = Dir::new("changed");
        let a = d.file("a.txt", "a");
        assert!(go(Op::Delete(vec![a])).changed);
        assert!(!go(Op::Move { from: vec![d.file("b.txt", "b")], to: d.0.clone() }).changed);
    }

    #[test]
    fn names() {
        assert!(valid_name("a.txt").is_none());
        for bad in ["", "  ", "a/b", "a:b", "x.", "a?"] {
            assert!(valid_name(bad).is_some(), "{bad}");
        }
    }
}

