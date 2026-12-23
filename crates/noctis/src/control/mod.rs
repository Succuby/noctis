//! The Control Panel: everyday settings as live controls, installed apps, and
//! pages that manage Windows from here instead of opening its own windows.

pub mod admin;
pub mod apps;
pub mod catalog;
pub mod quick;
mod sections;
mod wifi;
mod wmi;

use crate::folder::{Act, Loc, menu_item, text_in};
use crate::icons::Icons;
use crate::tasks::{self, header, order, table};
use crate::win::{self, Com, format_size};
use admin::Done;
use apps::App;
use catalog::Entry;
use eframe::egui::*;
use egui_extras::Column;
use noctis_shell::theme::*;
use quick::{Change, POWER_MODES, State, TOGGLES, Toggle, Worker};
use sections::{Action, SECTIONS, Section, Sheet, Tone};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};
use windows::Devices::Radios::RadioKind;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Page {
    Controls,
    Apps,
    Section(Section),
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Card {
    Sound,
    Screen,
    Wireless,
    Power,
    Look,
    Taskbar,
    Mouse,
    Keyboard,
    Windows,
}
/// Card, icon, title, words to find it by, and the pages with more of it.
const CARDS: [(Card, char, &str, &str, &[Section]); 9] = [
    (Card::Sound, '\u{E767}', "Sound", "sound volume mute speaker microphone audio loud quiet mixer output input device headphones", &[]),
    (Card::Screen, '\u{E7F4}', "Screen", "screen display monitor brightness resolution refresh rate hz", &[]),
    (Card::Wireless, '\u{E701}', "Wireless", "wireless wifi wi fi wlan bluetooth network internet mobile", &[Section::Wifi, Section::Network, Section::Devices]),
    (Card::Power, '\u{E945}', "Power", "power battery sleep plan energy screen off performance", &[]),
    (Card::Look, '\u{E771}', "Look", "look dark light mode theme transparency animations colors", &[]),
    (Card::Taskbar, '\u{E90E}', "Taskbar and File Explorer", "taskbar explorer start left clock seconds hidden files extensions end task view", &[]),
    (Card::Mouse, '\u{E962}', "Mouse", "mouse pointer speed wheel scroll buttons swap precision", &[]),
    (Card::Keyboard, '\u{E765}', "Keyboard and clipboard", "keyboard repeat delay sticky keys clipboard history", &[]),
    (Card::Windows, '\u{E713}', "Windows", "windows notifications game mode recent files storage sense temporary cleanup do not disturb", &[Section::Privacy, Section::Updates]),
];

enum Got {
    Apps(Vec<App>),
    Catalog(Vec<Entry>),
    Sheet(Section, Result<Sheet, String>),
    /// A change is over: which page to read again, what to say.
    Done(Section, Result<Option<Done>, String>, &'static str),
    Toast(String, bool),
}

#[derive(Default)]
struct Shared {
    open: AtomicBool,
    /// What the PC says, and how many of our messages that takes into account.
    state: Mutex<Option<(State, u64)>>,
}

pub struct Control {
    ctx: Context,
    page: Page,
    query: String,
    shared: Arc<Shared>,
    /// Starts with the first visit, so it costs nothing until then.
    worker: Option<mpsc::Sender<Change>>,
    sent: u64,
    state: Option<State>,
    apps: Option<Vec<App>>,
    apps_busy: bool,
    catalog: Option<Vec<Entry>>,
    /// Show what only exists in Windows' own windows, for this search.
    outside: bool,
    sheets: HashMap<Section, Result<Sheet, String>>,
    reading: HashSet<Section>,
    /// Changes under way, by page.
    doing: Vec<(Section, &'static str)>,
    /// The selected row, by its id.
    row: Option<String>,
    /// Bring the selected row into view.
    reveal: bool,
    form: Option<(Section, Action)>,
    sort: (usize, bool),
    picked: Option<String>,
    ask: Option<App>,
    was_focused: bool,
    tx: mpsc::Sender<Got>,
    rx: mpsc::Receiver<Got>,
}

impl Control {
    pub fn new(ctx: &Context) -> Self {
        win::keep_com();
        let (tx, rx) = mpsc::channel();
        Self {
            ctx: ctx.clone(),
            page: Page::Controls,
            query: String::new(),
            shared: Default::default(),
            worker: None,
            sent: 0,
            state: None,
            apps: None,
            apps_busy: false,
            catalog: None,
            outside: false,
            sheets: Default::default(),
            reading: Default::default(),
            doing: vec![],
            row: None,
            reveal: false,
            form: None,
            sort: (0, false),
            picked: None,
            ask: None,
            was_focused: true,
            tx,
            rx,
        }
    }

    pub fn set_open(&mut self, on: bool) {
        if self.shared.open.swap(on, Relaxed) == on || !on {
            return;
        }
        if self.worker.is_none() {
            let (tx, rx) = mpsc::channel();
            let (shared, ctx, out) = (self.shared.clone(), self.ctx.clone(), self.tx.clone());
            std::thread::spawn(move || work(&rx, &shared, &ctx, &out));
            self.worker = Some(tx);
            self.job(|| Ok(Got::Catalog(catalog::load())));
        }
        self.send(Change::Read);
        self.load_apps();
    }
    /// A screen mode being tried must not outlive us.
    pub fn finish(&mut self) {
        if let Some(s) = self.state.as_ref().filter(|s| s.trial.is_some()) {
            for x in &s.screens {
                let _ = quick::screen_back(&x.device);
            }
        }
    }
    fn send(&mut self, c: Change) {
        if let Some(w) = &self.worker {
            self.sent += 1;
            let _ = w.send(c);
        }
    }
    fn job(&self, f: impl FnOnce() -> Result<Got, String> + Send + 'static) {
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            let _ = tx.send(f().unwrap_or_else(|e| Got::Toast(e, true)));
            ctx.request_repaint();
        });
    }
    fn load_apps(&mut self) {
        if !std::mem::replace(&mut self.apps_busy, true) {
            self.job(|| Ok(Got::Apps(apps::list())));
        }
    }
    fn show(&mut self, page: Page) {
        self.page = page;
        self.query.clear();
        self.row = None;
        self.sort = if page == Page::Apps { (0, false) } else { (NONE, false) };
        if let Page::Section(s) = page {
            self.read(s);
        }
    }
    fn read(&mut self, s: Section) {
        if self.reading.insert(s) {
            self.job(move || {
                let _com = Com::new();
                Ok(Got::Sheet(s, sections::read(s)))
            });
        }
    }
    fn perform(&mut self, s: Section, label: &'static str, what: admin::Do) {
        self.doing.push((s, label));
        self.job(move || {
            let _com = Com::new();
            let r = what.run();
            if matches!(what, admin::Do::InstallUpdates(_)) && matches!(r, Ok(Some(_))) {
                sections::forget_updates();
            }
            Ok(Got::Done(s, r, label))
        });
    }
    /// Work that only says something when it fails.
    fn quiet(&self, f: impl FnOnce() -> Result<(), String> + Send + 'static) {
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            let _com = Com::new();
            if let Err(e) = f() {
                let _ = tx.send(Got::Toast(e, true));
                ctx.request_repaint();
            }
        });
    }

    /// Takes in what the threads found; returns what to tell the user.
    pub fn messages(&mut self) -> Vec<(String, bool)> {
        let mut out = vec![];
        for g in self.rx.try_iter().collect::<Vec<_>>() {
            match g {
                Got::Apps(v) => (self.apps, self.apps_busy) = (Some(v), false),
                Got::Sheet(s, v) => {
                    self.reading.remove(&s);
                    self.sheets.insert(s, v);
                }
                Got::Done(s, r, label) => {
                    if let Some(i) = self.doing.iter().position(|d| *d == (s, label)) {
                        self.doing.remove(i);
                    }
                    let label = label.trim_end_matches('…');
                    match r {
                        Ok(Some(Done::Ok)) => out.push((format!("{label}: done"), false)),
                        Ok(Some(Done::Restart)) => out.push((format!("{label}: done. Counts after a restart"), false)),
                        Ok(None) => {}
                        Err(e) => out.push((format!("{label}: {e}"), true)),
                    }
                    self.read(s);
                }
                Got::Catalog(v) => self.catalog = Some(v),
                Got::Toast(t, bad) => {
                    if !bad {
                        self.load_apps(); // something was removed
                    }
                    out.push((t, bad));
                }
            }
        }
        // While a slider moves or a change is under way, ours is the newer truth.
        if self.ctx.dragged_id().is_none() {
            let mut s = self.shared.state.lock().unwrap();
            if s.as_ref().is_some_and(|s| s.1 == self.sent) {
                self.state = s.take().map(|s| s.0);
            }
        }
        out
    }

    pub fn ui(&mut self, ui: &mut Ui, icons: &mut Icons, focus: bool, acts: &mut Vec<Act>) {
        let narrow = ui.available_width() < 760.0;
        let w = if narrow { 40.0 } else { 172.0 };
        let all = ui.available_rect_before_wrap();
        let (left, rest) = all.split_left_right_at_x(all.left() + w);
        let mut child = ui.new_child(UiBuilder::new().id_salt("nav").max_rect(left).layout(Layout::top_down(Align::Min)));
        self.nav(&mut child, narrow, acts);
        let rest = rest.with_min_x(rest.left() + 14.0);
        let mut child = ui.new_child(UiBuilder::new().id_salt("page").max_rect(rest).layout(Layout::top_down(Align::Min)));
        self.content(&mut child, icons, focus, acts);
        ui.allocate_rect(all, Sense::hover());
        self.dialogs();
    }

    fn nav(&mut self, ui: &mut Ui, narrow: bool, acts: &mut Vec<Act>) {
        ui.spacing_mut().item_spacing.y = 2.0;
        ScrollArea::vertical().id_salt("sections").auto_shrink(false).show(ui, |ui| {
            let row = |ui: &mut Ui, on: bool, ic: char, name: &str| {
                let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 29.0), Sense::click());
                let fill = if on { SELECT } else if resp.hovered() { CARD_HOVER } else { Color32::TRANSPARENT };
                ui.painter().rect_filled(r, 6, fill);
                ui.painter().text(r.left_center() + vec2(18.0, 0.0), Align2::CENTER_CENTER, ic, FontId::new(14.0, icon_family()), if on { Color32::WHITE } else { ACCENT });
                if !narrow {
                    text_in(ui.painter(), r.with_min_x(r.left() + 36.0), name, &FontId::proportional(13.0), TEXT, Align::Min);
                }
                resp.widget_info(|| WidgetInfo::selected(Role::Button, true, on, name));
                if narrow { resp.on_hover_text(name).clicked() } else { resp.clicked() }
            };
            let idle = self.query.trim().is_empty();
            let mut go = None;
            for (page, ic, name) in [(Page::Controls, '\u{E9E9}', "Controls"), (Page::Apps, '\u{E71D}', "Installed apps")]
                .into_iter().chain(SECTIONS.map(|s| (Page::Section(s.0), s.1, s.2)))
            {
                if row(ui, self.page == page && (idle || page == Page::Apps), ic, name) {
                    go = Some(page);
                }
            }
            for (page, ic, name, _) in MANAGED {
                if row(ui, false, ic, name) {
                    acts.push(Act::TaskPage(page));
                }
            }
            if let Some(p) = go {
                self.show(p);
            }
        });
    }

    fn content(&mut self, ui: &mut Ui, icons: &mut Icons, focus: bool, acts: &mut Vec<Act>) {
        let in_apps = self.page == Page::Apps;
        ui.horizontal(|ui| {
            let title = match self.page {
                _ if !in_apps && !self.query.trim().is_empty() => "Search",
                Page::Controls => "Controls",
                Page::Apps => "Installed apps",
                Page::Section(s) => SECTIONS.iter().find(|x| x.0 == s).map_or("", |x| x.2),
            };
            ui.label(bold(title).size(19.0));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let hint = if in_apps { "Search installed apps" } else { "Search all settings" };
                let r = ui.add_sized(
                    vec2(ui.available_width().min(300.0), 30.0),
                    TextEdit::singleline(&mut self.query).hint_text(hint).prefix(icon('\u{E721}', 13.0).color(MUTED)).margin(Margin::symmetric(8, 6)),
                );
                if focus {
                    r.request_focus();
                }
                if r.changed() {
                    self.outside = false;
                }
                if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Escape)) {
                    self.query.clear();
                }
            });
        });
        ui.add_space(6.0);
        // Back from an uninstaller: the list may have changed.
        let focused = ui.input(|i| i.focused);
        if focused && !self.was_focused && in_apps {
            self.load_apps();
        }
        self.was_focused = focused;
        match self.page {
            Page::Apps => self.apps_page(ui, icons, acts),
            _ if !self.query.trim().is_empty() => self.results(ui, icons, acts),
            Page::Controls => {
                ScrollArea::vertical().id_salt("controls").auto_shrink(false).show(ui, |ui| self.cards(ui, &CARDS.map(|c| c.0)));
            }
            Page::Section(s) => self.section(ui, s),
        }
    }

    // ---- One section ----

    fn section(&mut self, ui: &mut Ui, s: Section) {
        let busy = self.reading.contains(&s);
        let Some(sheet) = self.sheets.get(&s) else {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.weak("Asking Windows…");
            });
            return;
        };
        let (mut chosen, mut again) = (None, false);
        let empty = Sheet::default();
        let sheet = sheet.as_ref().unwrap_or_else(|e| {
            ui.colored_label(WARN, e);
            &empty
        });
        let picked = self.row.as_ref().and_then(|k| sheet.rows.iter().find(|r| r.id == *k));
        if !sheet.note.is_empty() {
            ui.add(Label::new(RichText::new(&sheet.note).color(MUTED)).wrap());
        }
        ui.horizontal_wrapped(|ui| {
            ui.set_min_height(28.0);
            again = ui.add_enabled(!busy, Button::new("Refresh")).clicked();
            for a in &sheet.actions {
                if ui.button(a.label).clicked() {
                    chosen = Some(a.clone());
                }
            }
            if let Some(r) = picked {
                ui.separator();
                for a in &r.actions {
                    if ui.add(Button::new(RichText::new(a.label).color(Color32::WHITE)).fill(ACCENT_DEEP)).clicked() {
                        chosen = Some(a.clone());
                    }
                }
                if r.actions.is_empty() {
                    ui.weak("Nothing to change here");
                }
            } else if sheet.rows.iter().any(|r| !r.actions.is_empty()) {
                ui.weak("Select a line to change it");
            }
            let mine: Vec<_> = self.doing.iter().filter(|d| d.0 == s).map(|d| d.1.trim_end_matches('…')).collect();
            if busy || !mine.is_empty() {
                ui.spinner();
                ui.weak(mine.join(", "));
            }
        });
        ui.add_space(4.0);
        if !sheet.columns.is_empty() {
            let mut rows: Vec<&sections::Row> = sheet.rows.iter().collect();
            if self.sort.0 != NONE {
                order(&mut rows, self.sort, |r, c| natural(r.cells.get(c).map_or("", String::as_str)));
            }
            // The whole text of the selected line, when it is too long for the table.
            let long = picked.and_then(|r| r.cells.iter().max_by_key(|c| c.len())).filter(|c| c.len() > 60).cloned();
            let below = if long.is_some() { 96.0 } else { 0.0 };
            let (mut pick, n) = (None, sheet.columns.len());
            let widths = widths(ui, sheet);
            ui.allocate_ui(vec2(ui.available_width(), (ui.available_height() - below).max(80.0)), |ui| {
                ScrollArea::horizontal().id_salt((s, "wide")).auto_shrink(false).show(ui, |ui| {
                    let mut t = table(ui, &format!("{s:?}"));
                    if std::mem::take(&mut self.reveal)
                        && let Some(i) = rows.iter().position(|x| self.row.as_ref().is_some_and(|k| x.id == *k))
                    {
                        t = t.scroll_to_row(i, Some(Align::Center));
                    }
                    for (i, w) in widths.iter().enumerate() {
                        t = t.column(if i + 1 == n { Column::remainder().at_least(90.0).clip(true) } else { Column::initial(*w).at_least(40.0).clip(true) });
                    }
                    t.header(26.0, |mut h| {
                        for (i, c) in sheet.columns.iter().enumerate() {
                            h.col(|ui| header(ui, i, c, &mut self.sort));
                        }
                    })
                    .body(|b| b.rows(29.0, rows.len(), |mut r| {
                        let x = rows[r.index()];
                        r.set_selected(self.row.as_ref().is_some_and(|k| x.id == *k));
                        for (i, c) in x.cells.iter().enumerate() {
                            r.col(|ui| {
                                if i == 0 && x.tone != Tone::None {
                                    let (d, _) = ui.allocate_exact_size(vec2(8.0, 8.0), Sense::hover());
                                    ui.painter().circle_filled(d.center(), 3.5, match x.tone { Tone::Good => GOOD, Tone::Warn => WARN, _ => BAD });
                                }
                                ui.add(Label::new(RichText::new(c).color(if i == 0 { TEXT } else { MUTED })).truncate());
                            });
                        }
                        let resp = r.response();
                        if resp.clicked() || resp.secondary_clicked() {
                            pick = Some(x.id.clone());
                        }
                        if !x.actions.is_empty() {
                            resp.context_menu(|ui| {
                                for a in &x.actions {
                                    if ui.button(a.label).clicked() {
                                        chosen = Some(a.clone());
                                        ui.close();
                                    }
                                }
                            });
                        }
                    }));
                });
            });
            if let Some(mut t) = long {
                Frame::new().fill(CARD).stroke(Stroke::new(1.0, LINE)).corner_radius(6).inner_margin(8).show(ui, |ui| {
                    ScrollArea::vertical().id_salt("long").auto_shrink(false).show(ui, |ui| {
                        // Can be selected and copied; what is typed is thrown away.
                        ui.add(TextEdit::multiline(&mut t).desired_width(f32::INFINITY).frame(Frame::NONE));
                    });
                });
            }
            if pick.is_some() {
                self.row = pick;
            }
        }
        if again {
            self.read(s);
        }
        if let Some(a) = chosen {
            self.choose(s, a);
        }
    }
    /// Asks first when there is something to ask.
    fn choose(&mut self, s: Section, a: Action) {
        if a.ask.is_empty() && a.fields.is_empty() {
            self.perform(s, a.label, (a.make)(&[]));
        } else {
            self.form = Some((s, a));
        }
    }

    // ---- Controls ----

    fn cards(&mut self, ui: &mut Ui, which: &[Card]) {
        if self.state.is_none() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.weak("Asking Windows…");
            });
            return;
        }
        let n = ((ui.available_width() / 360.0) as usize).clamp(1, 3);
        ui.spacing_mut().item_spacing = vec2(10.0, 10.0);
        ui.columns(n, |cols| {
            for &c in which {
                // Always the shortest column, so there are no holes.
                let col = cols.iter_mut().min_by(|a, b| a.min_rect().height().total_cmp(&b.min_rect().height())).unwrap();
                self.card(col, c);
            }
        });
    }

    fn card(&mut self, ui: &mut Ui, card: Card) {
        let Some(mut s) = self.state.take() else { return };
        let (_, ic, title, _, more) = *CARDS.iter().find(|c| c.0 == card).unwrap();
        let (mut out, mut go) = (vec![], None);
        Frame::new().fill(CARD).stroke(Stroke::new(1.0, LINE)).corner_radius(8).inner_margin(14).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
            ui.horizontal(|ui| {
                ui.label(icon(ic, 17.0).color(ACCENT));
                ui.label(bold(title).size(15.0));
            });
            ui.add_space(2.0);
            match card {
                Card::Sound => {
                    sound(ui, &mut s, &mut out);
                    mixer(ui, &mut s, &mut out);
                }
                Card::Screen => screen(ui, &mut s, &mut out),
                Card::Wireless => wireless(ui, &mut s, &mut out),
                Card::Power => power(ui, &mut s, &mut out),
                Card::Look => switches(ui, &mut s, &mut out, &[Toggle::DarkApps, Toggle::DarkWindows, Toggle::Transparency, Toggle::Animations]),
                Card::Taskbar => switches(ui, &mut s, &mut out, &[
                    Toggle::TaskbarLeft, Toggle::TaskView, Toggle::Seconds, Toggle::EndTask, Toggle::Hidden, Toggle::Extensions,
                ]),
                Card::Mouse => {
                    number(ui, "Pointer speed", &mut s.mouse_speed, 1..=20, Change::MouseSpeed, &mut out);
                    if s.wheel_lines.is_some_and(|l| l <= 100) {
                        number(ui, "Wheel scrolls lines", &mut s.wheel_lines, 1..=20, Change::WheelLines, &mut out);
                    }
                    switches(ui, &mut s, &mut out, &[Toggle::MouseAccel, Toggle::SwapButtons]);
                }
                Card::Windows => switches(ui, &mut s, &mut out, &[Toggle::Notifications, Toggle::GameMode, Toggle::RecentFiles, Toggle::StorageSense]),
                Card::Keyboard => {
                    number(ui, "Wait before repeating", &mut s.key_delay, 0..=3, Change::KeyDelay, &mut out);
                    number(ui, "Repeat speed", &mut s.key_speed, 0..=31, Change::KeySpeed, &mut out);
                    switches(ui, &mut s, &mut out, &[Toggle::StickyShortcut, Toggle::Clipboard]);
                }
            }
            if !more.is_empty() {
                ui.add_space(2.0);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 14.0;
                    for s in more {
                        let name = SECTIONS.iter().find(|x| x.0 == *s).map_or("", |x| x.2);
                        if ui.link(RichText::new(name).size(12.5)).clicked() {
                            go = Some(*s);
                        }
                    }
                });
            }
        });
        self.state = Some(s);
        for c in out {
            self.send(c);
        }
        if let Some(s) = go {
            self.show(Page::Section(s));
        }
    }

    // ---- Search ----

    fn results(&mut self, ui: &mut Ui, icons: &mut Icons, acts: &mut Vec<Act>) {
        // Single devices, tasks and so on can only be found once they were read.
        for (s, ..) in SECTIONS {
            if !self.sheets.contains_key(&s) {
                self.read(s);
            }
        }
        let words = catalog::split(&self.query);
        let fit = |name: &str, keys: &str| {
            let have = catalog::split(&format!("{name} {keys}"));
            !words.is_empty() && words.iter().all(|w| have.iter().any(|h| h.starts_with(w.as_str())))
        };
        let cards: Vec<Card> = CARDS.iter().filter(|c| fit(c.2, c.3)).map(|c| c.0).collect();
        let found = self.apps.iter().flatten().filter(|a| fits(a, &self.query)).count();
        let (mut go, mut line) = (None, None);
        ScrollArea::vertical().id_salt("results").auto_shrink(false).show(ui, |ui| {
            if !cards.is_empty() {
                self.cards(ui, &cards);
                ui.add_space(6.0);
            }
            let mut any = !cards.is_empty();
            let mut link = |ui: &mut Ui, ic: char, name: &str, about: &str| {
                any = true;
                let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width().min(520.0), 44.0), Sense::click());
                ui.painter().rect(r, 7, if resp.hovered() { CARD_HOVER } else { CARD }, Stroke::new(1.0, LINE), StrokeKind::Inside);
                ui.painter().text(r.left_center() + vec2(23.0, 0.0), Align2::CENTER_CENTER, ic, FontId::new(16.0, icon_family()), ACCENT);
                ui.painter().text(r.left_center() + vec2(46.0, -8.0), Align2::LEFT_CENTER, name, FontId::proportional(13.5), TEXT);
                text_in(ui.painter(), Rect::from_min_max(pos2(r.left() + 46.0, r.center().y + 1.0), r.max - vec2(8.0, 4.0)), about, &FontId::proportional(11.5), MUTED, Align::Min);
                resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, name));
                resp.clicked()
            };
            for (s, ic, name, keys) in SECTIONS {
                if fit(name, keys) && link(ui, ic, name, "Page") {
                    go = Some(Page::Section(s));
                }
            }
            for (page, ic, name, keys) in MANAGED {
                if fit(name, keys) && link(ui, ic, name, "In the Task Manager") {
                    acts.push(Act::TaskPage(page));
                }
            }
            if found > 0 && link(ui, '\u{E71D}', &format!("{found} installed {}", if found == 1 { "app" } else { "apps" }), "With this name") {
                go = Some(Page::Apps);
            }
            // Lines of pages that were read already.
            let q = self.query.trim().to_lowercase();
            for (s, ic, page, _) in SECTIONS {
                let Some(Ok(sheet)) = self.sheets.get(&s) else { continue };
                for r in sheet.rows.iter().filter(|r| q.len() > 2 && r.cells.iter().any(|c| c.to_lowercase().contains(&q))).take(8) {
                    let about = std::iter::once(page).chain(r.cells[1..].iter().take(2).map(String::as_str)).filter(|c| !c.is_empty()).collect::<Vec<_>>().join("  ·  ");
                    if link(ui, ic, &r.cells[0], &about) {
                        go = Some(Page::Section(s));
                        line = Some(r.id.clone());
                    }
                }
            }
            if !self.reading.is_empty() {
                ui.spinner();
            } else if !any {
                ui.weak("Nothing found in Noctis. Try another word.");
            }
            let hits = self.catalog.as_ref().map(|all| catalog::search(all, &self.query)).unwrap_or_default();
            if !hits.is_empty() {
                ui.add_space(10.0);
                if !self.outside {
                    ui.horizontal_wrapped(|ui| {
                        ui.weak(format!("Windows has {} more of its own for this. They open in separate windows.", hits.len()));
                        self.outside = ui.link("Show them").clicked();
                    });
                } else if let Some(e) = tiles(ui, icons, &hits) {
                    self.start(e);
                }
            }
        });
        if let Some(p) = go {
            // For the apps, the search goes on over there.
            let q = self.query.clone();
            self.show(p);
            self.reveal = line.is_some();
            self.row = line;
            if p == Page::Apps {
                self.query = q;
            }
        }
    }
    fn start(&self, e: &Entry) {
        let e = e.clone();
        self.quiet(move || e.run().map_err(|x| format!("{}: {x}", e.name)));
    }

    // ---- Installed apps ----

    fn apps_page(&mut self, ui: &mut Ui, icons: &mut Icons, acts: &mut Vec<Act>) {
        let Some(all) = &self.apps else {
            ui.spinner();
            return;
        };
        let mut v: Vec<&App> = all.iter().filter(|a| fits(a, &self.query)).collect();
        order(&mut v, self.sort, |a, c| match c {
            1 => a.publisher.to_lowercase(),
            2 => a.version.clone(),
            3 => a.date.clone(),
            4 => format!("{:020}", a.size),
            _ => a.name.to_lowercase(),
        });
        let picked = self.picked.as_ref().and_then(|id| v.iter().find(|a| a.id() == id)).map(|a| (*a).clone());
        let (mut ask, mut change, mut again) = (None, None, false);
        ui.horizontal(|ui| {
            ui.weak(format!("{} apps", v.len()));
            if self.apps_busy {
                ui.spinner();
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let b = Button::new(RichText::new("Uninstall…").color(Color32::WHITE)).fill(ACCENT_DEEP);
                if ui.add_enabled(picked.is_some(), b).clicked() {
                    ask = picked.clone();
                }
                if ui.add_enabled(picked.as_ref().is_some_and(|a| a.modify().is_some()), Button::new("Change or repair")).clicked() {
                    change = picked.clone();
                }
                if ui.add_enabled(picked.as_ref().is_some_and(|a| a.folder.is_some()), Button::new("Open folder")).clicked() {
                    acts.extend(picked.as_ref().and_then(|a| a.folder.clone()).map(|f| Act::Tab(Loc::Dir(f))));
                }
                again = ui.button("Refresh").clicked();
            });
        });
        ui.add_space(4.0);
        let mut pick = None;
        table(ui, "apps")
            .column(Column::initial(300.0).clip(true)).column(Column::initial(200.0).clip(true))
            .column(Column::initial(130.0).clip(true)).column(Column::initial(90.0)).column(Column::remainder())
            .header(26.0, |mut h| {
                for (i, n) in ["Name", "Publisher", "Version", "Installed", "Size"].iter().enumerate() {
                    h.col(|ui| header(ui, i, n, &mut self.sort));
                }
            })
            .body(|b| b.rows(32.0, v.len(), |mut r| {
                let a = v[r.index()];
                r.set_selected(self.picked.as_deref() == Some(a.id()));
                r.col(|ui| {
                    let (rect, _) = ui.allocate_exact_size(vec2(22.0, 22.0), Sense::hover());
                    picture(ui, icons, a.icon.as_deref(), '\u{E71D}', rect);
                    ui.add(Label::new(&a.name).truncate());
                });
                r.col(|ui| { ui.add(Label::new(RichText::new(&a.publisher).color(MUTED)).truncate()); });
                r.col(|ui| { ui.add(Label::new(RichText::new(&a.version).color(MUTED)).truncate()); });
                r.col(|ui| { ui.weak(&a.date); });
                r.col(|ui| { ui.weak(if a.size > 0 { format_size(a.size) } else { String::new() }); });
                let resp = r.response();
                if resp.clicked() || resp.secondary_clicked() {
                    pick = Some(a.id().to_owned());
                }
                resp.context_menu(|ui| {
                    if menu_item(ui, '\u{E74D}', "Uninstall…", "") {
                        ask = Some(a.clone());
                    }
                    if a.modify().is_some() && menu_item(ui, '\u{E70F}', "Change or repair", "") {
                        change = Some(a.clone());
                    }
                    if let Some(f) = &a.folder
                        && menu_item(ui, '\u{E8B7}', "Open its folder", "")
                    {
                        acts.push(Act::Tab(Loc::Dir(f.clone())));
                    }
                });
            }));
        if pick.is_some() {
            self.picked = pick;
        }
        if ask.is_some() {
            self.ask = ask;
        }
        if let Some(a) = change {
            self.quiet(move || apps::run(a.modify().unwrap_or_default()).map_err(|e| format!("{}: {e}", a.name)));
        }
        if again {
            self.load_apps();
        }
    }

    fn dialogs(&mut self) {
        let ctx = self.ctx.clone();
        let buttons = |ui: &mut Ui, yes: &str, no: &str| -> Option<bool> {
            let mut a = None;
            ui.add_space(12.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.add(Button::new(RichText::new(yes).color(Color32::WHITE)).fill(ACCENT_DEEP)).clicked() {
                    a = Some(true);
                }
                let c = ui.button(no);
                // Enter must not remove anything by accident.
                if ui.memory(|m| m.focused().is_none()) {
                    c.request_focus();
                }
                if c.clicked() {
                    a = Some(false);
                }
            });
            a
        };
        if let Some(app) = self.ask.clone() {
            let store = matches!(app.how, apps::How::Store(_));
            let r = Modal::new(Id::unique("uninstall")).show(&ctx, |ui| {
                ui.set_width(400.0);
                ui.label(bold(format!("Uninstall {}?", app.name)).size(17.0));
                ui.label(if store {
                    "Windows removes the app and its data from your account right away."
                } else {
                    if app.is_quiet() { "It is removed in the background. This can take a minute." } else { "It only comes with its own uninstaller, which opens its own window." }
                });
                if matches!(app.how, apps::How::Classic { all_users: true, .. }) {
                    ui.weak("It is installed for everyone on this PC.");
                }
                buttons(ui, "Uninstall", "Cancel")
            });
            if r.inner.is_some() || r.should_close() {
                self.ask = None;
            }
            if r.inner == Some(true) {
                let (tx, ctx) = (self.tx.clone(), ctx.clone());
                std::thread::spawn(move || {
                    let _com = Com::new();
                    let t = match apps::uninstall(&app) {
                        Ok(Some(t)) => Got::Toast(t, false),
                        Ok(None) => return,
                        Err(e) => Got::Toast(format!("{}: {e}", app.name), true),
                    };
                    let _ = tx.send(t);
                    ctx.request_repaint();
                });
            }
        }
        if let Some((s, mut a)) = self.form.take() {
            let mut enter = false;
            let r = Modal::new(Id::unique("form")).show(&ctx, |ui| {
                ui.set_width(if a.fields.iter().any(|f| f.value.len() > 60) { 640.0 } else { 420.0 });
                ui.label(bold(a.label.trim_end_matches('…')).size(17.0));
                ui.add(Label::new(&a.ask).wrap());
                for (i, f) in a.fields.iter_mut().enumerate() {
                    ui.add_space(4.0);
                    ui.weak(f.label);
                    if f.choices.is_empty() {
                        let long = f.value.len() > 60;
                        let e = if long { TextEdit::multiline(&mut f.value) } else { TextEdit::singleline(&mut f.value).password(f.hidden) };
                        let e = ui.add(e.desired_width(f32::INFINITY));
                        if i == 0 && ui.memory(|m| m.focused().is_none()) && !e.lost_focus() {
                            e.request_focus();
                        }
                        enter |= !long && e.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                        if long {
                            f.value.retain(|c| c != '\n' && c != '\r');
                        }
                    } else {
                        let now = f.choices.iter().find(|c| c.0 == f.value).map_or("", |c| &c.1).to_owned();
                        ComboBox::from_id_salt(("choice", i)).width(ui.available_width()).height(320.0).selected_text(now).show_ui(ui, |ui| {
                            for (v, t) in &f.choices {
                                ui.selectable_value(&mut f.value, v.clone(), t);
                            }
                        });
                    }
                }
                buttons(ui, a.label.trim_end_matches('…'), "Cancel")
            });
            if r.inner == Some(true) || enter {
                let values: Vec<String> = a.fields.iter().map(|f| f.value.clone()).collect();
                self.perform(s, a.label, (a.make)(&values));
            } else if r.inner.is_none() && !r.should_close() {
                self.form = Some((s, a));
            }
        }
        if let Some(until) = self.state.as_ref().and_then(|s| s.trial) {
            let left = until.saturating_duration_since(Instant::now()).as_secs() + 1;
            let r = Modal::new(Id::unique("trial")).show(&ctx, |ui| {
                ui.set_width(380.0);
                ui.label(bold("Keep this screen mode?").size(17.0));
                ui.label(format!("It goes back by itself in {left} s."));
                buttons(ui, "Keep", "Go back")
            });
            ctx.request_repaint_after(Duration::from_millis(250));
            if let Some(keep) = r.inner {
                self.send(if keep { Change::KeepScreen } else { Change::RevertScreen });
                self.state.as_mut().unwrap().trial = None;
            }
        }
    }
}

