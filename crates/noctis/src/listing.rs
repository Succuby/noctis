//! Reading, sorting and searching folders. Nothing here touches the UI thread.

use std::cmp::Ordering;
use std::ffi::OsString;
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Condvar, Mutex};

const HIDDEN: u32 = 0x2;
const SYSTEM: u32 = 0x4;
const REPARSE: u32 = 0x400;
const OFFLINE: u32 = 0x1000;
const RECALL_ON_OPEN: u32 = 0x4_0000;
const RECALL_ON_DATA: u32 = 0x40_0000;

#[derive(Clone, Debug)]
pub struct Entry {
    pub name: String,
    pub path: PathBuf,
    /// Lowercase, without the dot; empty for folders.
    pub ext: String,
    pub is_dir: bool,
    pub size: u64,
    pub modified: u64,
    pub created: u64,
    pub attrs: u32,
    key: String,
}

impl Entry {
    pub fn new(path: PathBuf, os_name: OsString, m: &std::fs::Metadata) -> Self {
        let name = os_name.to_string_lossy().into_owned();
        // A junction or a folder symlink opens like a folder.
        let is_dir = m.is_dir() || (m.file_attributes() & 0x10 != 0);
        let ext = if is_dir {
            String::new()
        } else {
            Path::new(&name)
                .extension()
                .map(|e| e.to_string_lossy().to_lowercase())
                .unwrap_or_default()
        };
        Self {
            key: name.to_lowercase(),
            name,
            path,
            ext,
            is_dir,
            size: if is_dir { 0 } else { m.file_size() },
            modified: m.last_write_time(),
            created: m.creation_time(),
            attrs: m.file_attributes(),
        }
    }
    pub fn from_path(path: &Path) -> Option<Self> {
        let m = path.symlink_metadata().ok()?;
        Some(Self::new(path.to_owned(), path.file_name()?.to_owned(), &m))
    }
    pub fn hidden(&self) -> bool {
        self.attrs & HIDDEN != 0
    }
    /// Reading its contents would download it (OneDrive "online-only").
    pub fn online_only(&self) -> bool {
        self.attrs & (OFFLINE | RECALL_ON_DATA | RECALL_ON_OPEN) != 0
    }
}

pub fn read(dir: &Path) -> Result<Vec<Entry>, String> {
    let rd = std::fs::read_dir(dir).map_err(|e| match e.kind() {
        std::io::ErrorKind::PermissionDenied => "You don't have permission to open this folder".into(),
        std::io::ErrorKind::NotFound => "This folder doesn't exist any more".to_owned(),
        _ => e.to_string(),
    })?;
    // On Windows this metadata comes with the listing, without opening files.
    Ok(rd
        .flatten()
        .filter_map(|e| Some(Entry::new(e.path(), e.file_name(), &e.metadata().ok()?)))
        .collect())
}

#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum SortBy {
    Name,
    Modified,
    Type,
    Size,
}

pub fn sort(v: &mut [Entry], by: SortBy, descending: bool) {
    v.sort_by(|a, b| {
        // Folders stay on top in both directions.
        b.is_dir.cmp(&a.is_dir).then_with(|| {
            let name = || natural(&a.key, &b.key);
            let o = match by {
                SortBy::Name => name(),
                SortBy::Modified => a.modified.cmp(&b.modified).then_with(name),
                SortBy::Type => a.ext.cmp(&b.ext).then_with(name),
                SortBy::Size => a.size.cmp(&b.size).then_with(name),
            };
            if descending { o.reverse() } else { o }
        })
    });
}

/// "file2" before "file10".
pub fn natural(a: &str, b: &str) -> Ordering {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    let (mut i, mut j) = (0, 0);
    while i < a.len() && j < b.len() {
        if a[i].is_ascii_digit() && b[j].is_ascii_digit() {
            let run = |s: &[u8], mut k: usize| {
                while k < s.len() && s[k] == b'0' {
                    k += 1;
                }
                let start = k;
                while k < s.len() && s[k].is_ascii_digit() {
                    k += 1;
                }
                (start, k)
            };
            let ((s1, e1), (s2, e2)) = (run(a, i), run(b, j));
            let o = (e1 - s1).cmp(&(e2 - s2)).then_with(|| a[s1..e1].cmp(&b[s2..e2]));
            if o != Ordering::Equal {
                return o;
            }
            (i, j) = (e1, e2);
        } else {
            let o = a[i].cmp(&b[j]);
            if o != Ordering::Equal {
                return o;
            }
            i += 1;
            j += 1;
        }
    }
    // Equal as numbers ("01" and "1") still need a fixed order.
    (a.len() - i).cmp(&(b.len() - j)).then_with(|| a.cmp(b))
}

