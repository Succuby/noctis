//! The Control Panel: everyday settings as live controls, installed apps, and
//! a list of every settings page Windows has.

pub mod apps;
pub mod catalog;
pub mod quick;

use crate::folder::{Act, Loc, menu_item, text_in};
use crate::icons::Icons;
use crate::tasks::{header, order, pill, table};
use crate::win::{self, Com, format_size};
use apps::App;
use catalog::Entry;
use eframe::egui::*;
use egui_extras::Column;
use noctis_shell::theme::*;
use quick::{Change, POWER_MODES, State, TOGGLES, Toggle, Worker};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};
use windows::Devices::Radios::RadioKind;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Page {
    Controls,
    Apps,
    All,
}
const PAGES: [(Page, char, &str); 3] = [
    (Page::Controls, '\u{E9E9}', "Controls"),
    (Page::Apps, '\u{E71D}', "Installed apps"),
    (Page::All, '\u{E713}', "All Windows settings"),
];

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
}
/// Card, icon, title, words to find it by, and where the rest is.
const CARDS: [(Card, char, &str, &str, &[(&str, &str)]); 8] = [
    (Card::Sound, '\u{E767}', "Sound", "sound volume mute speaker microphone audio loud quiet",
        &[("Sound settings", "ms-settings:sound"), ("Volume mixer", "ms-settings:apps-volume")]),
    (Card::Screen, '\u{E7F4}', "Screen", "screen display monitor brightness resolution refresh rate hz",
        &[("Display settings", "ms-settings:display"), ("Night light", "ms-settings:nightlight")]),
    (Card::Wireless, '\u{E701}', "Wireless", "wireless wifi wi fi wlan bluetooth network internet mobile",
        &[("Networks", "ms-settings:network-wifi"), ("Bluetooth devices", "ms-settings:bluetooth")]),
    (Card::Power, '\u{E945}', "Power", "power battery sleep plan energy screen off performance",
        &[("Power settings", "ms-settings:powersleep")]),
    (Card::Look, '\u{E771}', "Look", "look dark light mode theme transparency animations colors",
        &[("Colors", "ms-settings:colors"), ("Background", "ms-settings:personalization-background")]),
    (Card::Taskbar, '\u{E90E}', "Taskbar and File Explorer", "taskbar explorer start left clock seconds hidden files extensions end task view",
        &[("Taskbar settings", "ms-settings:taskbar")]),
    (Card::Mouse, '\u{E962}', "Mouse", "mouse pointer speed wheel scroll buttons swap precision",
        &[("Mouse settings", "ms-settings:mousetouchpad"), ("Touchpad", "ms-settings:devices-touchpad")]),
    (Card::Keyboard, '\u{E765}', "Keyboard and clipboard", "keyboard repeat delay sticky keys clipboard history",
        &[("Language and layout", "ms-settings:regionlanguage"), ("Typing", "ms-settings:typing")]),
];

