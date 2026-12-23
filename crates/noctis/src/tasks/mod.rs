//! The task manager: processes, performance, startup, services, connections,
//! users and Windows' own tools.

pub mod perf;
pub mod procs;
pub mod system;

use crate::folder::{Act, menu_item, text_in};
use crate::win::{self, format_size};
use eframe::egui::*;
use egui_extras::{Column, TableBuilder};
use noctis_shell::theme::*;
use perf::{Device, History, KEEP, Perf, Sampler};
use procs::Proc;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering::Relaxed};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::time::Duration;
use system::*;

#[derive(Clone, Copy, PartialEq, Debug)]
#[repr(u8)]
pub enum Page {
    Processes,
    Performance,
    Startup,
    Services,
    Network,
    Users,
    Tools,
}
const PAGES: [(Page, char, &str); 7] = [
    (Page::Processes, '\u{E8FD}', "Processes"),
    (Page::Performance, '\u{E9D9}', "Performance"),
    (Page::Startup, '\u{E7E8}', "Startup"),
    (Page::Services, '\u{E912}', "Services"),
    (Page::Network, '\u{E968}', "Connections"),
    (Page::Users, '\u{E716}', "Users"),
    (Page::Tools, '\u{E90F}', "Windows tools"),
];

#[derive(Default)]
struct Shared {
    open: AtomicBool,
    page: AtomicU8,
    wake: (Mutex<bool>, Condvar),
    data: Mutex<Data>,
}
#[derive(Default, Clone)]
struct Data {
    procs: Arc<Vec<Proc>>,
    perf: Arc<Perf>,
    services: Arc<Vec<Service>>,
    startup: Arc<Vec<Startup>>,
    conns: Arc<Vec<Conn>>,
    users: Arc<Vec<Session>>,
}

type Id2 = (u32, i64);

pub struct Tasks {
    shared: Arc<Shared>,
    data: Data,
    ctx: Context,
    page: Page,
    filter: String,
    sort: (usize, bool),
    grouped: bool,
    paused: bool,
    picked: Option<Id2>,
    command: Option<(Id2, String)>,
    service: Option<String>,
    device: usize,
    run: Option<(String, bool)>,
    affinity: Option<(Id2, String, usize, usize)>,
    /// A question that has to be answered before something drastic.
    ask: Option<(String, String, Job)>,
    gpu_names: Vec<String>,
    tx: mpsc::Sender<(String, bool)>,
    rx: mpsc::Receiver<(String, bool)>,
}

#[derive(Clone, Debug)]
enum Job {
    End(Vec<Id2>),
    Suspend(Id2, bool),
    Priority(Id2, usize),
    Efficiency(Id2, bool),
    Affinity(Id2, usize),
    Service(String, ServiceDo),
    Startup(Startup, bool),
    Session(u32, bool),
    Power(&'static str),
}

impl Tasks {
    pub fn new(ctx: &Context) -> Self {
        let shared = Arc::new(Shared::default());
        let (s, c) = (shared.clone(), ctx.clone());
        std::thread::spawn(move || sample(&s, &c));
        let (tx, rx) = mpsc::channel();
        procs::enable_debug_privilege();
        Self {
            shared,
            data: Default::default(),
            ctx: ctx.clone(),
            page: Page::Processes,
            filter: String::new(),
            sort: (1, true),
            grouped: true,
            paused: false,
            picked: None,
            command: None,
            service: None,
            device: 0,
            run: None,
            affinity: None,
            ask: None,
            gpu_names: perf::gpu_names(),
            tx,
            rx,
        }
    }

    pub fn set_open(&mut self, on: bool) {
        if self.shared.open.swap(on, Relaxed) != on && on {
            self.wake();
        }
    }
    fn wake(&self) {
        *self.shared.wake.0.lock().unwrap() = true;
        self.shared.wake.1.notify_one();
    }
    pub fn messages(&mut self) -> Vec<(String, bool)> {
        self.rx.try_iter().collect()
    }

    fn start(&self, job: Job) {
        let (tx, ctx, shared) = (self.tx.clone(), self.ctx.clone(), self.shared.clone());
        std::thread::spawn(move || {
            match job.run() {
                Ok(Some(t)) => drop(tx.send((t, false))),
                Ok(None) => {}
                Err(e) => drop(tx.send((e, true))),
            }
            *shared.wake.0.lock().unwrap() = true;
            shared.wake.1.notify_one();
            ctx.request_repaint();
        });
    }

    pub fn show(&mut self, page: Page) {
        self.page = page;
        self.filter.clear();
        self.sort = if page == Page::Processes { (1, true) } else { (0, false) };
        self.shared.page.store(page as u8, Relaxed);
        self.wake();
    }

    /// The little graphs in the sidebar.
    pub fn glance(&self, ui: &Ui, r: Rect) {
        let p = self.shared.data.lock().unwrap().perf.clone();
        let mut all = vec![("CPU", &p.cpu), ("Memory", &p.memory)];
        if !p.gpu.is_empty() {
            all.push(("GPU", &p.gpu));
        }
        let h = r.height() / all.len() as f32;
        for (i, (name, hist)) in all.into_iter().enumerate() {
            let row = Rect::from_min_size(r.min + vec2(0.0, i as f32 * h), vec2(r.width(), h)).shrink2(vec2(0.0, 3.0));
            let g = Rect::from_min_max(row.min + vec2(row.width() * 0.48, 0.0), row.max);
            let v = hist.back().copied().unwrap_or(0.0);
            let f = FontId::proportional(12.0);
            ui.painter().text(row.left_center() + vec2(2.0, 0.0), Align2::LEFT_CENTER, name, f.clone(), MUTED);
            ui.painter().text(pos2(g.left() - 6.0, row.center().y), Align2::RIGHT_CENTER, format!("{v:.0}%"), f, TEXT);
            graph(ui.painter(), g, &[(hist, ACCENT)], 100.0, false);
        }
    }