/// No sorting: as the page gives it.
const NONE: usize = usize::MAX;
/// What the task manager already manages: page, icon, name, words.
const MANAGED: [(tasks::Page, char, &str, &str); 3] = [
    (tasks::Page::Startup, '\u{E7E8}', "Startup apps", "startup programs autostart boot login start"),
    (tasks::Page::Services, '\u{E912}', "Services", "service background stop start"),
    (tasks::Page::Network, '\u{E968}', "Open connections", "connections ports tcp network"),
];

/// For sorting: numbers by their value, sizes by their unit.
fn natural(s: &str) -> String {
    let mut out = String::new();
    let mut digits = String::new();
    let unit = [" KB", " MB", " GB", " TB"].iter().position(|u| s.ends_with(u)).map_or(0, |i| i + 1);
    if s.starts_with(|c: char| c.is_ascii_digit()) && s.contains(' ') {
        out.push((b'0' + unit as u8) as char);
    }
    for c in s.chars().chain(['\0']) {
        if c.is_ascii_digit() {
            digits.push(c);
        } else {
            if !digits.is_empty() {
                out.push_str(&format!("{digits:0>20}"));
                digits.clear();
            }
            out.extend(c.to_lowercase());
        }
    }
    out
}
/// Columns as wide as what is in them, within reason.
fn widths(ui: &Ui, sheet: &Sheet) -> Vec<f32> {
    let f = TextStyle::Body.resolve(ui.style());
    (0..sheet.columns.len()).map(|i| {
        // The longest text by letters is close enough, and quick.
        let long = sheet.rows.iter().take(400).filter_map(|r| r.cells.get(i)).max_by_key(|c| c.len());
        let text = long.map_or("", String::as_str).chars().take(60).collect::<String>();
        let w = ui.painter().layout_no_wrap(text, f.clone(), TEXT).size().x + if i == 0 { 34.0 } else { 22.0 };
        w.clamp(70.0, if i == 0 { 330.0 } else { 260.0 })
    }).collect()
}