enum Got {
    Apps(Vec<App>),
    Catalog(Vec<Entry>),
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
    pub page: Page,
    pub query: String,
    shared: Arc<Shared>,
    /// Starts with the first visit, so it costs nothing until then.
    worker: Option<mpsc::Sender<Change>>,
    sent: u64,
    state: Option<State>,
    apps: Option<Vec<App>>,
    apps_busy: bool,
    catalog: Option<Vec<Entry>>,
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
    fn open_page(&self, name: &str, page: &'static str) {
        let name = name.to_owned();
        self.quiet(move || win::shell_execute("", page, "", None).map(drop).map_err(|e| format!("{name}: {e}")));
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
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 3.0;
            let narrow = ui.max_rect().width() < 760.0;
            for (page, ic, name) in PAGES {
                if pill(ui, self.page == page, ic, name, narrow).clicked() {
                    self.page = page;
                    self.query.clear();
                }
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let hint = if self.page == Page::Apps { "Search installed apps" } else { "Search all settings" };
                let r = ui.add_sized(
                    vec2(ui.available_width().min(300.0), 30.0),
                    TextEdit::singleline(&mut self.query).hint_text(hint).prefix(icon('\u{E721}', 13.0).color(MUTED)).margin(Margin::symmetric(8, 6)),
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
        // Back from an uninstaller: the list may have changed.
        let focused = ui.input(|i| i.focused);
        if focused && !self.was_focused && self.page == Page::Apps {
            self.load_apps();
        }
        self.was_focused = focused;
        match self.page {
            Page::Apps => self.apps_page(ui, icons, acts),
            _ if !self.query.trim().is_empty() => self.results(ui, icons),
            Page::Controls => {
                ScrollArea::vertical().id_salt("controls").auto_shrink(false).show(ui, |ui| self.cards(ui, &CARDS.map(|c| c.0)));
            }
            Page::All => self.all(ui, icons),
        }
        self.dialogs();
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
        let mut out = vec![];
        Frame::new().fill(CARD).stroke(Stroke::new(1.0, LINE)).corner_radius(8).inner_margin(14).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
            ui.horizontal(|ui| {
                ui.label(icon(ic, 17.0).color(ACCENT));
                ui.label(bold(title).size(15.0));
            });
            ui.add_space(2.0);
            match card {
                Card::Sound => sound(ui, &mut s, &mut out),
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
                Card::Keyboard => {
                    number(ui, "Wait before repeating", &mut s.key_delay, 0..=3, Change::KeyDelay, &mut out);
                    number(ui, "Repeat speed", &mut s.key_speed, 0..=31, Change::KeySpeed, &mut out);
                    switches(ui, &mut s, &mut out, &[Toggle::StickyShortcut, Toggle::Clipboard]);
                }
            }
            ui.add_space(2.0);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 14.0;
                for (name, page) in more {
                    if ui.link(RichText::new(*name).size(12.5)).clicked() {
                        self.open_page(name, page);
                    }
                }
            });
        });
        self.state = Some(s);
        for c in out {
            self.send(c);
        }
    }

    // ---- Everything Windows has ----

    fn results(&mut self, ui: &mut Ui, icons: &mut Icons) {
        let words = catalog::split(&self.query);
        let cards: Vec<Card> = CARDS.iter().filter(|c| {
            let have = catalog::split(c.3);
            !words.is_empty() && words.iter().all(|w| have.iter().any(|h| h.starts_with(w.as_str())))
        }).map(|c| c.0).collect();
        let found = self.apps.iter().flatten().filter(|a| fits(a, &self.query)).count();
        ScrollArea::vertical().id_salt("results").auto_shrink(false).show(ui, |ui| {
            if !cards.is_empty() {
                self.cards(ui, &cards);
                ui.add_space(6.0);
            }
            if found > 0 && ui.link(format!("{found} installed {} with this name", if found == 1 { "app" } else { "apps" })).clicked() {
                self.page = Page::Apps;
            }
            let Some(all) = &self.catalog else {
                ui.spinner();
                return;
            };
            let hits = catalog::search(all, &self.query);
            if hits.is_empty() && cards.is_empty() && found == 0 {
                ui.add_space(30.0);
                ui.vertical_centered(|ui| ui.weak("Nothing found. Try another word."));
            }
            if let Some(e) = tiles(ui, icons, &hits, true) {
                self.start(e);
            }
        });
    }
    fn all(&mut self, ui: &mut Ui, icons: &mut Icons) {
        let Some(all) = &self.catalog else {
            ui.spinner();
            return;
        };
        ScrollArea::vertical().id_salt("all").auto_shrink(false).show(ui, |ui| {
            ui.weak(format!("{} pages, tools and tasks. They open in Windows' own windows.", all.len()));
            let mut rest = &all[..];
            let mut tasks = false;
            while let Some(first) = rest.first() {
                let n = rest.iter().take_while(|e| e.group == first.group).count();
                let (group, after) = rest.split_at(n);
                rest = after;
                ui.add_space(8.0);
                if !tasks && first.is_task() {
                    tasks = true;
                    ui.add_space(6.0);
                    ui.label(bold("Control Panel tasks").size(19.0));
                }
                ui.label(bold(&first.group).size(15.0));
                if let Some(e) = tiles(ui, icons, &group.iter().collect::<Vec<_>>(), false) {
                    self.start(e);
                }
            }
        });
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
                    "Its own uninstaller starts next. Some begin without asking again."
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
        ui.add(Label::new(RichText::new(&x.name).size(12.5).color(MUTED)).truncate());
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

fn tiles<'a>(ui: &mut Ui, icons: &mut Icons, v: &[&'a Entry], with_group: bool) -> Option<&'a Entry> {
    let mut hit = None;
    ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
    let n = (ui.available_width() / 270.0).floor().max(1.0);
    let w = (ui.available_width() - (n - 1.0) * 8.0) / n - 0.5;
    let h = if with_group { 50.0 } else { 40.0 };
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
            if with_group {
                let (a, b) = text.shrink2(vec2(0.0, 6.0)).split_top_bottom_at_fraction(0.52);
                text_in(ui.painter(), a, &e.name, &FontId::proportional(13.5), TEXT, Align::Min);
                text_in(ui.painter(), b, &e.group, &FontId::proportional(11.5), MUTED, Align::Min);
            } else {
                text_in(ui.painter(), text, &e.name, &FontId::proportional(13.5), TEXT, Align::Min);
            }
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