    pub fn ui(&mut self, ui: &mut Ui, elevated: bool, acts: &mut Vec<Act>) {
        if !self.paused {
            self.data = self.shared.data.lock().unwrap().clone();
        }
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 3.0;
            for (page, ic, name) in PAGES {
                let narrow = ui.max_rect().width() < 900.0;
                if pill(ui, self.page == page, ic, name, narrow).clicked() {
                    self.show(page);
                }
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if !elevated && ui.button("Restart as administrator").on_hover_text("To manage services and other users' processes").clicked() {
                    match win::shell_execute("runas", std::env::current_exe().unwrap_or_default(), "--elevated", None) {
                        Ok(true) => self.ctx.send_viewport_cmd(ViewportCommand::Close),
                        Ok(false) => {}
                        Err(e) => drop(self.tx.send((e, true))),
                    }
                }
                if ui.button("Run new task…").clicked() {
                    self.run = Some((String::new(), elevated));
                }
            });
        });
        ui.add_space(6.0);
        match self.page {
            Page::Processes => self.processes(ui, acts),
            Page::Performance => self.performance(ui),
            Page::Startup => self.startup(ui, acts),
            Page::Services => self.services(ui),
            Page::Network => self.network(ui),
            Page::Users => self.users(ui),
            Page::Tools => self.tools(ui),
        }
        self.dialogs(ui.ctx());
    }

    fn search_box(&mut self, ui: &mut Ui) {
        ui.add_sized(
            vec2(240.0, 28.0),
            TextEdit::singleline(&mut self.filter).hint_text("Filter").prefix(icon('\u{E721}', 12.0).color(MUTED)).margin(Margin::symmetric(8, 5)),
        );
    }

    fn processes(&mut self, ui: &mut Ui, acts: &mut Vec<Act>) {
        let all = self.data.procs.clone();
        let picked = self.picked.and_then(|id| all.iter().find(|p| p.id() == id)).cloned();
        ui.horizontal(|ui| {
            self.search_box(ui);
            ui.checkbox(&mut self.grouped, "Group");
            ui.checkbox(&mut self.paused, "Pause");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let some = picked.is_some();
                let end = Button::new(RichText::new("End task").color(Color32::WHITE)).fill(ACCENT_DEEP);
                if ui.add_enabled(some, end).clicked() {
                    self.start(Job::End(vec![picked.as_ref().unwrap().id()]));
                }
                if ui.add_enabled(some, Button::new("End tree")).on_hover_text("This process and everything it started").clicked() {
                    self.ask_tree(picked.as_ref().unwrap(), &all);
                }
                let paused = picked.as_ref().is_some_and(|p| p.suspended);
                if ui.add_enabled(some, Button::new(if paused { "Resume" } else { "Suspend" })).clicked() {
                    self.start(Job::Suspend(picked.as_ref().unwrap().id(), !paused));
                }
            });
        });
        // Delete ends the selected task, as in Windows' own.
        if !ui.ctx().text_edit_focused() && self.ask.is_none() && ui.input(|i| i.key_pressed(Key::Delete)) && let Some(p) = &picked {
            self.start(Job::End(vec![p.id()]));
        }

        let f = self.filter.to_lowercase();
        let mut list: Vec<&Proc> = all
            .iter()
            .filter(|p| f.is_empty() || p.name.to_lowercase().contains(&f) || p.title.to_lowercase().contains(&f) || p.pid.to_string() == f || p.user.to_lowercase() == f)
            .collect();
        let (col, desc) = self.sort;
        list.sort_by(|a, b| {
            let o = match col {
                1 => a.cpu.total_cmp(&b.cpu),
                2 => a.memory.cmp(&b.memory),
                3 => a.disk.total_cmp(&b.disk),
                4 => a.gpu.total_cmp(&b.gpu),
                5 => a.pid.cmp(&b.pid),
                6 => a.user.cmp(&b.user),
                7 => a.threads.cmp(&b.threads),
                _ => a.title.to_lowercase().cmp(&b.title.to_lowercase()),
            };
            (if desc { o.reverse() } else { o }).then(a.pid.cmp(&b.pid))
        });
        enum Row<'a> {
            Head(&'static str, usize),
            Proc(&'a Proc),
        }
        let mut rows = vec![];
        if self.grouped {
            let group = |p: &Proc| if p.window.is_some() { 0 } else if p.session == 0 { 2 } else { 1 };
            for (g, name) in ["Apps", "Background", "Windows and services"].into_iter().enumerate() {
                let v: Vec<_> = list.iter().filter(|p| group(p) == g).collect();
                if !v.is_empty() {
                    rows.push(Row::Head(name, v.len()));
                    rows.extend(v.into_iter().map(|p| Row::Proc(p)));
                }
            }
        } else {
            rows.extend(list.into_iter().map(Row::Proc));
        }
        let services = by_pid(&self.data.services);
        let totals = self.data.perf.clone();
        let table_h = ui.available_height() - if picked.is_some() { 108.0 } else { 4.0 };
        let mut job = None;
        let mut pick = None;
        let mut tree = None;
        let mut affinity = None;
        ui.allocate_ui(vec2(ui.available_width(), table_h), |ui| {
            let now = |h: &History| h.back().copied().unwrap_or(0.0);
            let heads = [
                "Name".to_owned(), format!("CPU  {:.0}%", now(&totals.cpu)), format!("Memory  {:.0}%", now(&totals.memory)),
                "Disk".into(), "GPU".into(), "PID".into(), "User".into(), "Threads".into(),
            ];
            let mut t = table(ui, "procs").column(Column::remainder().at_least(190.0).clip(true));
            for w in [82.0, 104.0, 82.0, 58.0, 60.0, 96.0, 62.0] {
                t = t.column(Column::initial(w).at_least(44.0).clip(true));
            }
            t.header(26.0, |mut h| {
                for (i, name) in heads.iter().enumerate() {
                    h.col(|ui| header(ui, i, name, &mut self.sort));
                }
            })
            .body(|b| {
                b.rows(25.0, rows.len(), |mut r| {
                    let p = match &rows[r.index()] {
                        Row::Head(name, n) => {
                            r.col(|ui| {
                                ui.add_space(6.0);
                                ui.label(bold(format!("{name}  ({n})")).size(12.5).color(ACCENT));
                            });
                            for _ in 0..7 {
                                r.col(|_| {});
                            }
                            return;
                        }
                        Row::Proc(p) => *p,
                    };
                    r.set_selected(self.picked == Some(p.id()));
                    r.col(|ui| {
                        ui.add_space(if self.grouped { 14.0 } else { 6.0 });
                        let mut t = RichText::new(&p.title);
                        if p.suspended || p.hung {
                            t = t.color(WARN);
                        }
                        let mut tip = p.path.as_ref().map(|p| p.display().to_string()).unwrap_or_else(|| p.name.clone());
                        if let Some(w) = &p.window {
                            tip = format!("{w}\n{tip}");
                        }
                        if let Some(s) = services.get(&p.pid) {
                            tip += &format!("\nServices: {}", s.join(", "));
                        }
                        ui.add(Label::new(t).truncate()).on_hover_text(tip);
                        let note = if p.hung { "Not responding" } else if p.suspended { "Suspended" } else if p.title != p.name { &p.name } else { "" };
                        ui.add(Label::new(RichText::new(note).small().color(if p.hung { BAD } else { MUTED })).truncate());
                    });
                    let share = |v: f64, of: f64| (v / of.max(1.0)).clamp(0.0, 1.0) as f32;
                    for (text, heat) in [
                        (format!("{:.1}%", p.cpu), share(p.cpu as f64, 40.0)),
                        (format_size(p.memory), share(p.memory as f64, totals.total as f64 * 0.12)),
                        (if p.disk < 1024.0 { "0".into() } else { format!("{}/s", format_size(p.disk as u64)) }, share(p.disk, 40e6)),
                        (format!("{:.0}%", p.gpu), share(p.gpu as f64, 60.0)),
                    ] {
                        r.col(|ui| {
                            // The busier, the bluer: what to look at stands out.
                            ui.painter().rect_filled(ui.max_rect().expand2(vec2(3.0, 0.0)), 0, ACCENT_DEEP.gamma_multiply(heat.sqrt() * 0.75));
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| ui.label(text));
                        });
                    }
                    for text in [p.pid.to_string(), p.user.clone(), p.threads.to_string()] {
                        r.col(|ui| {
                            ui.add(Label::new(RichText::new(text).color(MUTED)).truncate());
                        });
                    }
                    let resp = r.response();
                    if resp.clicked() || resp.secondary_clicked() {
                        pick = Some(p.id());
                    }
                    if resp.double_clicked() && let Some(f) = &p.path {
                        acts.push(Act::Reveal(f.clone()));
                    }
                    resp.context_menu(|ui| {
                        ui.set_max_width(250.0);
                        let id = p.id();
                        if menu_item(ui, '\u{E711}', "End task", "Del") {
                            job = Some(Job::End(vec![id]));
                        }
                        if menu_item(ui, '\u{E8BB}', "End process tree…", "") {
                            tree = Some(p.clone());
                        }
                        let (ic, label) = if p.suspended { ('\u{E768}', "Resume") } else { ('\u{E769}', "Suspend") };
                        if menu_item(ui, ic, label, "") {
                            job = Some(Job::Suspend(id, !p.suspended));
                        }
                        ui.separator();
                        ui.menu_button("Priority", |ui| {
                            for (i, (n, _)) in procs::PRIORITIES.iter().enumerate() {
                                if ui.button(*n).clicked() {
                                    job = Some(Job::Priority(id, i));
                                    ui.close();
                                }
                            }
                        });
                        ui.menu_button("Efficiency mode", |ui| {
                            for (n, on) in [("On", true), ("Off", false)] {
                                if ui.button(n).clicked() {
                                    job = Some(Job::Efficiency(id, on));
                                    ui.close();
                                }
                            }
                        });
                        if menu_item(ui, '\u{E950}', "Processor cores…", "") {
                            affinity = Some(p.clone());
                        }
                        ui.separator();
                        if let Some(f) = &p.path {
                            if menu_item(ui, '\u{E838}', "Open file location", "") {
                                acts.push(Act::Reveal(f.clone()));
                            }
                            if menu_item(ui, '\u{E71B}', "Copy path", "") {
                                ui.ctx().copy_text(f.display().to_string());
                            }
                            if menu_item(ui, '\u{E946}', "Properties", "") {
                                acts.push(Act::Properties(f.clone()));
                            }
                        }
                    });
                });
            });
        });
        if let Some(j) = job {
            self.start(j);
        }
        if pick.is_some() {
            self.picked = pick;
        }
        if let Some(p) = tree {
            self.ask_tree(&p, &all);
        }
        if let Some(p) = affinity {
            match procs::affinity(p.id()) {
                Ok((now, max)) => self.affinity = Some((p.id(), p.title.clone(), now, max)),
                Err(e) => drop(self.tx.send((e, true))),
            }
        }
        if let Some(p) = picked {
            if self.command.as_ref().map(|c| c.0) != Some(p.id()) {
                self.command = Some((p.id(), procs::command_line(p.id()).unwrap_or_default()));
            }
            Frame::new().fill(PANEL).stroke(Stroke::new(1.0, LINE)).corner_radius(8).inner_margin(10).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.label(bold(&p.title).size(14.5));
                    ui.weak(format!("PID {}  ·  parent {}  ·  {} handles  ·  started {}", p.pid, p.parent, p.handles, win::format_time(p.born as u64)));
                });
                let path = p.path.as_ref().map_or("Path not available without administrator rights".into(), |p| p.display().to_string());
                ui.add(Label::new(RichText::new(path).color(MUTED)).truncate().selectable(true));
                let cmd = &self.command.as_ref().unwrap().1;
                ui.add(Label::new(RichText::new(cmd).monospace().size(11.0).color(MUTED)).truncate().selectable(true)).on_hover_text(cmd);
            });
        }
    }

    fn ask_tree(&mut self, p: &Proc, all: &[Proc]) {
        let t = procs::tree(p.id(), all);
        self.ask = Some((
            format!("End {} and {} more?", p.title, t.len() - 1),
            "Everything these programs haven't saved is lost.".into(),
            Job::End(t),
        ));
    }

    fn performance(&mut self, ui: &mut Ui) {
        let p = self.data.perf.clone();
        let last = |h: &History| h.back().copied().unwrap_or(0.0);
        let rate = |v: f32| format!("{}/s", format_size(v as u64));
        struct Item<'a> {
            title: String,
            sub: String,
            hist: &'a History,
            max: f32,
        }
        let mut items = vec![
            Item { title: "CPU".into(), sub: format!("{:.0}%  {:.2} GHz", last(&p.cpu), p.mhz / 1000.0), hist: &p.cpu, max: 100.0 },
            Item { title: "Memory".into(), sub: format!("{} of {}", format_size(p.used), format_size(p.total)), hist: &p.memory, max: 100.0 },
        ];
        for d in &p.disks {
            items.push(Item { title: format!("Disk {}", d.name), sub: format!("{:.0}%", last(&d.busy)), hist: &d.busy, max: 100.0 });
        }
        for (i, d) in p.gpus.iter().enumerate() {
            let n = if p.gpus.len() > 1 { format!("GPU {i}") } else { "GPU".into() };
            items.push(Item { title: n, sub: format!("{:.0}%  {}", last(&d.busy), format_size(last(&d.a) as u64)), hist: &d.busy, max: 100.0 });
        }
        for d in &p.nets {
            items.push(Item { title: d.name.clone(), sub: format!("↓ {}  ↑ {}", rate(last(&d.a)), rate(last(&d.b))), hist: &d.a, max: peak(&[&d.a]) });
        }
        self.device = self.device.min(items.len() - 1);
        let full = ui.available_rect_before_wrap();
        let mut left = ui.new_child(UiBuilder::new().max_rect(Rect::from_min_size(full.min, vec2(236.0, full.height()))));
        ScrollArea::vertical().id_salt("devices").auto_shrink(false).show(&mut left, |ui| {
            for (i, it) in items.iter().enumerate() {
                let (r, resp) = ui.allocate_exact_size(vec2(226.0, 58.0), Sense::click());
                let on = self.device == i;
                ui.painter().rect_filled(r, 7, if on { SELECT_SOFT } else if resp.hovered() { CARD_HOVER } else { CARD });
                graph(ui.painter(), Rect::from_min_size(r.min + vec2(8.0, 9.0), vec2(64.0, 40.0)), &[(it.hist, ACCENT)], it.max, true);
                let text = |y: f32| Rect::from_min_size(r.min + vec2(82.0, y), vec2(r.width() - 88.0, 20.0));
                text_in(ui.painter(), text(9.0), &it.title, &FontId::new(13.5, bold_family()), TEXT, Align::Min);
                text_in(ui.painter(), text(29.0), &it.sub, &FontId::proportional(12.0), MUTED, Align::Min);
                resp.widget_info(|| WidgetInfo::selected(Role::Button, true, on, &it.title));
                if resp.clicked() {
                    self.device = i;
                }
            }
        });
        let mut ui = ui.new_child(UiBuilder::new().max_rect(Rect::from_min_max(full.min + vec2(250.0, 0.0), full.max)));
        let ui = &mut ui;
        let title = |ui: &mut Ui, a: &str, b: &str| {
            ui.horizontal(|ui| {
                ui.label(bold(a).size(20.0));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| ui.add(Label::new(RichText::new(b).color(MUTED)).truncate()));
            });
        };
        let big = |ui: &mut Ui, keep: f32| {
            let h = (ui.available_height() - keep).max(120.0);
            ui.allocate_exact_size(vec2(ui.available_width(), h), Sense::hover()).0
        };
        let (disks, gpus) = (p.disks.len(), p.gpus.len());
        match self.device {
            0 => {
                title(ui, "CPU", &p.cpu_name);
                let n = p.cores.len().max(1);
                let r = big(ui, 130.0);
                let top = Rect::from_min_size(r.min, vec2(r.width(), r.height() * 0.5 - 4.0));
                graph(ui.painter(), top, &[(&p.cpu, ACCENT)], 100.0, true);
                let cols = (n as f32).sqrt().ceil().max(1.0) as usize * if n > 4 { 2 } else { 1 };
                let cols = cols.min(n);
                let rows = n.div_ceil(cols);
                let (w, h) = (r.width() / cols as f32, (r.height() * 0.5) / rows as f32);
                for (i, c) in p.cores.iter().enumerate() {
                    let at = pos2(r.left() + (i % cols) as f32 * w, top.bottom() + 8.0 + (i / cols) as f32 * h);
                    let cell = Rect::from_min_size(at, vec2(w, h)).shrink(2.0);
                    graph(ui.painter(), cell, &[(c, ACCENT)], 100.0, true);
                    ui.painter().text(cell.min + vec2(5.0, 3.0), Align2::LEFT_TOP, format!("{i}  {:.0}%", last(c)), FontId::proportional(10.0), MUTED);
                }
                facts(ui, &[
                    ("Use", format!("{:.0}%", last(&p.cpu))),
                    ("Speed", format!("{:.2} GHz", p.mhz / 1000.0)),
                    ("Base speed", format!("{:.2} GHz", p.base_mhz as f32 / 1000.0)),
                    ("Cores / logical", format!("{} / {n}", p.physical_cores)),
                    ("Processes", p.processes.to_string()),
                    ("Threads", p.threads.to_string()),
                    ("Handles", p.handles.to_string()),
                    ("Up time", uptime(p.uptime)),
                ]);
            }
            1 => {
                title(ui, "Memory", &format_size(p.total));
                let r = big(ui, 130.0);
                graph(ui.painter(), r, &[(&p.memory, ACCENT)], 100.0, true);
                facts(ui, &[
                    ("In use", format_size(p.used)),
                    ("Available", format_size(p.total - p.used)),
                    ("Committed", format!("{} / {}", format_size(p.commit), format_size(p.commit_limit))),
                    ("Cached", format_size(p.cached)),
                    ("Paged pool", format_size(p.paged)),
                    ("Non-paged pool", format_size(p.nonpaged)),
                ]);
            }
            i => {
                let (kind, d): (u8, &Device) = if i < 2 + disks {
                    (0, &p.disks[i - 2])
                } else if i < 2 + disks + gpus {
                    (1, &p.gpus[i - 2 - disks])
                } else {
                    (2, &p.nets[i - 2 - disks - gpus])
                };
                let name = if kind == 1 { self.gpu_names.join(", ") } else { String::new() };
                title(ui, &items[i].title, &name);
                let r = big(ui, 80.0);
                let half = Rect::from_min_size(r.min, vec2(r.width(), r.height() / 2.0 - 4.0));
                let low = half.translate(vec2(0.0, r.height() / 2.0 + 4.0));
                let caption = |ui: &Ui, r: Rect, t: String| {
                    ui.painter().text(r.min + vec2(8.0, 6.0), Align2::LEFT_TOP, t, FontId::proportional(11.5), MUTED);
                };
                match kind {
                    0 => {
                        graph(ui.painter(), half, &[(&d.busy, ACCENT)], 100.0, true);
                        caption(ui, half, "Active time".into());
                        let m = peak(&[&d.a, &d.b]);
                        graph(ui.painter(), low, &[(&d.a, ACCENT), (&d.b, GOOD)], m, true);
                        caption(ui, low, format!("Read (blue) and write (green), up to {}", rate(m)));
                        facts(ui, &[("Active", format!("{:.0}%", last(&d.busy))), ("Read", rate(last(&d.a))), ("Write", rate(last(&d.b)))]);
                    }
                    1 => {
                        graph(ui.painter(), half, &[(&d.busy, ACCENT)], 100.0, true);
                        caption(ui, half, "Use".into());
                        let m = peak(&[&d.a]);
                        graph(ui.painter(), low, &[(&d.a, ACCENT)], m, true);
                        caption(ui, low, format!("Dedicated memory, up to {}", format_size(m as u64)));
                        facts(ui, &[("Use", format!("{:.0}%", last(&d.busy))), ("Dedicated memory", format_size(last(&d.a) as u64))]);
                    }
                    _ => {
                        let m = peak(&[&d.a, &d.b]);
                        graph(ui.painter(), half, &[(&d.a, ACCENT)], m, true);
                        caption(ui, half, format!("Receiving, up to {}", rate(m)));
                        graph(ui.painter(), low, &[(&d.b, GOOD)], m, true);
                        caption(ui, low, "Sending".into());
                        facts(ui, &[("Receive", rate(last(&d.a))), ("Send", rate(last(&d.b)))]);
                    }
                }
            }
        }
    }

    fn startup(&mut self, ui: &mut Ui, acts: &mut Vec<Act>) {
        ui.horizontal(|ui| {
            self.search_box(ui);
            ui.weak("Programs that start when you sign in. Untick one to stop that; it stays installed.");
        });
        let list = self.data.startup.clone();
        let f = self.filter.to_lowercase();
        let mut v: Vec<&Startup> = list.iter().filter(|s| f.is_empty() || s.name.to_lowercase().contains(&f) || s.command.to_lowercase().contains(&f)).collect();
        order(&mut v, self.sort, |s, c| match c { 1 => s.publisher.to_lowercase(), 2 => s.all_users.to_string(), 3 => s.command.to_lowercase(), _ => s.name.to_lowercase() });
        let mut job = None;
        table(ui, "startup")
            .column(Column::initial(230.0).clip(true)).column(Column::initial(210.0).clip(true))
            .column(Column::initial(90.0)).column(Column::remainder().clip(true))
            .header(26.0, |mut h| {
                for (i, n) in ["Name", "Program", "For", "Command"].iter().enumerate() {
                    h.col(|ui| header(ui, i, n, &mut self.sort));
                }
            })
            .body(|b| b.rows(27.0, v.len(), |mut r| {
                let s = v[r.index()];
                r.col(|ui| {
                    let mut on = s.enabled;
                    if ui.checkbox(&mut on, "").changed() {
                        job = Some(Job::Startup(s.clone(), on));
                    }
                    ui.add(Label::new(RichText::new(&s.name).color(if s.enabled { TEXT } else { MUTED })).truncate());
                });
                r.col(|ui| { ui.add(Label::new(&s.publisher).truncate()); });
                r.col(|ui| { ui.weak(if s.all_users { "Everyone" } else { "You" }); });
                r.col(|ui| { ui.add(Label::new(RichText::new(&s.command).color(MUTED)).truncate()).on_hover_text(&s.command); });
                let resp = r.response();
                if let Some(p) = program(&s.command).filter(|_| resp.double_clicked()) {
                    acts.push(Act::Reveal(p));
                }
            }));
        if let Some(j) = job {
            self.start(j);
        }
    }

    fn services(&mut self, ui: &mut Ui) {
        let list = self.data.services.clone();
        let picked = self.service.as_ref().and_then(|n| list.iter().find(|s| s.name == *n)).cloned();
        let mut job = None;
        ui.horizontal(|ui| {
            self.search_box(ui);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let s = picked.clone().unwrap_or_default();
                let running = s.state == 4;
                for (label, ok, what) in [
                    ("Restart", running, ServiceDo::Restart),
                    ("Stop", running, ServiceDo::Stop),
                    ("Start", s.state == 1 && s.start != 4, ServiceDo::Start),
                ] {
                    if ui.add_enabled(ok, Button::new(label)).clicked() {
                        job = Some(Job::Service(s.name.clone(), what));
                    }
                }
                ui.add_enabled_ui(picked.is_some(), |ui| {
                    ui.menu_button("Starts…", |ui| {
                        for (n, t) in [("Automatic", 2), ("Manual", 3), ("Disabled", 4)] {
                            if ui.selectable_label(s.start == t, n).clicked() {
                                job = Some(Job::Service(s.name.clone(), ServiceDo::StartType(t)));
                                ui.close();
                            }
                        }
                    });
                });
            });
        });
        let f = self.filter.to_lowercase();
        let mut v: Vec<&Service> = list.iter().filter(|s| f.is_empty() || s.name.to_lowercase().contains(&f) || s.title.to_lowercase().contains(&f)).collect();
        order(&mut v, self.sort, |s, c| match c { 1 => s.state_name().into(), 2 => s.start_name().into(), 3 => format!("{:08}", s.pid), 4 => s.name.to_lowercase(), _ => s.title.to_lowercase() });
        let mut pick = None;
        let h = ui.available_height() - if picked.is_some() { 76.0 } else { 4.0 };
        ui.allocate_ui(vec2(ui.available_width(), h), |ui| {
            table(ui, "services")
                .column(Column::remainder().at_least(200.0).clip(true)).column(Column::initial(86.0)).column(Column::initial(86.0))
                .column(Column::initial(64.0)).column(Column::initial(200.0).clip(true))
                .header(26.0, |mut h| {
                    for (i, n) in ["Service", "State", "Starts", "PID", "Short name"].iter().enumerate() {
                        h.col(|ui| header(ui, i, n, &mut self.sort));
                    }
                })
                .body(|b| b.rows(25.0, v.len(), |mut r| {
                    let s = v[r.index()];
                    r.set_selected(self.service.as_ref() == Some(&s.name));
                    r.col(|ui| { ui.add_space(6.0); ui.add(Label::new(&s.title).truncate()); });
                    r.col(|ui| { ui.colored_label(if s.state == 4 { GOOD } else { MUTED }, s.state_name()); });
                    r.col(|ui| { ui.weak(s.start_name()); });
                    r.col(|ui| { ui.weak(if s.pid > 0 { s.pid.to_string() } else { String::new() }); });
                    r.col(|ui| { ui.add(Label::new(RichText::new(&s.name).color(MUTED)).truncate()); });
                    if r.response().clicked() {
                        pick = Some(s.name.clone());
                    }
                }));
        });
        if pick.is_some() {
            self.service = pick;
        }
        if let Some(s) = picked {
            Frame::new().fill(PANEL).stroke(Stroke::new(1.0, LINE)).corner_radius(8).inner_margin(10).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(bold(&s.title));
                ui.add(Label::new(RichText::new(&s.about).color(MUTED)).truncate()).on_hover_text(&s.about);
            });
        }
        match job {
            // Others may depend on it, and so may Windows.
            Some(Job::Service(n, w)) if matches!(w, ServiceDo::Stop | ServiceDo::StartType(4)) => {
                let verb = if w == ServiceDo::Stop { "Stop" } else { "Disable" };
                self.ask = Some((format!("{verb} the service {n}?"), "Programs or parts of Windows that need it may stop working.".into(), Job::Service(n, w)));
            }
            Some(j) => self.start(j),
            None => {}
        }
    }

    fn network(&mut self, ui: &mut Ui) {
        let (conns, all) = (self.data.conns.clone(), self.data.procs.clone());
        let names: HashMap<u32, &str> = all.iter().map(|p| (p.pid, p.title.as_str())).collect();
        ui.horizontal(|ui| {
            self.search_box(ui);
            ui.weak(format!("{} connections and open ports", conns.len()));
        });
        let name = |c: &Conn| names.get(&c.pid).copied().unwrap_or("System").to_owned();
        let f = self.filter.to_lowercase();
        let mut v: Vec<&Conn> = conns.iter().filter(|c| {
            f.is_empty() || name(c).to_lowercase().contains(&f) || c.local.contains(&f) || c.remote.contains(&f) || c.state.to_lowercase().contains(&f) || c.pid.to_string() == f
        }).collect();
        order(&mut v, self.sort, |c, col| match col { 1 => format!("{:08}", c.pid), 2 => c.tcp.to_string(), 3 => c.local.clone(), 4 => c.remote.clone(), 5 => c.state.into(), _ => name(c).to_lowercase() });
        let mut go = None;
        table(ui, "conns")
            .column(Column::remainder().at_least(160.0).clip(true)).column(Column::initial(64.0)).column(Column::initial(56.0))
            .column(Column::initial(210.0).clip(true)).column(Column::initial(230.0).clip(true)).column(Column::initial(100.0))
            .header(26.0, |mut h| {
                for (i, n) in ["Program", "PID", "Type", "Local address", "Remote address", "State"].iter().enumerate() {
                    h.col(|ui| header(ui, i, n, &mut self.sort));
                }
            })
            .body(|b| b.rows(24.0, v.len(), |mut r| {
                let c = v[r.index()];
                r.col(|ui| { ui.add_space(6.0); ui.add(Label::new(name(c)).truncate()); });
                for t in [c.pid.to_string(), if c.tcp { "TCP".into() } else { "UDP".into() }, c.local.clone(), c.remote.clone()] {
                    r.col(|ui| { ui.add(Label::new(RichText::new(t).color(MUTED)).truncate()); });
                }
                r.col(|ui| { ui.colored_label(if c.state == "Established" { GOOD } else { MUTED }, c.state); });
                if r.response().on_hover_text("Double-click to show the process").double_clicked() {
                    go = Some(c.pid);
                }
            }));
        if let Some(pid) = go {
            self.picked = all.iter().find(|p| p.pid == pid).map(Proc::id);
            (self.page, self.sort, self.filter) = (Page::Processes, (1, true), pid.to_string());
            self.shared.page.store(0, Relaxed);
        }
    }

    fn users(&mut self, ui: &mut Ui) {
        let (users, all) = (self.data.users.clone(), self.data.procs.clone());
        for s in users.iter() {
            let mine: Vec<_> = all.iter().filter(|p| p.session == s.id).collect();
            Frame::new().fill(CARD).stroke(Stroke::new(1.0, LINE)).corner_radius(8).inner_margin(14).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.label(icon('\u{E77B}', 24.0).color(ACCENT));
                    ui.vertical(|ui| {
                        ui.label(bold(&s.user).size(15.0));
                        let (cpu, mem): (f32, u64) = mine.iter().fold((0.0, 0), |a, p| (a.0 + p.cpu, a.1 + p.memory));
                        ui.weak(format!("{}  ·  {} processes  ·  CPU {cpu:.0}%  ·  {}", if s.active { "Active" } else { "Disconnected" }, mine.len(), format_size(mem)));
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.button("Sign out").clicked() {
                            self.ask = Some((format!("Sign {} out?", s.user), "Their open programs close, and unsaved work is lost.".into(), Job::Session(s.id, true)));
                        }
                        if s.active && ui.button("Disconnect").on_hover_text("Locks the session; programs keep running").clicked() {
                            self.start(Job::Session(s.id, false));
                        }
                    });
                });
            });
        }
    }

    fn tools(&mut self, ui: &mut Ui) {
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            ui.weak("Windows' own tools for managing this PC. More are in the Control Panel.");
            ui.add_space(6.0);
            ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
            let n = (ui.available_width() / 230.0).floor().max(1.0);
            let w = (ui.available_width() - (n - 1.0) * 8.0) / n - 0.5;
            let card = |ui: &mut Ui, ic: char, name: &str, tint: Color32| {
                let (r, resp) = ui.allocate_exact_size(vec2(w, 52.0), Sense::click());
                let hot = resp.hovered();
                ui.painter().rect(r, 8, if hot { CARD_HOVER } else { CARD }, Stroke::new(1.0, if hot { ACCENT_DEEP } else { LINE }), StrokeKind::Inside);
                ui.painter().text(r.left_center() + vec2(26.0, 0.0), Align2::CENTER_CENTER, ic, FontId::new(19.0, icon_family()), tint);
                ui.painter().text(r.left_center() + vec2(50.0, 0.0), Align2::LEFT_CENTER, name, FontId::proportional(13.5), TEXT);
                let name = name.to_owned();
                resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, &name));
                resp.clicked()
            };
            ui.horizontal_wrapped(|ui| {
                for (ic, name, file) in crate::control::catalog::TOOLS {
                    if card(ui, ic, name, ACCENT) {
                        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
                        std::thread::spawn(move || {
                            let _com = win::Com::new();
                            if let Err(e) = win::shell_execute("open", file, "", None) {
                                let _ = tx.send((format!("{name}: {e}"), true));
                                ctx.request_repaint();
                            }
                        });
                    }
                }
            });
            ui.add_space(8.0);
            ui.label(bold("Power").size(15.0));
            ui.horizontal_wrapped(|ui| {
                for (ic, name, what, ask) in [
                    ('\u{E72E}', "Lock", "lock", ""),
                    ('\u{E708}', "Sleep", "sleep", ""),
                    ('\u{E777}', "Restart", "restart", "Restart this PC?"),
                    ('\u{E7E8}', "Shut down", "shutdown", "Shut this PC down?"),
                ] {
                    if card(ui, ic, name, WARN) {
                        if ask.is_empty() {
                            self.start(Job::Power(what));
                        } else {
                            self.ask = Some((ask.into(), "Save your work in other programs first.".into(), Job::Power(what)));
                        }
                    }
                }
            });
        });
    }

    fn dialogs(&mut self, ctx: &Context) {
        let buttons = |ui: &mut Ui, yes: &str| -> Option<bool> {
            let mut a = None;
            ui.add_space(12.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.add(Button::new(RichText::new(yes).color(Color32::WHITE)).fill(ACCENT_DEEP)).clicked() {
                    a = Some(true);
                }
                if ui.button("Cancel").clicked() {
                    a = Some(false);
                }
            });
            a
        };
        if let Some((title, text, job)) = self.ask.clone() {
            let r = Modal::new(Id::unique("ask")).show(ctx, |ui| {
                ui.set_width(380.0);
                ui.label(bold(title).size(17.0));
                ui.label(text);
                buttons(ui, "Continue")
            });
            if r.inner.is_some() || r.should_close() {
                self.ask = None;
            }
            if r.inner == Some(true) {
                self.start(job);
            }
        }
        if let Some((mut cmd, mut admin)) = self.run.take() {
            let mut go = false;
            let r = Modal::new(Id::unique("run")).show(ctx, |ui| {
                ui.set_width(420.0);
                ui.label(bold("Run new task").size(17.0));
                ui.weak("A program, folder, document or web address");
                let e = ui.add(TextEdit::singleline(&mut cmd).desired_width(f32::INFINITY));
                if ui.memory(|m| m.focused().is_none()) {
                    e.request_focus();
                }
                go = e.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                ui.checkbox(&mut admin, "As administrator");
                buttons(ui, "Run")
            });
            if (go || r.inner == Some(true)) && !cmd.trim().is_empty() {
                let (file, args) = win::split_command(&cmd);
                let verb = if admin { "runas" } else { "" };
                if let Err(e) = win::shell_execute(verb, &file, &args, None) {
                    let _ = self.tx.send((format!("{file}: {e}"), true));
                }
            } else if r.inner.is_none() && !r.should_close() {
                self.run = Some((cmd, admin));
            }
        }
        if let Some((id, name, mut mask, max)) = self.affinity.take() {
            let r = Modal::new(Id::unique("affinity")).show(ctx, |ui| {
                ui.set_width(400.0);
                ui.label(bold(format!("Cores {name} may use")).size(16.0));
                ui.horizontal(|ui| {
                    if ui.button("All").clicked() {
                        mask = max;
                    }
                    if ui.button("None").clicked() {
                        mask = 0;
                    }
                });
                Grid::new("cores").num_columns(6).show(ui, |ui| {
                    for (n, i) in (0..usize::BITS).filter(|i| max >> i & 1 == 1).enumerate() {
                        let mut on = mask >> i & 1 == 1;
                        ui.checkbox(&mut on, i.to_string());
                        mask = if on { mask | 1 << i } else { mask & !(1 << i) };
                        if n % 6 == 5 {
                            ui.end_row();
                        }
                    }
                });
                buttons(ui, "Apply")
            });
            match r.inner {
                Some(true) if mask != 0 => self.start(Job::Affinity(id, mask)),
                Some(true) => drop(self.tx.send(("Pick at least one core".into(), true))),
                Some(false) => {}
                None if r.should_close() => {}
                None => self.affinity = Some((id, name, mask, max)),
            }
        }
    }
}