/// What the search box says: words, `*` and `?`, `ext:pdf,docx`, `size:>10mb`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Query {
    words: Vec<String>,
    exts: Vec<String>,
    min: Option<u64>,
    max: Option<u64>,
}

impl Query {
    pub fn parse(s: &str) -> Self {
        let mut q = Self::default();
        for t in s.to_lowercase().split_whitespace() {
            if let Some(v) = t.strip_prefix("ext:") {
                q.exts.extend(
                    v.split([',', ';'])
                        .map(|e| e.trim_start_matches('.').to_owned())
                        .filter(|e| !e.is_empty()),
                );
            } else if let Some(v) = t.strip_prefix("size:") {
                if let Some(n) = v.strip_prefix('>').and_then(bytes) {
                    q.min = Some(n);
                } else if let Some(n) = v.strip_prefix('<').and_then(bytes) {
                    q.max = Some(n);
                }
            } else {
                q.words.push(t.to_owned());
            }
        }
        q
    }
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
    pub fn matches(&self, e: &Entry) -> bool {
        if (self.min.is_some() || self.max.is_some() || !self.exts.is_empty()) && e.is_dir {
            return false;
        }
        (self.exts.is_empty() || self.exts.contains(&e.ext))
            && self.min.is_none_or(|m| e.size > m)
            && self.max.is_none_or(|m| e.size < m)
            && self.words.iter().all(|w| {
                if w.contains(['*', '?']) { wildcard(w, &e.key) } else { e.key.contains(w.as_str()) }
            })
    }
}

fn bytes(s: &str) -> Option<u64> {
    let at = s.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(s.len());
    let n: f64 = s[..at].parse().ok()?;
    let unit = match s[at..].trim_end_matches('b') {
        "" => 1u64,
        "k" => 1 << 10,
        "m" => 1 << 20,
        "g" => 1 << 30,
        "t" => 1 << 40,
        _ => return None,
    };
    Some((n * unit as f64) as u64)
}

fn wildcard(pattern: &str, s: &str) -> bool {
    let (p, s): (Vec<char>, Vec<char>) = (pattern.chars().collect(), s.chars().collect());
    let (mut i, mut j, mut star) = (0, 0, None);
    while j < s.len() {
        if i < p.len() && (p[i] == '?' || (p[i] == s[j] && p[i] != '*')) {
            i += 1;
            j += 1;
        } else if i < p.len() && p[i] == '*' {
            star = Some((i, j));
            i += 1;
        } else if let Some((si, sj)) = star {
            i = si + 1;
            j = sj + 1;
            star = Some((si, sj + 1));
        } else {
            return false;
        }
    }
    p[i..].iter().all(|c| *c == '*')
}

/// Walks a tree on several threads. `visit` gets every folder's entries; links
/// to other folders are listed but not followed, so loops can't happen.
pub fn walk(root: &Path, stop: &AtomicBool, visit: impl Fn(Vec<Entry>) + Sync) {
    let queue = Mutex::new(vec![root.to_owned()]);
    let ready = Condvar::new();
    let open = AtomicUsize::new(1); // folders queued or being read
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).clamp(2, 8);
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| {
                loop {
                    let dir = {
                        let mut q = queue.lock().unwrap();
                        loop {
                            if stop.load(Relaxed) || open.load(Relaxed) == 0 {
                                ready.notify_all();
                                return;
                            }
                            if let Some(d) = q.pop() {
                                break d;
                            }
                            q = ready
                                .wait_timeout(q, std::time::Duration::from_millis(50))
                                .unwrap()
                                .0;
                        }
                    };
                    if let Ok(entries) = read(&dir) {
                        let subs: Vec<_> = entries
                            .iter()
                            // OneDrive folders are reparse points too, but not links.
                            .filter(|e| e.is_dir && !(e.attrs & REPARSE != 0 && is_link(&e.path)))
                            .map(|e| e.path.clone())
                            .collect();
                        visit(entries);
                        open.fetch_add(subs.len(), Relaxed);
                        queue.lock().unwrap().extend(subs);
                    }
                    open.fetch_sub(1, Relaxed);
                    ready.notify_all();
                }
            });
        }
    });
}
fn is_link(p: &Path) -> bool {
    p.symlink_metadata().map_or(true, |m| m.file_type().is_symlink())
        || std::fs::read_link(p).is_ok()
}