fn fits(a: &App, query: &str) -> bool {
    let have = format!("{} {}", a.name, a.publisher).to_lowercase();
    query.to_lowercase().split_whitespace().all(|w| have.contains(w))
}

/// Reads every two seconds while the page is open, and does what it is sent.
fn work(rx: &mpsc::Receiver<Change>, shared: &Shared, ctx: &Context, out: &mpsc::Sender<Got>) {
    use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
    // SAFETY: this thread lives as long as the program.
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    let mut w = Worker::default();
    let (mut seen, mut last) = (0u64, None);
    loop {
        let open = shared.open.load(Relaxed);
        let until = w.deadline().map(|d| d.saturating_duration_since(Instant::now()));
        let wait = until.unwrap_or(Duration::from_secs(if open { 2 } else { 3600 })).min(Duration::from_secs(if open { 2 } else { 3600 }));
        let mut all = match rx.recv_timeout(wait) {
            Ok(c) => vec![c],
            Err(mpsc::RecvTimeoutError::Timeout) => vec![],
            Err(_) => return,
        };
        all.extend(rx.try_iter());
        seen += all.len() as u64;
        let asked = !all.is_empty();
        if w.deadline().is_some_and(|d| d <= Instant::now()) && !all.contains(&Change::KeepScreen) {
            all.push(Change::RevertScreen);
        }
        for c in quick::newest(all) {
            if let Err(e) = w.apply(c) {
                let _ = out.send(Got::Toast(e, true));
            }
        }
        if !open && !asked {
            continue;
        }
        let s = w.read();
        if asked || last.as_ref() != Some(&s) {
            *shared.state.lock().unwrap() = Some((s.clone(), seen));
            last = Some(s);
            ctx.request_repaint();
        }
    }
}

