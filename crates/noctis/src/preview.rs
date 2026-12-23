//! The panel beside the list: a picture or the first lines, and the facts.

use crate::folder::{Look, Pane, Types, paint_folder, text_in};
use crate::icons::{Icons, is_picture};
use crate::listing::{self, Entry, Totals};
use crate::win;
use eframe::egui::*;
use noctis_shell::theme::*;
use std::io::Read;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, mpsc};

const TEXT_EXT: [&str; 52] = [
    "txt", "md", "log", "json", "toml", "yaml", "yml", "xml", "html", "htm", "css", "js", "ts",
    "tsx", "jsx", "rs", "py", "c", "h", "cpp", "hpp", "cs", "java", "kt", "go", "rb", "php", "sh",
    "ps1", "psm1", "bat", "cmd", "ini", "cfg", "conf", "csv", "tsv", "sql", "lua", "r", "swift",
    "gitignore", "env", "reg", "inf", "srt", "tex", "vue", "svelte", "lock", "properties", "gradle",
];

#[derive(Default)]
pub struct Preview {
    version: Option<(u64, u64, u64)>,
    showing: Option<(Vec<PathBuf>, u64)>,
    text: Option<String>,
    totals: Option<Totals>,
    counting: bool,
    stop: Arc<AtomicBool>,
    rx: Option<mpsc::Receiver<Msg>>,
}
enum Msg {
    Text(String),
    Totals(Totals),
}

impl Preview {
    fn load(&mut self, ctx: &Context, one: Option<&Entry>) {
        self.stop.store(true, Relaxed);
        self.stop = Default::default();
        (self.text, self.totals, self.counting, self.rx) = (None, None, false, None);
        let Some(e) = one.cloned() else { return };
        if !e.is_dir && TEXT_EXT.contains(&e.ext.as_str()) && !e.online_only() {
            let (tx, rx) = mpsc::channel();
            self.rx = Some(rx);
            let ctx = ctx.clone();
            std::thread::spawn(move || {
                let mut b = vec![];
                if let Ok(f) = std::fs::File::open(&e.path) {
                    let _ = f.take(32 * 1024).read_to_end(&mut b);
                }
                let _ = tx.send(Msg::Text(decode(&b)));
                ctx.request_repaint();
            });
        }
    }

    fn count(&mut self, ctx: &Context, paths: Vec<PathBuf>) {
        let (tx, rx) = mpsc::channel();
        self.rx = Some(rx);
        self.counting = true;
        let (ctx, stop) = (ctx.clone(), self.stop.clone());
        std::thread::spawn(move || {
            let t = listing::totals(&paths, &stop);
            if !stop.load(Relaxed) {
                let _ = tx.send(Msg::Totals(t));
                ctx.request_repaint();
            }
        });
    }

    pub fn ui(&mut self, ui: &mut Ui, pane: &Pane, st: &Look, icons: &mut Icons, types: &mut Types) {
        let chosen = pane.chosen();
        let one = if let [i] = chosen.at[..] { Some(&pane.items[i]) } else { None };
        // Something changed; look closer whether it matters here.
        if self.version != Some(pane.version()) {
            self.version = Some(pane.version());
            let key = (pane.selection(), pane.selected_entries().map(|e| e.modified).max().unwrap_or(0));
            if self.showing.as_ref() != Some(&key) {
                self.load(ui.ctx(), one);
                self.showing = Some(key);
            }
        }
        if let Some(m) = self.rx.as_ref().and_then(|r| r.try_recv().ok()) {
            match m {
                Msg::Text(t) => self.text = Some(t),
                Msg::Totals(t) => (self.totals, self.counting) = (Some(t), false),
            }
        }
        let w = ui.available_width();
        if chosen.at.is_empty() {
            ui.add_space(ui.available_height() * 0.4);
            ui.vertical_centered(|ui| {
                ui.label(icon('\u{E8FF}', 34.0).color(SELECT));
                ui.weak("Select something to see it here");
            });
            return;
        }
        ScrollArea::vertical().id_salt("preview").auto_shrink(false).show(ui, |ui| {
            ui.set_max_width(w);
            if let Some(e) = one {
                self.one(ui, w, e, st, icons, types);
            } else {
                ui.add_space(12.0);
                ui.label(bold(format!("{} items", chosen.at.len())).size(17.0));
                fact(ui, w, "Files", &win::format_size(chosen.bytes));
                if chosen.folders {
                    self.totals_ui(ui, w, || pane.selection());
                }
            }
        });
    }

