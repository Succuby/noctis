//! The Recycle Bin. Windows keeps each deleted item on its own drive as two
//! files: `$R…` is the item itself, `$I…` says where it was and when it went.

use crate::fileops::{self, Op};
use crate::app::pressed;
use crate::folder::menu_item;
use crate::icons::Icons;
use crate::tasks::{header, order, table};
use crate::win::{self, Com, DriveKind, format_size, format_time};
use eframe::egui::*;
use egui_extras::Column;
use noctis_shell::theme::*;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

#[derive(Clone, Debug, PartialEq)]
struct Item {
    /// The `$I` file. Never the same for two items.
    info: PathBuf,
    data: PathBuf,
    /// Where it was.
    from: PathBuf,
    size: u64,
    time: u64,
    folder: bool,
}
impl Item {
    fn name(&self) -> String {
        self.from.file_name().unwrap_or(self.from.as_os_str()).to_string_lossy().into_owned()
    }
    fn place(&self) -> String {
        self.from.parent().unwrap_or(Path::new("")).display().to_string()
    }
}

/// Size, time and former path in a `$I` file.
fn parse(b: &[u8]) -> Option<(u64, u64, PathBuf)> {
    let n = |at: usize| Some(u64::from_le_bytes(b.get(at..at + 8)?.try_into().ok()?));
    let text = match n(0)? {
        1 => b.get(24..)?,
        // Since Windows 10 the length comes first.
        2 => b.get(28..)?,
        _ => return None,
    };
    let w: Vec<u16> = text.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect();
    let p = PathBuf::from(win::from_wide(&w));
    (p.is_absolute() && p.file_name().is_some()).then_some((n(8)?, n(16)?, p))
}
fn read(dir: &Path) -> Vec<Item> {
    let Ok(all) = std::fs::read_dir(dir) else { return vec![] };
    all.flatten().filter_map(|e| {
        let name = e.file_name().to_string_lossy().into_owned();
        let data = dir.join(format!("$R{}", name.strip_prefix("$I")?));
        let folder = data.symlink_metadata().ok()?.is_dir();
        let (size, time, from) = parse(&std::fs::read(e.path()).ok()?)?;
        Some(Item { info: e.path(), data, from, size, time, folder })
    }).collect()
}
/// Everything of this account, and the drives that delete for good right away.
fn read_all() -> (Vec<Item>, Vec<String>) {
    let sid = win::own_sid().unwrap_or_default();
    let (mut items, mut off) = (vec![], vec![]);
    if sid.is_empty() {
        return (items, off);
    }
    for d in win::drives().into_iter().filter(|d| matches!(d.kind, DriveKind::Fixed | DriveKind::Removable)) {
        items.extend(read(&d.root.join("$Recycle.Bin").join(&sid)));
        if d.kind == DriveKind::Fixed && !fileops::recycles(&d.root) {
            off.push(d.root.display().to_string().trim_end_matches('\\').to_owned());
        }
    }
    (items, off)
}

#[derive(Clone, Debug)]
enum Work {
    Restore(Vec<Item>),
    Delete(Vec<Item>),
    Empty,
}
/// Says what was done; `None` when the user stopped it.
fn carry_out(w: &Work, quiet: bool) -> Result<Option<String>, String> {
    let (op, v, done) = match w {
        Work::Empty => {
            use windows::Win32::UI::Shell::*;
            // SAFETY: no pointers involved. The page asked already.
            return unsafe { SHEmptyRecycleBinW(None, None, SHERB_NOCONFIRMATION | SHERB_NOPROGRESSUI | SHERB_NOSOUND) }
                .map(|_| Some("The Recycle Bin is empty".into()))
                .map_err(|e| win::message(&e));
        }
        Work::Restore(v) => {
            for i in v {
                // Its folder may have been deleted since.
                if let Some(p) = i.from.parent() {
                    std::fs::create_dir_all(p).map_err(|e| format!("{}: {e}", p.display()))?;
                }
            }
            (Op::PutBack(v.iter().map(|i| (i.data.clone(), i.from.clone())).collect()), v, "restored")
        }
        Work::Delete(v) => (Op::Delete(v.iter().map(|i| i.data.clone()).collect()), v, "deleted for good"),
    };
    let o = fileops::run(&op, quiet);
    let mut n = 0;
    for i in v.iter().filter(|i| matches!(i.data.symlink_metadata(), Err(e) if e.kind() == std::io::ErrorKind::NotFound)) {
        // Its note is of no use any more; Windows may have removed it already.
        let _ = std::fs::remove_file(&i.info);
        n += 1;
    }
    match o.error {
        Some(e) => Err(e),
        None if n == 0 => Ok(None),
        None => Ok(Some(if let [one] = &v[..] { format!("\"{}\" {done}", one.name()) } else { format!("{n} items {done}") })),
    }
}