// ---- The cards' rows ----

/// A label on the left, a control on the right.
fn row<R>(ui: &mut Ui, label: &str, control: impl FnOnce(&mut Ui) -> R) -> R {
    ui.horizontal(|ui| {
        ui.set_min_height(26.0);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let r = control(ui);
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| ui.add(Label::new(label).truncate()));
            r
        }).inner
    }).inner
}

fn switch(ui: &mut Ui, on: &mut bool, label: &str) -> bool {
    let (r, mut resp) = ui.allocate_exact_size(vec2(38.0, 20.0), Sense::click());
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    let t = ui.ctx().animate_bool(resp.id, *on);
    let edge = if resp.has_focus() || resp.hovered() { ACCENT } else { LINE };
    ui.painter().rect(r, 10, FIELD.lerp_to_gamma(ACCENT_DEEP, t), Stroke::new(1.0, edge), StrokeKind::Inside);
    ui.painter().circle_filled(pos2(lerp(r.left() + 10.0..=r.right() - 10.0, t), r.center().y), 6.5, MUTED.lerp_to_gamma(Color32::WHITE, t));
    let now = *on;
    resp.widget_info(|| WidgetInfo::selected(Role::CheckBox, true, now, label));
    resp.changed()
}
fn slider<N: emath::Numeric>(ui: &mut Ui, v: &mut N, range: std::ops::RangeInclusive<N>, label: &str) -> bool {
    ui.spacing_mut().slider_width = (ui.available_width() - 8.0).max(60.0);
    let r = ui.add(Slider::new(v, range).show_value(false).trailing_fill(true));
    let l = label.to_owned();
    r.widget_info(|| WidgetInfo::labeled(Role::Slider, true, &l));
    r.changed()
}
fn number(ui: &mut Ui, label: &str, v: &mut Option<u32>, range: std::ops::RangeInclusive<u32>, make: fn(u32) -> Change, out: &mut Vec<Change>) {
    let Some(v) = v else { return };
    let changed = row(ui, label, |ui| {
        ui.allocate_ui_with_layout(vec2(ui.available_width() * 0.5, 26.0), Layout::left_to_right(Align::Center), |ui| slider(ui, v, range, label)).inner
    });
    if changed {
        out.push(make(*v));
    }
}
fn switches(ui: &mut Ui, s: &mut State, out: &mut Vec<Change>, which: &[Toggle]) {
    for t in which {
        let label = TOGGLES.iter().find(|x| x.0 == *t).unwrap().1;
        if let Some(on) = s.toggle(*t)
            && row(ui, label, |ui| switch(ui, on, label))
        {
            out.push(Change::Toggle(*t, *on));
        }
    }
}