impl Job {
    fn run(self) -> Result<Option<String>, String> {
        match self {
            Job::End(v) => {
                let n = v.len();
                let mut errors: Vec<String> = v.into_iter().filter_map(|id| procs::end(id).err()).collect();
                // In a tree, children often go by themselves once the parent does.
                errors.retain(|e| n == 1 || !e.contains("already ended"));
                errors.into_iter().next().map_or(Ok(None), Err)
            }
            Job::Suspend(id, on) => procs::suspend(id, on).map(|_| None),
            Job::Priority(id, i) => procs::set_priority(id, procs::PRIORITIES[i].1)
                .map(|_| Some(format!("Priority: {}", procs::PRIORITIES[i].0))),
            Job::Efficiency(id, on) => procs::set_efficiency(id, on)
                .map(|_| Some(format!("Efficiency mode {}", if on { "on" } else { "off" }))),
            Job::Affinity(id, m) => procs::set_affinity(id, m).map(|_| Some("Cores changed".into())),
            Job::Service(n, w) => system::service(&n, w).map(|_| Some(format!("{n}: done"))),
            Job::Startup(s, on) => system::set_startup(&s, on).map(|_| None),
            Job::Session(id, out) => system::end_session(id, out).map(|_| None),
            Job::Power(w) => {
                let run = |exe: &str, a: &[&str]| {
                    use std::os::windows::process::CommandExt;
                    std::process::Command::new(exe).args(a).creation_flags(0x0800_0000).spawn().map(|_| None).map_err(|e| e.to_string())
                };
                match w {
                    "lock" => run("rundll32.exe", &["user32.dll,LockWorkStation"]),
                    "sleep" => run("rundll32.exe", &["powrprof.dll,SetSuspendState", "0,1,0"]),
                    "restart" => run("shutdown.exe", &["/r", "/t", "0"]),
                    _ => run("shutdown.exe", &["/s", "/t", "0"]),
                }
            }
        }
    }
}