    fn one(&mut self, ui: &mut Ui, w: f32, e: &Entry, _st: &Look, icons: &mut Icons, types: &mut Types) {
        let picture = is_picture(&e.ext);
        let (r, _) = ui.allocate_exact_size(vec2(w, if picture { w * 0.8 } else { 110.0 }), Sense::hover());
        ui.painter().rect_filled(r, 8, PANEL);
        if e.is_dir {
            paint_folder(ui.painter(), Rect::from_center_size(r.center(), Vec2::splat(76.0)), 1.0);
        } else if let Some(t) = icons.thumb(e, 512) {
            let s = t.resolution_vec2();
            let room = r.shrink(6.0).size();
            let k = (room.x / s.x).min(room.y / s.y).min(1.0);
            let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
            ui.painter().image(t.id(), Rect::from_center_size(r.center(), s * k), uv, Color32::WHITE);
        }
        ui.add_space(6.0);
        ui.add(Label::new(bold(&e.name).size(15.0)).wrap());
        ui.add_space(4.0);
        fact(ui, w, "Type", &types.name(e));
        if !e.is_dir {
            fact(ui, w, "Size", &win::format_size(e.size));
        }
        fact(ui, w, "Modified", &types.time(e.modified));
        fact(ui, w, "Created", &types.time(e.created));
        let mut a = vec![];
        for (bit, name) in [(1, "Read-only"), (2, "Hidden"), (4, "System"), (0x4000, "Encrypted"), (0x800, "Compressed")] {
            if e.attrs & bit != 0 {
                a.push(name);
            }
        }
        if e.online_only() {
            a.push("Online only");
        }
        if !a.is_empty() {
            fact(ui, w, "Attributes", &a.join(", "));
        }
        if e.is_dir {
            self.totals_ui(ui, w, || vec![e.path.clone()]);
        }
        if let Some(t) = &self.text {
            ui.add_space(6.0);
            Frame::new().fill(PANEL).corner_radius(8).inner_margin(8).show(ui, |ui| {
                ui.set_width(w - 16.0);
                ui.add(Label::new(RichText::new(t).monospace().size(11.0).color(MUTED)).wrap());
            });
        }
    }

    fn totals_ui(&mut self, ui: &mut Ui, w: f32, paths: impl FnOnce() -> Vec<PathBuf>) {
        if let Some(t) = self.totals {
            fact(ui, w, "Contains", &format!("{} files, {} folders", t.files, t.folders));
            fact(ui, w, "Total size", &win::format_size(t.bytes));
        } else if self.counting {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.weak("Counting…");
            });
        } else if ui.button("Calculate size").clicked() {
            self.count(ui.ctx(), paths());
        }
    }
}

fn fact(ui: &mut Ui, w: f32, k: &str, v: &str) {
    let (r, resp) = ui.allocate_exact_size(vec2(w, 20.0), Sense::hover());
    let f = FontId::proportional(12.5);
    text_in(ui.painter(), Rect::from_min_size(r.min, vec2(74.0, 20.0)), k, &f, MUTED, Align::Min);
    text_in(ui.painter(), Rect::from_min_max(r.min + vec2(78.0, 0.0), r.max), v, &f, TEXT, Align::Min);
    resp.on_hover_text(v);
}

/// UTF-8 or UTF-16 with a mark. Control characters would draw as boxes.
fn decode(b: &[u8]) -> String {
    let s = match b {
        [0xFF, 0xFE, rest @ ..] => {
            let u: Vec<u16> = rest.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
            String::from_utf16_lossy(&u)
        }
        [0xEF, 0xBB, 0xBF, rest @ ..] => String::from_utf8_lossy(rest).into_owned(),
        _ => String::from_utf8_lossy(b).into_owned(),
    };
    let s: String = s.chars().filter(|c| !c.is_control() || matches!(c, '\n' | '\t')).collect();
    let mut out: String = s.lines().take(200).map(|l| {
        let mut l: String = l.chars().take(400).collect();
        l.push('\n');
        l
    }).collect();
    out.truncate(out.trim_end().len());
    out
}