fn sound(ui: &mut Ui, s: &mut State, out: &mut Vec<Change>) {
    for (i, x) in s.sound.iter_mut().enumerate() {
        let what = ["Speakers", "Microphone"][i];
        let Some(x) = x else {
            ui.weak(["No speakers or headphones", "No microphone"][i]);
            continue;
        };
        if s.devices[i].len() > 1 {
            ComboBox::from_id_salt(("device", i)).width(ui.available_width()).truncate().selected_text(&x.name).show_ui(ui, |ui| {
                for (id, name) in &s.devices[i] {
                    if ui.selectable_label(*id == x.id, name).clicked() && *id != x.id {
                        out.push(Change::Device(id.clone()));
                    }
                }
            });
        } else {
            ui.add(Label::new(RichText::new(&x.name).size(12.5).color(MUTED)).truncate());
        }
        ui.horizontal(|ui| {
            let glyph = [['\u{E767}', '\u{E74F}'], ['\u{E720}', '\u{F781}']][i][x.muted as usize];
            let b = ui.add(Button::new(icon(glyph, 15.0).color(if x.muted { BAD } else { ACCENT })).min_size(vec2(32.0, 26.0)));
            b.widget_info(|| WidgetInfo::selected(Role::Button, true, x.muted, format!("Mute: {what}")));
            if b.on_hover_text(if x.muted { "Muted. Click to turn on" } else { "Mute" }).clicked() {
                x.muted = !x.muted;
                out.push(Change::Mute(i, x.muted));
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add_sized(vec2(38.0, 20.0), Label::new(format!("{:.0}%", x.level * 100.0)));
                if slider(ui, &mut x.level, 0.0..=1.0, what) {
                    out.push(Change::Volume(i, x.level));
                }
            });
        });
    }
}