fn sample(shared: &Shared, ctx: &Context) {
    let mut s = Sampler::default();
    let mut reader = procs::Reader::default();
    let mut round = 0u32;
    loop {
        let open = shared.open.load(Relaxed);
        s.light();
        if open {
            s.full();
            let procs = Arc::new(reader.read(&s.gpu_by_pid));
            let page = shared.page.load(Relaxed);
            let is = |p: Page| page == p as u8;
            let services = (is(Page::Services) || round % 10 == 0).then(|| Arc::new(system::services()));
            let startup = is(Page::Startup).then(|| Arc::new(system::startup()));
            let conns = is(Page::Network).then(|| Arc::new(system::connections()));
            let users = is(Page::Users).then(|| Arc::new(system::sessions()));
            let mut d = shared.data.lock().unwrap();
            d.procs = procs;
            if let Some(v) = services { d.services = v }
            if let Some(v) = startup { d.startup = v }
            if let Some(v) = conns { d.conns = v }
            if let Some(v) = users { d.users = v }
            round += 1;
        }
        shared.data.lock().unwrap().perf = Arc::new(s.perf.clone());
        ctx.request_repaint();
        let every = Duration::from_millis(if open { 1000 } else { 2000 });
        let g = shared.wake.0.lock().unwrap();
        let (mut g, _) = shared.wake.1.wait_timeout_while(g, every, |w| !*w).unwrap();
        *g = false;
    }
}