pub const MAX_HITS: usize = 20_000;

/// Finds `query` under `root`; hits arrive in batches through `found`.
pub fn search(root: &Path, query: &Query, hidden: bool, stop: &AtomicBool, found: impl Fn(Vec<Entry>) + Sync) {
    let n = AtomicUsize::new(0);
    walk(root, stop, |mut v| {
        v.retain(|e| query.matches(e) && (hidden || !e.hidden()));
        if !v.is_empty() {
            if n.fetch_add(v.len(), Relaxed) > MAX_HITS {
                stop.store(true, Relaxed);
            }
            found(v);
        }
    });
}

#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct Totals {
    pub files: u64,
    pub folders: u64,
    pub bytes: u64,
}

pub fn totals(paths: &[PathBuf], stop: &Arc<AtomicBool>) -> Totals {
    let t = Mutex::new(Totals::default());
    let add = |v: &[Entry]| {
        let mut t = t.lock().unwrap();
        for e in v {
            if e.is_dir { t.folders += 1 } else { t.files += 1 }
            t.bytes += e.size;
        }
    };
    for p in paths {
        if let Some(e) = Entry::from_path(p) {
            if e.is_dir {
                walk(p, stop, |v| add(&v));
            } else {
                add(&[e]);
            }
        } else if p.is_dir() {
            walk(p, stop, |v| add(&v)); // a drive has no name of its own
        }
    }
    t.into_inner().unwrap()
}

pub fn is_protected(e: &Entry) -> bool {
    e.attrs & (HIDDEN | SYSTEM) == HIDDEN | SYSTEM
}

#[cfg(test)]
mod tests {
    use super::*;
    fn entry(name: &str, size: u64) -> Entry {
        Entry {
            name: name.into(),
            key: name.to_lowercase(),
            path: name.into(),
            ext: name.rsplit_once('.').map_or("", |x| x.1).to_lowercase(),
            is_dir: !name.contains('.'),
            size,
            modified: 0,
            created: 0,
            attrs: 0,
        }
    }
    #[test]
    fn natural_order() {
        let mut v = ["file10", "file2", "File1", "file02", "a"].map(|s| s.to_lowercase());
        v.sort_by(|a, b| natural(a, b));
        assert_eq!(v, ["a", "file1", "file02", "file2", "file10"]);
        assert_eq!(natural("9999999999999999999999", "10000000000000000000000"), Ordering::Less);
    }
    #[test]
    fn folders_first_both_ways() {
        let mut v = vec![entry("b.txt", 1), entry("z", 0), entry("a.txt", 2)];
        for desc in [false, true] {
            sort(&mut v, SortBy::Size, desc);
            assert!(v[0].is_dir);
        }
        assert_eq!(v[1].name, "a.txt");
    }
    #[test]
    fn queries() {
        let m = |q: &str, n: &str, s| Query::parse(q).matches(&entry(n, s));
        assert!(m("rep 20", "Report 2026.PDF", 1));
        assert!(!m("rep 27", "Report 2026.PDF", 1));
        assert!(m("ext:pdf,docx", "a.pdf", 1) && !m("ext:pdf", "a.txt", 1));
        assert!(m("size:>1kb", "a.bin", 2000) && !m("size:>1kb", "a.bin", 1000));
        assert!(m("*.p?f", "a.pdf", 1) && !m("*.p?f", "a.pdfx", 1));
        assert!(!m("size:<1gb", "folder", 0));
        assert!(Query::parse("   ").is_empty());
    }
    #[test]
    fn walks_everything_once() {
        let d = std::env::temp_dir().join(format!("noctis-walk-{}", std::process::id()));
        for i in 0..20 {
            let s = d.join(format!("{i}/x/y"));
            std::fs::create_dir_all(&s).unwrap();
            std::fs::write(s.join("f.bin"), [0u8; 10]).unwrap();
        }
        let t = totals(&[d.clone()], &Default::default());
        std::fs::remove_dir_all(&d).unwrap();
        assert_eq!(t, Totals { files: 20, folders: 60, bytes: 200 });
    }
}