/// The volume mixer.
fn mixer(ui: &mut Ui, s: &mut State, out: &mut Vec<Change>) {
    if s.apps.is_empty() {
        return;
    }
    ui.add_space(2.0);
    ui.weak("Programs");
    for a in &mut s.apps {
        ui.push_id(a.pid, |ui| ui.horizontal(|ui| {
            let b = ui.add(Button::new(icon(if a.muted { '\u{E74F}' } else { '\u{E767}' }, 13.0).color(if a.muted { BAD } else { ACCENT })).min_size(vec2(32.0, 24.0)));
            b.widget_info(|| WidgetInfo::selected(Role::Button, true, a.muted, format!("Mute: {}", a.name)));
            if b.clicked() {
                a.muted = !a.muted;
                out.push(Change::AppMute(a.pid, a.muted));
            }
            let w = (ui.available_width() * 0.45).max(60.0);
            ui.allocate_ui_with_layout(vec2(w, 20.0), Layout::left_to_right(Align::Center), |ui| {
                ui.set_min_width(w);
                ui.add(Label::new(&a.name).truncate());
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add_sized(vec2(38.0, 20.0), Label::new(format!("{:.0}%", a.level * 100.0)));
                if slider(ui, &mut a.level, 0.0..=1.0, &a.name) {
                    out.push(Change::AppVolume(a.pid, a.level));
                }
            });
        }));
    }
}