/// One of the page buttons at the top.
pub fn pill(ui: &mut Ui, on: bool, ic: char, name: &str, narrow: bool) -> Response {
    let w = if narrow { 40.0 } else { ui.painter().layout_no_wrap(name.into(), FontId::proportional(13.0), TEXT).size().x + 42.0 };
    let (r, resp) = ui.allocate_exact_size(vec2(w, 32.0), Sense::click());
    let fill = if on { SELECT } else if resp.hovered() { CARD_HOVER } else { CARD };
    ui.painter().rect_filled(r, 7, fill);
    ui.painter().text(r.left_center() + vec2(19.0, 0.0), Align2::CENTER_CENTER, ic, FontId::new(14.0, icon_family()), if on { Color32::WHITE } else { ACCENT });
    if !narrow {
        ui.painter().text(r.left_center() + vec2(33.0, 0.0), Align2::LEFT_CENTER, name, FontId::proportional(13.0), TEXT);
    }
    resp.widget_info(|| WidgetInfo::selected(Role::Button, true, on, name));
    resp.on_hover_text(name)
}

pub fn table<'a>(ui: &'a mut Ui, id: &str) -> TableBuilder<'a> {
    TableBuilder::new(ui).id_salt(id).striped(true).resizable(true).sense(Sense::click())
        .auto_shrink(false).cell_layout(Layout::left_to_right(Align::Center))
}
pub fn header(ui: &mut Ui, i: usize, name: &str, sort: &mut (usize, bool)) {
    let arrow = if sort.0 != i { "" } else if sort.1 { " ↓" } else { " ↑" };
    let t = RichText::new(format!("{name}{arrow}")).size(12.0).color(if sort.0 == i { TEXT } else { MUTED });
    if ui.add(Label::new(t).truncate().sense(Sense::click())).clicked() {
        *sort = if sort.0 == i { (i, !sort.1) } else { (i, i > 0 && i < 5) };
    }
}
pub fn order<T>(v: &mut [&T], sort: (usize, bool), key: impl Fn(&T, usize) -> String) {
    v.sort_by_cached_key(|x| key(x, sort.0));
    if sort.1 {
        v.reverse();
    }
}