enum Got {
    List(Vec<Item>, Vec<String>),
    Done(Result<Option<String>, String>),
}
pub struct Bin {
    items: Option<Vec<Item>>,
    off: Vec<String>,
    query: String,
    sort: (usize, bool),
    picked: HashSet<PathBuf>,
    /// Where a Shift+click starts.
    anchor: Option<PathBuf>,
    ask: Option<Work>,
    reading: bool,
    working: usize,
    at: Instant,
    tx: mpsc::Sender<Got>,
    rx: mpsc::Receiver<Got>,
}

impl Bin {
    pub fn new() -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            items: None, off: vec![], query: String::new(), sort: (2, true), picked: HashSet::new(), anchor: None,
            ask: None, reading: false, working: 0, at: Instant::now(), tx, rx,
        }
    }

    fn job(&self, ctx: &Context, f: impl FnOnce() -> Got + Send + 'static) {
        let (tx, ctx) = (self.tx.clone(), ctx.clone());
        std::thread::spawn(move || {
            let _com = Com::new();
            let _ = tx.send(f());
            ctx.request_repaint();
        });
    }
    fn load(&mut self, ctx: &Context) {
        if !self.reading {
            (self.reading, self.at) = (true, Instant::now());
            self.job(ctx, || {
                let (v, off) = read_all();
                Got::List(v, off)
            });
        }
    }
    fn start(&mut self, ctx: &Context, w: Work) {
        self.working += 1;
        self.job(ctx, move || Got::Done(carry_out(&w, false)));
    }
    /// What to tell the user, and whether it is an error.
    pub fn messages(&mut self) -> Vec<(String, bool)> {
        let mut out = vec![];
        for g in self.rx.try_iter() {
            match g {
                Got::List(v, off) => {
                    self.reading = false;
                    self.picked.retain(|p| v.iter().any(|i| i.info == *p));
                    (self.items, self.off) = (Some(v), off);
                }
                Got::Done(r) => {
                    self.working -= 1;
                    self.at = Instant::now() - Duration::from_secs(60); // read again now
                    match r {
                        Ok(Some(t)) => out.push((t, false)),
                        Ok(None) => {}
                        Err(e) => out.push((e, true)),
                    }
                }
            }
        }
        out
    }

    pub fn ui(&mut self, ui: &mut Ui, icons: &mut Icons, focus: bool) {
        let ctx = ui.ctx().clone();
        // Other programs delete things too.
        if self.items.is_none() || self.at.elapsed() > Duration::from_secs(3) {
            self.load(&ctx);
        }
        ctx.request_repaint_after(Duration::from_secs(3));
        ui.horizontal(|ui| {
            ui.label(bold("Recycle Bin").size(19.0));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let r = ui.add_sized(
                    vec2(ui.available_width().min(300.0), 30.0),
                    TextEdit::singleline(&mut self.query).hint_text("Search the Recycle Bin").prefix(icon('\u{E721}', 13.0).color(MUTED)).margin(Margin::symmetric(8, 6)),
                );
                if focus {
                    r.request_focus();
                }
                if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Escape)) {
                    self.query.clear();
                }
            });
        });
        ui.add_space(6.0);
        let Some(items) = self.items.clone() else {
            ui.spinner();
            return;
        };
        let q = self.query.trim().to_lowercase();
        let mut rows: Vec<&Item> = items.iter().filter(|i| i.from.to_string_lossy().to_lowercase().contains(&q)).collect();
        order(&mut rows, self.sort, |i, c| match c {
            0 => i.name().to_lowercase(),
            1 => i.place().to_lowercase(),
            2 => format!("{:020}", i.time),
            _ => format!("{:020}", i.size),
        });
        // Only what can be seen is acted on.
        let picked: Vec<Item> = rows.iter().filter(|i| self.picked.contains(&i.info)).map(|i| (*i).clone()).collect();
        let mut work = None;
        ui.horizontal(|ui| {
            let (idle, any) = (self.working == 0, !picked.is_empty());
            if ui.add_enabled(any && idle, Button::new("Restore")).clicked() {
                work = Some(Work::Restore(picked.clone()));
            }
            if ui.add_enabled(any && idle, Button::new("Delete for good")).clicked() {
                work = Some(Work::Delete(picked.clone()));
            }
            if ui.add_enabled(!items.is_empty() && idle, Button::new("Empty Recycle Bin")).clicked() {
                work = Some(Work::Empty);
            }
            if !idle {
                ui.spinner();
            }
            let of = if any { &picked } else { &items };
            let n = of.len();
            ui.weak(format!("{n} {}{}, {}", if n == 1 { "item" } else { "items" }, if any { " selected" } else { "" }, format_size(of.iter().map(|i| i.size).sum())));
        });
        if !self.off.is_empty() {
            ui.add(Label::new(RichText::new(format!("The Recycle Bin is turned off for {}. What you delete there is gone right away and doesn't show up here.", self.off.join(", "))).color(WARN)).wrap());
        }
        ui.add_space(4.0);
        if rows.is_empty() {
            ui.weak(if items.is_empty() { "The Recycle Bin is empty." } else { "Nothing found." });
        } else {
            let mut click = None;
            table(ui, "bin")
                .column(Column::initial(280.0).at_least(100.0).clip(true))
                .column(Column::initial(340.0).at_least(100.0).clip(true))
                .column(Column::initial(140.0).at_least(80.0).clip(true))
                .column(Column::remainder().at_least(70.0).clip(true))
                .header(26.0, |mut h| {
                    for (i, c) in ["Name", "Was in", "Deleted", "Size"].into_iter().enumerate() {
                        h.col(|ui| header(ui, i, c, &mut self.sort));
                    }
                })
                .body(|b| b.rows(29.0, rows.len(), |mut r| {
                    let i = rows[r.index()];
                    let on = self.picked.contains(&i.info);
                    r.set_selected(on);
                    r.col(|ui| {
                        let ext = i.from.extension().unwrap_or_default().to_string_lossy().to_lowercase();
                        match if i.folder { None } else { icons.ext_icon(&ext, 32) } {
                            Some(t) => _ = ui.add(Image::new(&t).fit_to_exact_size(vec2(18.0, 18.0))),
                            None => _ = ui.label(icon(if i.folder { '\u{E8B7}' } else { '\u{E7C3}' }, 15.0).color(ACCENT)),
                        }
                        ui.add(Label::new(i.name()).truncate());
                    });
                    for t in [i.place(), format_time(i.time), format_size(i.size)] {
                        r.col(|ui| _ = ui.add(Label::new(RichText::new(t).color(MUTED)).truncate()));
                    }
                    let resp = r.response();
                    if resp.clicked() || (resp.secondary_clicked() && !on) {
                        click = Some(i.info.clone());
                    }
                    resp.context_menu(|ui| {
                        let v = || if on { picked.clone() } else { vec![i.clone()] };
                        if menu_item(ui, '\u{E7A7}', "Restore", "") {
                            work = Some(Work::Restore(v()));
                        }
                        if menu_item(ui, '\u{E74D}', "Delete for good", "Del") {
                            work = Some(Work::Delete(v()));
                        }
                    });
                }));
            if let Some(p) = click {
                let m = ctx.input(|i| i.modifiers);
                let at = |p: &PathBuf| rows.iter().position(|r| r.info == *p);
                if m.shift && let (Some(a), Some(b)) = (self.anchor.as_ref().and_then(at), at(&p)) {
                    self.picked = rows[a.min(b)..=a.max(b)].iter().map(|r| r.info.clone()).collect();
                } else {
                    if !m.command {
                        self.picked.clear();
                    }
                    if !self.picked.remove(&p) {
                        self.picked.insert(p.clone());
                    }
                    self.anchor = Some(p);
                }
            }
        }
        if self.ask.is_none() && !ctx.text_edit_focused() && !Popup::is_any_open(&ctx) {
            if pressed(&ctx, Modifiers::COMMAND, Key::A) {
                self.picked = rows.iter().map(|r| r.info.clone()).collect();
            }
            if pressed(&ctx, Modifiers::NONE, Key::Delete) && !picked.is_empty() && self.working == 0 {
                work = Some(Work::Delete(picked));
            }
        }
        match work {
            Some(w @ Work::Restore(_)) => self.start(&ctx, w),
            Some(w) => self.ask = Some(w),
            None => {}
        }
        self.question(&ctx, &items);
    }

    fn question(&mut self, ctx: &Context, items: &[Item]) {
        let Some(w) = &self.ask else { return };
        let (title, what) = match w {
            Work::Delete(v) if v.len() == 1 => ("Delete for good?", format!("\"{}\"", v[0].name())),
            Work::Delete(v) => ("Delete for good?", format!("These {} items", v.len())),
            _ => ("Empty the Recycle Bin?", format!("Everything in it ({}, {}), on all drives,", if items.len() == 1 { "1 item".into() } else { format!("{} items", items.len()) }, format_size(items.iter().map(|i| i.size).sum()))),
        };
        let mut answer = None;
        let r = Modal::new(Id::unique("bin question")).show(ctx, |ui| {
            ui.set_width(380.0);
            ui.label(bold(title).size(17.0));
            ui.add_space(4.0);
            ui.label(format!("{what} will be deleted for good. This can't be undone."));
            ui.add_space(12.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.add(Button::new(RichText::new("Delete").color(Color32::WHITE)).fill(Color32::from_rgb(150, 32, 48))).clicked() {
                    answer = Some(true);
                }
                let c = ui.button("Cancel");
                // Enter must not delete by accident.
                if ui.memory(|m| m.focused().is_none()) {
                    c.request_focus();
                }
                if c.clicked() {
                    answer = Some(false);
                }
            });
        });
        if answer.is_some() || r.should_close() {
            let w = self.ask.take();
            if let (Some(true), Some(w)) = (answer, w) {
                self.start(ctx, w);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn note(path: &str, size: u64, new: bool) -> Vec<u8> {
        let w = win::wide(path);
        let mut b = [if new { 2u64 } else { 1 }, size, 134_000_000_000_000_000].iter().flat_map(|n| n.to_le_bytes()).collect::<Vec<_>>();
        if new {
            b.extend((w.len() as u32).to_le_bytes());
        }
        b.extend(w.iter().flat_map(|c| c.to_le_bytes()));
        if !new {
            b.resize(24 + 520, 0);
        }
        b
    }

    #[test]
    fn reads_both_kinds_of_notes() {
        for new in [false, true] {
            let b = note(r"C:\Ordner\Bär.txt", 42, new);
            assert_eq!(parse(&b), Some((42, 134_000_000_000_000_000, r"C:\Ordner\Bär.txt".into())));
            for n in 0..b.len() {
                parse(&b[..n]); // a damaged one never panics
            }
        }
        assert_eq!(parse(&note("relative.txt", 1, true)), None);
        assert_eq!(parse(&note(r"C:\", 1, true)), None);
        assert_eq!(parse(&[9; 100]), None);
    }

    /// In a made-up bin, not the real one.
    #[test]
    fn restores_and_deletes() {
        let d = std::env::temp_dir().join(format!("noctis-bin-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(d.join("bin/$RCCCCCC")).unwrap();
        let d = PathBuf::from(fs::canonicalize(&d).unwrap().to_string_lossy().trim_start_matches(r"\\?\"));
        let bin = d.join("bin");
        let to = |n: &str| d.join("gone").join(n);
        for (id, name) in [("AAAAAA.txt", "a.txt"), ("BBBBBB.txt", "b.txt"), ("CCCCCC", "folder"), ("DDDDDD.txt", "lost.txt")] {
            fs::write(bin.join(format!("$I{id}")), note(&to(name).to_string_lossy(), 2, true)).unwrap();
        }
        fs::write(bin.join("$RAAAAAA.txt"), "aa").unwrap();
        fs::write(bin.join("$RBBBBBB.txt"), "bb").unwrap();
        fs::write(bin.join("$RCCCCCC/in.txt"), "cc").unwrap();
        let mut v = read(&bin);
        v.sort_by_key(|i| i.name());
        // The one whose content is missing is left out.
        assert_eq!(v.iter().map(|i| (i.name(), i.folder)).collect::<Vec<_>>(), [("a.txt".into(), false), ("b.txt".into(), false), ("folder".into(), true)]);
        assert_eq!(carry_out(&Work::Delete(vec![v[1].clone()]), true).unwrap().unwrap(), "\"b.txt\" deleted for good");
        // The folder they were in is gone as well and comes back.
        assert_eq!(carry_out(&Work::Restore(vec![v[0].clone(), v[2].clone()]), true).unwrap().unwrap(), "2 items restored");
        assert_eq!(fs::read_to_string(to("a.txt")).unwrap(), "aa");
        assert_eq!(fs::read_to_string(to("folder").join("in.txt")).unwrap(), "cc");
        assert!(!to("b.txt").exists() && read(&bin).is_empty());
        assert_eq!(fs::read_dir(&bin).unwrap().count(), 1, "only the note without content is left");
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn knows_whose_bin() {
        assert!(win::own_sid().unwrap().starts_with("S-1-"));
    }
}