fn screen(ui: &mut Ui, s: &mut State, out: &mut Vec<Change>) {
    if let Some(b) = &mut s.brightness {
        ui.horizontal(|ui| {
            ui.add_sized(vec2(32.0, 26.0), Label::new(icon('\u{E706}', 15.0).color(ACCENT))).on_hover_text("Brightness");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add_sized(vec2(38.0, 20.0), Label::new(format!("{b}%")));
                if slider(ui, b, 0..=100, "Brightness") {
                    out.push(Change::Brightness(*b));
                }
            });
        });
    }
    let several = s.screens.len() > 1;
    for x in &s.screens {
        if several {
            ui.weak(&x.name);
        }
        let mut want = x.mode;
        row(ui, "Resolution", |ui| {
            ComboBox::from_id_salt(("size", &x.device)).width(150.0).selected_text(format!("{} × {}", x.mode.w, x.mode.h)).show_ui(ui, |ui| {
                let mut before = None;
                for m in &x.modes {
                    if before.replace((m.w, m.h)) != Some((m.w, m.h)) && ui.selectable_label((m.w, m.h) == (x.mode.w, x.mode.h), format!("{} × {}", m.w, m.h)).clicked() {
                        // The same rate when it has it, else its fastest.
                        want = x.modes.iter().find(|n| (n.w, n.h, n.hz) == (m.w, m.h, x.mode.hz)).copied().unwrap_or(*m);
                    }
                }
            });
        });
        row(ui, "Refresh rate", |ui| {
            ComboBox::from_id_salt(("hz", &x.device)).width(150.0).selected_text(format!("{} Hz", x.mode.hz)).show_ui(ui, |ui| {
                for m in x.modes.iter().filter(|m| (m.w, m.h) == (x.mode.w, x.mode.h)) {
                    if ui.selectable_label(m.hz == x.mode.hz, format!("{} Hz", m.hz)).clicked() {
                        want = *m;
                    }
                }
            });
        });
        if want != x.mode {
            out.push(Change::Try(x.device.clone(), want));
        }
    }
}

fn wireless(ui: &mut Ui, s: &mut State, out: &mut Vec<Change>) {
    if s.wireless.is_empty() {
        ui.weak("No Wi-Fi or Bluetooth that programs may switch.");
    }
    for w in &mut s.wireless {
        let name = match w.kind {
            RadioKind::WiFi => "Wi-Fi".to_owned(),
            RadioKind::Bluetooth => "Bluetooth".to_owned(),
            RadioKind::MobileBroadband => "Mobile data".to_owned(),
            _ => w.name.clone(),
        };
        if row(ui, &name, |ui| switch(ui, &mut w.on, &name)) {
            out.push(Change::Wireless(w.clone()));
        }
    }
}