fn peak(h: &[&History]) -> f32 {
    let m = h.iter().flat_map(|h| h.iter()).fold(0.0f32, |a, b| a.max(*b));
    // Round steps, so the scale doesn't jump at every sample.
    let mut top = 100.0 * 1024.0;
    while top < m {
        top *= 2.0;
    }
    top
}

fn graph(p: &Painter, r: Rect, lines: &[(&History, Color32)], max: f32, framed: bool) {
    if framed {
        p.rect(r, 5, PANEL, Stroke::new(1.0, LINE), StrokeKind::Inside);
        if r.width() > 200.0 {
            for i in 1..4 {
                p.hline(r.x_range(), r.top() + r.height() * i as f32 / 4.0, Stroke::new(1.0, LINE.gamma_multiply(0.5)));
            }
        }
    }
    let inner = r.shrink(1.5);
    for (h, c) in lines {
        let step = inner.width() / (KEEP - 1) as f32;
        let pts: Vec<Pos2> = h
            .iter()
            .rev()
            .enumerate()
            .map(|(i, v)| pos2(inner.right() - i as f32 * step, inner.bottom() - (v / max).clamp(0.0, 1.0) * inner.height()))
            .collect();
        let mut m = Mesh::default();
        for w in pts.windows(2) {
            let i = m.vertices.len() as u32;
            for q in w {
                m.colored_vertex(*q, c.gamma_multiply(0.28));
                m.colored_vertex(pos2(q.x, inner.bottom()), c.gamma_multiply(0.03));
            }
            m.add_triangle(i, i + 1, i + 2);
            m.add_triangle(i + 1, i + 2, i + 3);
        }
        p.add(m);
        p.line(pts, Stroke::new(1.5, *c));
    }
}

fn facts(ui: &mut Ui, f: &[(&str, String)]) {
    ui.add_space(8.0);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(26.0, 8.0);
        for (k, v) in f {
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 1.0;
                ui.label(RichText::new(*k).small().color(MUTED));
                ui.label(bold(v).size(15.5));
            });
        }
    });
}
fn uptime(s: u64) -> String {
    format!("{}d {:02}:{:02}:{:02}", s / 86400, s / 3600 % 24, s / 60 % 60, s % 60)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn commands() {
        assert_eq!(win::split_command(r#""C:\a b\x.exe" -y 1"#), (r"C:\a b\x.exe".into(), "-y 1".into()));
        assert_eq!(win::split_command("notepad a.txt"), ("notepad".into(), "a.txt".into()));
        assert_eq!(win::split_command(r"C:\Program Files"), (r"C:\Program Files".into(), "".into()));
        // Not quoted, as many uninstallers register themselves.
        let dir = std::env::temp_dir().join(format!("noctis split {}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("un install.exe");
        std::fs::write(&exe, "").unwrap();
        assert_eq!(win::split_command(&format!("{} /S", exe.display())), (exe.display().to_string(), "/S".into()));
        std::fs::remove_dir_all(&dir).unwrap();
    }
    #[test]
    fn times() {
        assert_eq!(uptime(90061), "1d 01:01:01");
    }
}