fn power(ui: &mut Ui, s: &mut State, out: &mut Vec<Change>) {
    if let Some((percent, plugged)) = s.battery {
        row(ui, "Battery", |ui| ui.label(format!("{percent}%{}", if plugged { ", plugged in" } else { "" })));
    }
    if let Some(i) = &mut s.power_mode {
        row(ui, "Power mode", |ui| {
            ComboBox::from_id_salt("power mode").width(150.0).selected_text(POWER_MODES[*i].0).show_ui(ui, |ui| {
                for (n, m) in POWER_MODES.iter().enumerate() {
                    if ui.selectable_value(i, n, m.0).changed() {
                        out.push(Change::PowerMode(n));
                    }
                }
            });
        });
    }
    if s.plans.len() > 1 {
        row(ui, "Power plan", |ui| {
            let now = s.plans.iter().find(|p| p.2).map_or("", |p| &p.0);
            ComboBox::from_id_salt("plan").width(150.0).selected_text(now).show_ui(ui, |ui| {
                for p in &s.plans {
                    if ui.selectable_label(p.2, &p.0).clicked() {
                        out.push(Change::Plan(p.1));
                    }
                }
            });
        });
    }
    for (what, label) in ["Screen off", "Sleep"].iter().enumerate() {
        for (source, when) in ["plugged in", "on battery"].iter().enumerate() {
            let Some(v) = &mut s.timeouts[what][source] else { continue };
            if source == 1 && s.battery.is_none() {
                continue;
            }
            row(ui, &format!("{label}, {when}"), |ui| {
                ComboBox::from_id_salt((what, source)).width(150.0).selected_text(after(*v)).show_ui(ui, |ui| {
                    for m in [1, 2, 3, 5, 10, 15, 20, 30, 45, 60, 120, 180, 300, 0] {
                        if ui.selectable_value(v, m * 60, after(m * 60)).changed() {
                            out.push(Change::Timeout(what, source, m * 60));
                        }
                    }
                });
            });
        }
    }
}
fn after(secs: u32) -> String {
    match secs {
        0 => "Never".into(),
        s if s % 3600 == 0 => format!("{} h", s / 3600),
        s if s % 60 == 0 => format!("{} min", s / 60),
        s => format!("{s} s"),
    }
}

// ---- Tiles ----

/// The icon Windows has, or a glyph.
fn picture(ui: &Ui, icons: &mut Icons, path: Option<&std::path::Path>, glyph: char, r: Rect) {
    let px = (r.width() * ui.ctx().pixels_per_point()).round() as u16;
    match path.filter(|_| ui.is_rect_visible(r)).and_then(|p| icons.place(p, px)) {
        Some(t) => {
            ui.painter().image(t.id(), r, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
        }
        None => {
            ui.painter().text(r.center(), Align2::CENTER_CENTER, glyph, FontId::new(r.width() * 0.8, icon_family()), ACCENT);
        }
    }
}

fn tiles<'a>(ui: &mut Ui, icons: &mut Icons, v: &[&'a Entry]) -> Option<&'a Entry> {
    let mut hit = None;
    ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
    let n = (ui.available_width() / 270.0).floor().max(1.0);
    let w = (ui.available_width() - (n - 1.0) * 8.0) / n - 0.5;
    let h = 50.0;
    ui.horizontal_wrapped(|ui| {
        for e in v {
            let (r, resp) = ui.allocate_exact_size(vec2(w, h), Sense::click());
            if !ui.is_rect_visible(r) {
                continue;
            }
            let hot = resp.hovered() || resp.has_focus();
            ui.painter().rect(r, 7, if hot { CARD_HOVER } else { CARD }, Stroke::new(1.0, if hot { ACCENT_DEEP } else { LINE }), StrokeKind::Inside);
            picture(ui, icons, e.icon.as_deref(), e.glyph, Rect::from_center_size(r.left_center() + vec2(23.0, 0.0), Vec2::splat(20.0)));
            let text = Rect::from_min_max(r.min + vec2(44.0, 0.0), r.max - vec2(8.0, 0.0));
            let (a, b) = text.shrink2(vec2(0.0, 6.0)).split_top_bottom_at_fraction(0.52);
            text_in(ui.painter(), a, &e.name, &FontId::proportional(13.5), TEXT, Align::Min);
            text_in(ui.painter(), b, &e.group, &FontId::proportional(11.5), MUTED, Align::Min);
            resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, &e.name));
            if resp.on_hover_text(&e.name).clicked() {
                hit = Some(*e);
            }
        }
    });
    hit
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sorts_numbers_and_sizes() {
        let mut v = ["1.5 GB", "900 MB", "20 MB", "3 TB"];
        v.sort_by_key(|s| natural(s));
        assert_eq!(v, ["20 MB", "900 MB", "1.5 GB", "3 TB"]);
        assert!(natural("Disk 2") < natural("Disk 10"));
    }

    /// Selecting a line and pressing its button asks first; Cancel changes nothing.
    #[test]
    fn a_risky_change_asks_first() {
        let ctx = Context::default();
        apply(&ctx);
        let mut c = Control::new(&ctx);
        let a = Action { label: "Turn off", ask: "Sure?".into(), fields: vec![], make: Arc::new(|_| unreachable!()) };
        c.choose(Section::Devices, a);
        assert!(c.form.is_some() && c.doing.is_empty());
        for _ in 0..3 {
            ctx.run_ui(RawInput::default(), |_| c.dialogs()).textures_delta.clear();
        }
        assert!(c.form.is_some());
        let esc = Event::Key { key: Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE };
        ctx.run_ui(RawInput { events: vec![esc], ..Default::default() }, |_| c.dialogs()).textures_delta.clear();
        assert!(c.form.is_none() && c.doing.is_empty());
    }

    #[test]
    fn times_read_well() {
        assert_eq!([0, 45, 300, 3600, 5400, 10800].map(after), ["Never", "45 s", "5 min", "1 h", "90 min", "3 h"]);
    }

    /// Draws every card with made-up values and clicks one switch; the worker
    /// never runs, so nothing on this PC changes.
    #[test]
    fn a_switch_sends_one_change() {
        let ctx = Context::default();
        apply(&ctx);
        let (tx, rx) = mpsc::channel();
        let mut c = Control::new(&ctx);
        c.worker = Some(tx);
        c.state = Some(State {
            brightness: Some(50),
            toggles: vec![Some(false); TOGGLES.len()],
            mouse_speed: Some(10),
            timeouts: [[Some(60), Some(0)]; 2],
            battery: Some((80, true)),
            power_mode: Some(1),
            ..Default::default()
        });
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(400.0, 300.0));
        let mut time = 0.0;
        let mut frame = |c: &mut Control, events: Vec<Event>| {
            time += 0.1;
            ctx.run_ui(RawInput { events, screen_rect: Some(screen), time: Some(time), ..Default::default() }, |ui| c.cards(ui, &[Card::Look]))
                .textures_delta.clear();
        };
        frame(&mut c, vec![]);
        frame(&mut c, vec![]);
        // The first switch: right edge of the card, under its title.
        let at = pos2(400.0 - 1.0 - 14.0 - 19.0, 1.0 + 14.0 + 26.0 + 8.0 + 13.0);
        let press = |pressed| Event::PointerButton { pos: at, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        frame(&mut c, vec![Event::PointerMoved(at)]);
        frame(&mut c, vec![press(true)]);
        frame(&mut c, vec![press(false)]);
        frame(&mut c, vec![]);
        assert_eq!(rx.try_iter().collect::<Vec<_>>(), [Change::Toggle(Toggle::DarkApps, true)]);
        assert_eq!(c.state.unwrap().toggle(Toggle::DarkApps), Some(&mut true));
    }
}
