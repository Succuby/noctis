//! The window: tabs, sidebar, toolbar, and carrying out what panes ask for.

use crate::bin::Bin;
use crate::control::Control;
use crate::fileops::{self, Op, Outcome};
use crate::folder::*;
use crate::icons::Icons;
use crate::preview::Preview;
use crate::settings::{self, Settings, View};
use crate::target::{self, Target};
use crate::tasks::Tasks;
use crate::{archive, shellmenu, win};
use eframe::egui::*;
use noctis_shell::{APP_NAME, VERSION, integration, theme::*};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

pub enum Msg {
    Done(Outcome, After),
    Toast(String, bool),
    Open(Target),
    Drives(Vec<win::Drive>),
}

/// What to do once an operation is over.
#[derive(Default)]
pub struct After {
    is_undo: bool,
    /// It was itself an undo: what of it, to keep if it didn't finish.
    undoing: Option<(&'static str, Op)>,
    /// It pasted a cut; the clipboard's number then.
    cut: Option<u32>,
}

struct Tab {
    id: u64,
    kind: Kind,
}
enum Kind {
    Folder { panes: Vec<Pane>, active: usize },
    Tasks,
    Control,
    Bin,
    Settings,
}

struct Toast {
    text: String,
    bad: bool,
    until: Instant,
}

pub struct App {
    tabs: Vec<Tab>,
    active: usize,
    next_tab: u64,
    pub settings: Settings,
    saved: Settings,
    icons: Icons,
    types: Types,
    preview: Preview,
    tasks: Tasks,
    control: Control,
    bin: Bin,
    drives: Vec<win::Drive>,
    drives_at: Instant,
    drives_busy: bool,
    places: Vec<(&'static str, char, PathBuf)>,
    cut: HashSet<PathBuf>,
    /// `None`: something that can't be undone, so that Ctrl+Z doesn't silently
    /// take back an older change instead.
    undo: Vec<(&'static str, Option<Op>)>,
    running: usize,
    toasts: Vec<Toast>,
    confirm: Option<Op>,
    /// The question is about undoing this.
    confirm_undo: Option<&'static str>,
    tx: mpsc::Sender<Msg>,
    rx: mpsc::Receiver<Msg>,
    focus_search: bool,
    drag_out: Option<Vec<PathBuf>>,
    release_pointer: bool,
    elevated: bool,
    /// Asked from the registry once, then kept up to date by our own changes.
    is_default: bool,
    hotkey: bool,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>, start: Target, tx: mpsc::Sender<Msg>, rx: mpsc::Receiver<Msg>) -> Self {
        let ctx = &cc.egui_ctx;
        apply(ctx);
        let settings = settings::load();
        let mut app = Self {
            tabs: vec![],
            active: 0,
            next_tab: 1,
            icons: Icons::new(ctx),
            types: Default::default(),
            preview: Default::default(),
            tasks: Tasks::new(ctx),
            control: Control::new(ctx),
            bin: Bin::new(),
            drives: vec![],
            drives_at: Instant::now(),
            drives_busy: false,
            places: win::known_folders(),
            cut: Default::default(),
            undo: vec![],
            running: 0,
            toasts: vec![],
            confirm: None,
            confirm_undo: None,
            tx,
            rx,
            focus_search: false,
            drag_out: None,
            release_pointer: false,
            elevated: win::is_elevated(),
            is_default: integration::is_default(&Default::default()),
            hotkey: integration::hotkey_enabled(),
            saved: settings.clone(),
            settings,
        };
        app.load_drives(ctx);
        if matches!(start, Target::Show) && app.settings.reopen_tabs {
            for t in app.settings.tabs.clone() {
                app.new_tab(ctx, t.map_or(Loc::Home, Loc::Dir));
            }
        }
        app.open(ctx, start);
        if app.tabs.is_empty() {
            app.new_tab(ctx, Loc::Home);
        }
        app
    }

    fn load_drives(&mut self, ctx: &Context) {
        if self.drives_busy {
            return;
        }
        (self.drives_busy, self.drives_at) = (true, Instant::now());
        let (tx, ctx) = (self.tx.clone(), ctx.clone());
        std::thread::spawn(move || {
            let _ = tx.send(Msg::Drives(win::drives()));
            ctx.request_repaint();
        });
    }

    fn new_tab(&mut self, ctx: &Context, loc: Loc) {
        let pane = Pane::new(ctx, loc, &self.settings);
        self.push_tab(Kind::Folder { panes: vec![pane], active: 0 });
    }
    fn push_tab(&mut self, kind: Kind) {
        self.next_tab += 1;
        self.tabs.push(Tab { id: self.next_tab, kind });
        self.active = self.tabs.len() - 1;
    }
    fn close_tab(&mut self, ctx: &Context, i: usize) {
        self.tabs.remove(i);
        if self.active > i || self.active == self.tabs.len() {
            self.active = self.active.saturating_sub(1);
        }
        if self.tabs.is_empty() {
            self.new_tab(ctx, Loc::Home);
        }
    }
    /// Shows the one tab of this kind.
    fn only(&mut self, kind: Kind) {
        let same = |t: &Tab| std::mem::discriminant(&t.kind) == std::mem::discriminant(&kind);
        match self.tabs.iter().position(same) {
            Some(i) => self.active = i,
            None => self.push_tab(kind),
        }
    }

    fn open(&mut self, ctx: &Context, t: Target) {
        match t {
            Target::Show => {}
            Target::Home => self.new_tab(ctx, Loc::Home),
            Target::Tasks => self.only(Kind::Tasks),
            Target::Control => self.only(Kind::Control),
            Target::Bin => self.only(Kind::Bin),
            Target::Dir(d) => self.new_tab(ctx, Loc::Dir(d)),
            Target::Select(f) => {
                let dir = f.parent().map_or(Loc::Home, |p| Loc::Dir(p.to_owned()));
                self.new_tab(ctx, dir);
                if let Some(p) = self.pane() {
                    p.select_next = vec![f];
                }
            }
            Target::Explorer(p) => {
                if let Err(e) = target::to_explorer(&p) {
                    self.toast(e, true);
                }
            }
        }
    }

    fn pane(&mut self) -> Option<&mut Pane> {
        match &mut self.tabs.get_mut(self.active)?.kind {
            Kind::Folder { panes, active } => panes.get_mut(*active),
            _ => None,
        }
    }
    fn panes(&mut self) -> impl Iterator<Item = &mut Pane> {
        self.tabs.iter_mut().flat_map(|t| match &mut t.kind {
            Kind::Folder { panes, .. } => panes.as_mut_slice(),
            _ => &mut [],
        })
    }

    pub fn toast(&mut self, text: impl Into<String>, bad: bool) {
        let secs = if bad { 8 } else { 3 };
        self.toasts.push(Toast { text: text.into(), bad, until: Instant::now() + Duration::from_secs(secs) });
        if self.toasts.len() > 4 {
            self.toasts.remove(0);
        }
    }

    fn run_op(&mut self, ctx: &Context, op: Op) {
        self.run_then(ctx, op, After::default());
    }
    fn run_then(&mut self, ctx: &Context, op: Op, mut after: After) {
        self.running += 1;
        let (tx, ctx) = (self.tx.clone(), ctx.clone());
        std::thread::spawn(move || {
            let o = fileops::run(&op, false);
            // What is left of an undo that didn't finish can be tried again.
            after.undoing = after.undoing.filter(|_| o.cancelled || o.error.is_some())
                .and_then(|(what, _)| Some((what, op.remaining()?)));
            let _ = tx.send(Msg::Done(o, after));
            ctx.request_repaint();
        });
    }
    /// Other slow work that ends in a new item to select, or an error.
    fn background(&mut self, ctx: &Context, f: impl FnOnce() -> Result<PathBuf, String> + Send + 'static) {
        let (tx, ctx) = (self.tx.clone(), ctx.clone());
        self.running += 1;
        std::thread::spawn(move || {
            let (created, error) = match f() {
                Ok(p) => (vec![p], None),
                Err(e) => (vec![], Some(e)),
            };
            let _ = tx.send(Msg::Done(Outcome { label: "ZIP", error, undo: None, changed: !created.is_empty(), created, cancelled: false }, After::default()));
            ctx.request_repaint();
        });
    }

    fn receive(&mut self, ctx: &Context) {
        while let Ok(m) = self.rx.try_recv() {
            match m {
                Msg::Toast(t, bad) => self.toast(t, bad),
                Msg::Drives(d) => (self.drives, self.drives_busy) = (d, false),
                Msg::Open(t) => {
                    self.open(ctx, t);
                    ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
                    ctx.send_viewport_cmd(ViewportCommand::Focus);
                }
                Msg::Done(o, after) => {
                    self.running -= 1;
                    self.select_created(&o.created);
                    if let Some((what, op)) = after.undoing {
                        self.can_undo(what, Some(op));
                    } else if !after.is_undo && o.changed {
                        self.can_undo(o.label, o.undo);
                    }
                    if let Some(n) = after.cut
                        && o.error.is_none() && !o.cancelled
                    {
                        // Moved: it can't be pasted twice. Unless there is something new by now.
                        if n == fileops::clipboard_number() {
                            fileops::clipboard_clear();
                        }
                        self.cut.clear();
                    }
                    if let Some(e) = o.error {
                        self.toast(format!("{}: {e}", o.label), true);
                    }
                    self.load_drives(ctx);
                }
            }
        }
        // Drives come and go; usage changes.
        if self.drives_at.elapsed() > Duration::from_secs(5) && ctx.input(|i| i.focused) {
            self.load_drives(ctx);
        }
    }

    fn can_undo(&mut self, what: &'static str, op: Option<Op>) {
        self.undo.push((what, op));
        if self.undo.len() > 50 {
            self.undo.remove(0);
        }
    }

    fn select_created(&mut self, created: &[PathBuf]) {
        let s = self.settings.clone();
        for p in self.panes().filter(|p| p.search.is_empty()) {
            let here: Vec<PathBuf> = created
                .iter()
                .filter(|c| c.parent().is_some_and(|d| p.loc.dir().is_some_and(|l| fileops::same_path(l, d))))
                .cloned()
                .collect();
            if !here.is_empty() {
                p.select_next = here;
            }
            // Network folders don't always report changes by themselves.
            p.reload(&s);
        }
    }

    fn do_all(&mut self, ctx: &Context, acts: Vec<Act>) {
        for a in acts {
            if let Err(e) = self.act(ctx, a) {
                self.toast(e, true);
            }
        }
    }

    fn act(&mut self, ctx: &Context, a: Act) -> Result<(), String> {
        let s = self.settings.clone();
        let dir = self.pane().and_then(|p| p.loc.dir().map(Path::to_owned));
        let on_selection = matches!(a, Act::Copy | Act::Cut | Act::Recycle | Act::Delete | Act::CopyPath | Act::Compress);
        let sel = self.pane().filter(|_| on_selection).map(|p| p.selection()).unwrap_or_default();
        match a {
            Act::Go(l) => match self.pane() {
                Some(p) => p.go(l, &s),
                None => self.new_tab(ctx, l),
            },
            Act::Tab(l) => self.new_tab(ctx, l),
            Act::OtherPane(l) => {
                if let Some(Tab { kind: Kind::Folder { panes, active }, .. }) = self.tabs.get_mut(self.active) {
                    if panes.len() == 1 {
                        panes.push(Pane::new(ctx, l, &s));
                        *active = 1;
                    } else {
                        *active = 1 - *active;
                        panes[*active].go(l, &s);
                    }
                }
            }
            Act::OpenFile(p) => {
                let (tx, ctx) = (self.tx.clone(), ctx.clone());
                win::open_file(&p, move |e| {
                    let _ = tx.send(Msg::Toast(e, true));
                    ctx.request_repaint();
                });
            }
            Act::OpenWith(p) => self.shell(ctx, "openas", p),
            Act::Admin(p) => self.shell(ctx, "runas", p),
            Act::Copy | Act::Cut if sel.is_empty() => {}
            Act::Copy | Act::Cut => {
                let cut = matches!(a, Act::Cut);
                if !fileops::clipboard_set(&sel, cut) {
                    return Err("Another program is using the clipboard; try again".into());
                }
                self.cut = if cut { sel.into_iter().collect() } else { HashSet::new() };
            }
            Act::Paste => {
                let Some(to) = dir else { return Ok(()) };
                let number = fileops::clipboard_number();
                let Some((from, cut)) = fileops::clipboard_get() else {
                    return Err("There are no files to paste".into());
                };
                let op = if cut { Op::Move { from, to } } else { Op::Copy { from, to } };
                self.run_then(ctx, op, After { cut: cut.then_some(number), ..Default::default() });
            }
            Act::Recycle | Act::Delete if sel.is_empty() => {}
            Act::Recycle if !sel.iter().all(|p| fileops::recycles(p)) => {
                self.confirm = Some(Op::Delete(sel));
            }
            Act::Recycle if s.confirm_recycle => self.confirm = Some(Op::Recycle(sel)),
            Act::Recycle => self.run_op(ctx, Op::Recycle(sel)),
            Act::Delete => self.confirm = Some(Op::Delete(sel)),
            Act::Rename => {
                if let Some(p) = self.pane() {
                    p.start_rename();
                }
            }
            Act::NewFolder | Act::NewFile => {
                let Some(d) = dir else { return Ok(()) };
                let new = create(&d, matches!(a, Act::NewFolder))?;
                self.can_undo("New item", None);
                if let Some(p) = self.pane() {
                    p.select_next = vec![new.clone()];
                    p.reload(&s);
                    p.rename = Some((new.clone(), name_of(&new), false));
                }
            }
            Act::CopyPath => {
                let v = if sel.is_empty() { dir.into_iter().collect() } else { sel };
                if !v.is_empty() {
                    let t: Vec<String> = v.iter().map(|p| p.display().to_string()).collect();
                    ctx.copy_text(t.join("\r\n"));
                    self.toast("Path copied", false);
                }
            }
            Act::Compress if !sel.is_empty() => self.background(ctx, move || archive::compress(&sel)),
            Act::Compress => {}
            Act::Extract(p) => self.background(ctx, move || archive::extract(&p)),
            Act::Properties(p) => win::show_properties(&p),
            Act::Terminal(p) => win::open_terminal(&p)?,
            Act::Pin(p) => {
                if !self.settings.pinned.contains(&p) {
                    self.settings.pinned.push(p);
                }
            }
            Act::Unpin(p) => self.settings.pinned.retain(|x| *x != p),
            Act::WindowsMenu(v) => {
                let mut at = windows::Win32::Foundation::POINT::default();
                // SAFETY: writes to a live local.
                unsafe {
                    let _ = windows::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut at);
                }
                shellmenu::show(&v, at.x, at.y).map_err(|e| e.to_string())?;
            }
            Act::Refresh => {
                if let Some(p) = self.pane() {
                    p.reload(&s);
                }
                self.load_drives(ctx);
            }
            Act::Run(op) => self.run_op(ctx, op),
            Act::Tasks => self.only(Kind::Tasks),
            Act::TaskPage(p) => {
                self.only(Kind::Tasks);
                self.tasks.show(p);
            }
            Act::Wallpaper(p) => win::set_wallpaper(&p)?,
            Act::Control => self.only(Kind::Control),
            Act::Bin => self.only(Kind::Bin),
            Act::Settings => self.only(Kind::Settings),
            Act::Search => self.focus_search = true,
            Act::Explorer(p) => {
                let (tx, ctx) = (self.tx.clone(), ctx.clone());
                std::thread::spawn(move || {
                    if let Err(e) = target::to_explorer(&p) {
                        let _ = tx.send(Msg::Toast(e, true));
                        ctx.request_repaint();
                    }
                });
            }
            Act::Reveal(p) => self.open(ctx, Target::Select(p)),
        }
        Ok(())
    }

    fn shell(&mut self, ctx: &Context, verb: &'static str, p: PathBuf) {
        let (tx, ctx) = (self.tx.clone(), ctx.clone());
        std::thread::spawn(move || {
            let _com = win::Com::new();
            if let Err(e) = win::shell_execute(verb, &p, "", p.parent()) {
                let _ = tx.send(Msg::Toast(e, true));
                ctx.request_repaint();
            }
        });
    }

    fn take_back(&mut self, ctx: &Context) {
        match self.undo.pop() {
            // Taking back a copy deletes it. Without a Recycle Bin that is for good.
            Some((what, Some(Op::Recycle(v)))) if !v.iter().all(|p| fileops::recycles(p)) => {
                self.confirm = Some(Op::Delete(v));
                self.confirm_undo = Some(what);
            }
            Some((what, Some(op))) => {
                self.toast(format!("Undoing: {what}"), false);
                self.run_then(ctx, op.clone(), After { is_undo: true, undoing: Some((what, op)), cut: None });
            }
            Some((what, None)) => self.toast(format!("{what}: this can't be undone"), false),
            None => self.toast("Nothing to undo", false),
        }
    }

    fn shortcuts(&mut self, ctx: &Context, acts: &mut Vec<Act>) {
        const CTRL: Modifiers = Modifiers::COMMAND;
        let ctrl_shift = Modifiers::COMMAND | Modifiers::SHIFT;
        let hit = |m: Modifiers, k: Key| pressed(ctx, m, k);
        // These work while typing as well.
        if hit(ctrl_shift, Key::Tab) {
            self.active = (self.active + self.tabs.len() - 1) % self.tabs.len();
        }
        if hit(CTRL, Key::Tab) {
            self.active = (self.active + 1) % self.tabs.len();
        }
        if hit(CTRL, Key::T) {
            let l = self.pane().map_or(Loc::Home, |p| p.loc.clone());
            self.new_tab(ctx, l);
        }
        if hit(CTRL, Key::W) {
            self.close_tab(ctx, self.active);
        }
        if hit(CTRL, Key::F) {
            self.focus_search = true;
        }
        if hit(CTRL, Key::L) || hit(Modifiers::ALT, Key::D) || hit(Modifiers::NONE, Key::F4) {
            if let Some(p) = self.pane() {
                p.path_edit = Some((p.loc.dir().map(|d| d.display().to_string()).unwrap_or_default(), false));
            }
        }
        if hit(ctrl_shift, Key::M) {
            acts.push(Act::Tasks);
        }
        if hit(ctrl_shift, Key::P) {
            acts.push(Act::Control);
        }
        // A box being typed in loses the focus just before Escape or Enter gets here.
        let editing = self.pane().is_some_and(|p| p.rename.is_some() || p.path_edit.is_some());
        if editing || ctx.text_edit_focused() || Popup::is_any_open(ctx) || self.confirm.is_some() {
            return;
        }
        for k in 0..9 {
            let key = [Key::Num1, Key::Num2, Key::Num3, Key::Num4, Key::Num5, Key::Num6, Key::Num7, Key::Num8, Key::Num9][k];
            if hit(CTRL, key) && k < self.tabs.len() {
                self.active = k;
            }
        }
        let s = self.settings.clone();
        if self.pane().is_none() {
            return;
        }
        for (m, k, a) in [
            (ctrl_shift, Key::C, Act::CopyPath),
            (ctrl_shift, Key::N, Act::NewFolder),
            (CTRL, Key::C, Act::Copy),
            (CTRL, Key::X, Act::Cut),
            (CTRL, Key::V, Act::Paste),
            (Modifiers::SHIFT, Key::Delete, Act::Delete),
            (Modifiers::NONE, Key::Delete, Act::Recycle),
            (Modifiers::NONE, Key::F2, Act::Rename),
            (Modifiers::NONE, Key::F5, Act::Refresh),
        ] {
            if hit(m, k) {
                acts.push(a);
            }
        }
        if hit(CTRL, Key::Z) {
            self.take_back(ctx);
        }
        if hit(CTRL, Key::H) {
            self.settings.show_hidden = !s.show_hidden;
            self.reload_all();
        }
        if hit(CTRL, Key::P) {
            self.settings.preview = !s.preview;
        }
        if hit(Modifiers::NONE, Key::F6) {
            self.split(ctx);
        }
        let p = self.pane().unwrap();
        if hit(CTRL, Key::A) {
            p.select_all();
        }
        if hit(Modifiers::ALT, Key::Enter) {
            let one = p.selection().into_iter().next().or(p.loc.dir().map(Path::to_owned));
            acts.extend(one.map(Act::Properties));
        }
        let mouse = |b| ctx.input(|i| i.pointer.button_pressed(b));
        if hit(Modifiers::ALT, Key::ArrowLeft) || hit(Modifiers::NONE, Key::Backspace) || mouse(PointerButton::Extra1) {
            p.go_back(&s);
        }
        if hit(Modifiers::ALT, Key::ArrowRight) || mouse(PointerButton::Extra2) {
            p.go_forward(&s);
        }
        if hit(Modifiers::ALT, Key::ArrowUp) {
            p.go_up(&s);
        }
        if hit(Modifiers::NONE, Key::Escape) {
            if !p.search.is_empty() {
                p.search.clear();
                p.reload(&s);
            } else {
                p.selected.clear();
            }
        }
        // Enter on a button reached with Tab is for that button.
        if ctx.memory(|m| m.focused()).is_none() {
            p.keyboard(acts);
        }
    }

    fn reload_all(&mut self) {
        let s = self.settings.clone();
        for p in self.panes() {
            p.reload(&s);
        }
    }
    fn split(&mut self, ctx: &Context) {
        let s = self.settings.clone();
        if let Some(Tab { kind: Kind::Folder { panes, active }, .. }) = self.tabs.get_mut(self.active) {
            if panes.len() == 1 {
                panes.push(Pane::new(ctx, panes[0].loc.clone(), &s));
                *active = 1;
            } else {
                panes.truncate(1);
                *active = 0;
            }
        }
    }

    fn tab_bar(&mut self, ui: &mut Ui, acts: &mut Vec<Act>) {
        let ctx = ui.ctx().clone();
        let mut close = None;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            let w = ((ui.available_width() - 40.0) / self.tabs.len() as f32 - 4.0).clamp(46.0, 210.0);
            for (i, t) in self.tabs.iter().enumerate() {
                let (ic, title, dir) = match &t.kind {
                    Kind::Folder { panes, active } => {
                        let l = &panes[*active].loc;
                        (if *l == Loc::Home { '\u{E80F}' } else { '\u{E8B7}' }, l.title(), l.dir())
                    }
                    Kind::Tasks => ('\u{E9D9}', "Task Manager".into(), None),
                    Kind::Control => ('\u{E9E9}', "Control Panel".into(), None),
                    Kind::Bin => ('\u{E74D}', "Recycle Bin".into(), None),
                    Kind::Settings => ('\u{E713}', "Noctis settings".into(), None),
                };
                let (r, _) = ui.allocate_exact_size(vec2(w, 32.0), Sense::hover());
                let resp = ui.interact(r, Id::unique(("tab", t.id)), Sense::click());
                let on = i == self.active;
                let hot = ui.rect_contains_pointer(r);
                let fill = if on { CARD_HOVER } else if hot { CARD } else { Color32::TRANSPARENT };
                ui.painter().rect_filled(r, 7, fill);
                if on {
                    let u = Rect::from_min_max(pos2(r.left() + 10.0, r.bottom() - 2.0), pos2(r.right() - 10.0, r.bottom()));
                    ui.painter().rect_filled(u, 1, ACCENT);
                }
                ui.painter().text(r.left_center() + vec2(17.0, 0.0), Align2::CENTER_CENTER, ic,
                    FontId::new(14.0, icon_family()), if on { ACCENT } else { MUTED });
                let x = Rect::from_center_size(r.right_center() - vec2(15.0, 0.0), Vec2::splat(20.0));
                let label = Rect::from_min_max(r.min + vec2(31.0, 0.0), pos2(x.left() - 2.0, r.bottom()));
                text_in(ui.painter(), label, &title, &FontId::proportional(13.0), if on { TEXT } else { MUTED }, Align::Min);
                let name = title.clone();
                resp.widget_info(|| WidgetInfo::selected(Role::Button, true, on, &name));
                if w > 70.0 && (on || hot) {
                    let xr = ui.interact(x, Id::unique(("close", t.id)), Sense::click());
                    if xr.hovered() {
                        ui.painter().rect_filled(x, 5, LINE);
                    }
                    ui.painter().text(x.center(), Align2::CENTER_CENTER, '\u{E8BB}', FontId::new(9.0, icon_family()), MUTED);
                    if xr.clicked() {
                        close = Some(i);
                    }
                }
                if resp.clicked() {
                    self.active = i;
                }
                if resp.middle_clicked() {
                    close = Some(i);
                }
                if let Some(d) = dir {
                    drop_target(ui, &resp, d, acts);
                    // Holding files over a tab opens it.
                    if DragAndDrop::has_any_payload(&ctx) && resp.contains_pointer() {
                        self.active = i;
                    }
                    resp.on_hover_text(d.display().to_string());
                }
            }
            if icon_button(ui, '\u{E710}', "New tab (Ctrl+T)", true) {
                acts.push(Act::Tab(Loc::Home));
            }
        });
        if let Some(i) = close {
            self.close_tab(&ctx, i);
        }
        self.active = self.active.min(self.tabs.len() - 1);
    }

    fn sidebar(&mut self, ui: &mut Ui, acts: &mut Vec<Act>) {
        let here = self.pane().map(|p| p.loc.clone());
        let on_tasks = matches!(self.tabs[self.active].kind, Kind::Tasks);
        let on_control = matches!(self.tabs[self.active].kind, Kind::Control);
        let on_bin = matches!(self.tabs[self.active].kind, Kind::Bin);
        let on_settings = matches!(self.tabs[self.active].kind, Kind::Settings);
        let row = |ui: &mut Ui, ic: char, label: &str, on: bool| {
            let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 30.0), Sense::click());
            let fill = if on { SELECT_SOFT } else if resp.hovered() { CARD } else { Color32::TRANSPARENT };
            ui.painter().rect_filled(r, 6, fill);
            if on {
                ui.painter().rect_filled(Rect::from_min_size(r.min + vec2(1.0, 7.0), vec2(3.0, 16.0)), 2, ACCENT);
            }
            ui.painter().text(r.left_center() + vec2(19.0, 0.0), Align2::CENTER_CENTER, ic, FontId::new(15.0, icon_family()), ACCENT);
            text_in(ui.painter(), Rect::from_min_max(r.min + vec2(37.0, 0.0), r.max - vec2(6.0, 0.0)), label, &FontId::proportional(13.5), TEXT, Align::Min);
            let l = label.to_owned();
            resp.widget_info(|| WidgetInfo::selected(Role::Button, true, on, &l));
            resp
        };
        let head = |ui: &mut Ui, t: &str| {
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.add_space(8.0);
                ui.label(bold(t).size(11.5).color(MUTED));
            });
        };
        let bottom = 240.0;
        ScrollArea::vertical().id_salt("side").max_height(ui.available_height() - bottom).auto_shrink(false).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            if row(ui, '\u{E80F}', "Home", here == Some(Loc::Home)).clicked() {
                acts.push(Act::Go(Loc::Home));
            }
            head(ui, "PLACES");
            let is = |p: &Path| here.as_ref().and_then(|l| l.dir()).is_some_and(|d| fileops::same_path(d, p));
            for (name, ic, path) in &self.places {
                let r = row(ui, *ic, name, is(path));
                open_on_click(&r, path, acts);
                drop_target(ui, &r, path, acts);
            }
            if !self.settings.pinned.is_empty() {
                head(ui, "PINNED");
            }
            for p in &self.settings.pinned {
                let r = row(ui, '\u{E718}', &name_of(p), is(p));
                open_on_click(&r, p, acts);
                drop_target(ui, &r, p, acts);
                r.context_menu(|ui| {
                    if menu_item(ui, '\u{E77A}', "Unpin", "") {
                        acts.push(Act::Unpin(p.clone()));
                    }
                });
            }
            if row(ui, '\u{E74D}', "Recycle Bin", on_bin).clicked() {
                acts.push(Act::Bin);
            }
            head(ui, "DRIVES");
            for d in &self.drives {
                let letter = d.root.display().to_string();
                let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 42.0), Sense::click());
                let on = is(&d.root);
                let fill = if on { SELECT_SOFT } else if resp.hovered() { CARD } else { Color32::TRANSPARENT };
                ui.painter().rect_filled(r, 6, fill);
                let p = ui.painter();
                p.text(r.left_center() + vec2(19.0, 0.0), Align2::CENTER_CENTER, drive_icon(d.kind), FontId::new(15.0, icon_family()), ACCENT);
                let line = Rect::from_min_size(r.min + vec2(37.0, 5.0), vec2(r.width() - 45.0, 18.0));
                text_in(p, line, &format!("{} ({})", d.label, letter.trim_end_matches('\\')), &FontId::proportional(13.0), TEXT, Align::Min);
                if d.total > 0 {
                    usage_bar(ui, Rect::from_min_size(r.min + vec2(37.0, 29.0), vec2(r.width() - 47.0, 5.0)), 1.0 - d.free as f32 / d.total as f32);
                }
                open_on_click(&resp, &d.root, acts);
                drop_target(ui, &resp, &d.root, acts);
                resp.on_hover_text(format!("{} free of {}", win::format_size(d.free), win::format_size(d.total)));
            }
        });
        // The PC at a glance, always there.
        ui.add_space(4.0);
        let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 154.0), Sense::click());
        ui.painter().rect(r, 8, if on_tasks { SELECT_SOFT } else if resp.hovered() { CARD_HOVER } else { CARD }, Stroke::new(1.0, LINE), StrokeKind::Inside);
        ui.painter().text(r.min + vec2(19.0, 18.0), Align2::CENTER_CENTER, '\u{E9D9}', FontId::new(15.0, icon_family()), ACCENT);
        ui.painter().text(r.min + vec2(37.0, 18.0), Align2::LEFT_CENTER, "Task Manager", FontId::new(13.5, bold_family()), TEXT);
        self.tasks.glance(ui, Rect::from_min_max(r.min + vec2(10.0, 34.0), r.max - vec2(10.0, 8.0)));
        resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, "Task Manager"));
        if resp.on_hover_text("Ctrl+Shift+M").clicked() {
            acts.push(Act::Tasks);
        }
        ui.add_space(2.0);
        if row(ui, '\u{E9E9}', "Control Panel", on_control).on_hover_text("Ctrl+Shift+P").clicked() {
            acts.push(Act::Control);
        }
        if row(ui, '\u{E713}', "Noctis settings", on_settings).clicked() {
            acts.push(Act::Settings);
        }
    }

    fn toolbar(&mut self, ui: &mut Ui, acts: &mut Vec<Act>) {
        let s = self.settings.clone();
        let focus = std::mem::take(&mut self.focus_search);
        let split = matches!(&self.tabs[self.active].kind, Kind::Folder { panes, .. } if panes.len() > 1);
        let mut do_split = false;
        let mut changed = s.clone();
        let Some(p) = self.pane() else { return };
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 3.0;
            if icon_button(ui, '\u{E72B}', "Back (Alt+Left)", !p.back.is_empty()) {
                p.go_back(&s);
            }
            if icon_button(ui, '\u{E72A}', "Forward (Alt+Right)", !p.forward.is_empty()) {
                p.go_forward(&s);
            }
            if icon_button(ui, '\u{E74A}', "Up (Alt+Up)", p.loc != Loc::Home) {
                p.go_up(&s);
            }
            if icon_button(ui, '\u{E72C}', "Refresh (F5)", true) {
                acts.push(Act::Refresh);
            }
            let search_w = (ui.available_width() * 0.3).clamp(130.0, 300.0);
            path_bar(ui, p, ui.available_width() - search_w - 6.0, acts);
            let hint = match &p.loc {
                Loc::Home => "Search this PC".to_owned(),
                l => format!("Search {}", l.title()),
            };
            let r = ui.add_sized(
                vec2(search_w, 30.0),
                TextEdit::singleline(&mut p.search).hint_text(hint).prefix(icon('\u{E721}', 13.0).color(MUTED))
                    .margin(Margin::symmetric(8, 6)),
            );
            if focus {
                r.request_focus();
            }
            if r.changed() {
                p.search_changed();
            }
            if r.has_focus() && ui.input(|i| i.key_pressed(Key::Escape)) || r.lost_focus() && ui.input(|i| i.key_pressed(Key::Escape)) {
                p.search.clear();
                p.reload(&s);
            }
        });
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 3.0;
            let (dir, any, one) = (p.loc.dir().is_some(), !p.selected.is_empty(), p.selected.len() == 1);
            for (ic, tip, ok, act) in [
                ('\u{E8F4}', "New folder (Ctrl+Shift+N)", dir, Act::NewFolder),
                ('\u{E8C6}', "Cut (Ctrl+X)", any, Act::Cut),
                ('\u{E8C8}', "Copy (Ctrl+C)", any, Act::Copy),
                ('\u{E77F}', "Paste (Ctrl+V)", dir, Act::Paste),
                ('\u{E8AC}', "Rename (F2)", one, Act::Rename),
                ('\u{E74D}', "Delete (Del)", any, Act::Recycle),
                ('\u{E7B8}', "Compress to ZIP", any, Act::Compress),
            ] {
                if icon_button(ui, ic, tip, ok) {
                    acts.push(act);
                }
            }
            if let Some(d) = p.loc.dir()
                && icon_button(ui, '\u{E756}', "Open in Terminal", true)
            {
                acts.push(Act::Terminal(d.to_owned()));
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if icon_toggle(ui, '\u{E8A0}', "Preview (Ctrl+P)", true, s.preview) {
                    changed.preview = !s.preview;
                }
                if icon_toggle(ui, '\u{E89F}', "Two panes (F6)", true, split) {
                    do_split = true;
                }
                if icon_toggle(ui, '\u{ED1A}', "Hidden items (Ctrl+H)", true, s.show_hidden) {
                    changed.show_hidden = !s.show_hidden;
                }
                ui.add_space(8.0);
                if icon_toggle(ui, '\u{E8A9}', "Icons", true, s.view == View::Grid) {
                    changed.view = View::Grid;
                }
                if icon_toggle(ui, '\u{E8FD}', "Details", true, s.view == View::Details) {
                    changed.view = View::Details;
                }
                if s.view == View::Grid {
                    ui.spacing_mut().slider_width = 90.0;
                    ui.add(Slider::new(&mut changed.tile, 84.0..=260.0).show_value(false)).on_hover_text("Icon size");
                }
            });
        });
        if do_split {
            self.split(ui.ctx());
        }
        self.set(changed);
    }

    /// Takes new settings over and applies what needs a new listing.
    fn set(&mut self, new: Settings) {
        let reload = new.show_hidden != self.settings.show_hidden;
        self.settings = new;
        if reload {
            self.reload_all();
        }
    }

    fn status(&mut self, ui: &mut Ui) {
        let running = self.running;
        let elevated = self.elevated;
        let drives = self.drives.clone();
        ui.horizontal(|ui| {
            if let Some(p) = self.pane()
                && (p.loc != Loc::Home || !p.search.is_empty())
            {
                let n = p.items.len();
                ui.weak(format!("{n} item{}", if n == 1 { "" } else { "s" }));
                if p.searching {
                    ui.spinner();
                    ui.weak("searching");
                }
                if !p.selected.is_empty() {
                    let b = p.chosen().bytes;
                    let size = if b > 0 { format!("  ·  {}", win::format_size(b)) } else { String::new() };
                    ui.label(format!("{} selected{size}", p.selected.len()));
                }
                if let Some(d) = p.loc.dir().and_then(|d| drives.iter().find(|v| d.starts_with(&v.root))) {
                    ui.weak(format!("·  {} free", win::format_size(d.free)));
                }
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if elevated {
                    ui.label(RichText::new("Administrator").color(WARN).small());
                }
                if running > 0 {
                    ui.weak(format!("{running} running"));
                    ui.spinner();
                }
            });
        });
    }

    fn folder_tab(&mut self, ui: &mut Ui, acts: &mut Vec<Act>) {
        let look = Look { settings: &self.settings, cut: &self.cut, drives: &self.drives, places: &self.places };
        let Kind::Folder { panes, active } = &mut self.tabs[self.active].kind else { return };
        if self.settings.preview && ui.available_width() > 620.0 && (panes[*active].loc != Loc::Home || !panes[*active].search.is_empty()) {
            Panel::right("preview").default_size(270.0).size_range(200.0..=520.0)
                .frame(Frame::new().fill(BG).inner_margin(10)).show(ui, |ui| {
                    self.preview.ui(ui, &panes[*active], &look, &mut self.icons, &mut self.types);
                });
        }
        let n = panes.len();
        let area = ui.available_rect_before_wrap();
        let w = (area.width() - (n - 1) as f32 * 8.0) / n as f32;
        for (i, p) in panes.iter_mut().enumerate() {
            let r = Rect::from_min_size(pos2(area.left() + i as f32 * (w + 8.0), area.top()), vec2(w, area.height()));
            if n > 1 {
                if ui.input(|x| x.pointer.any_pressed() && x.pointer.interact_pos().is_some_and(|q| r.contains(q))) && !Popup::is_any_open(ui.ctx()) {
                    *active = i;
                }
                let c = if *active == i { ACCENT_DEEP } else { LINE };
                ui.painter().rect_stroke(r, 6, Stroke::new(1.0, c), StrokeKind::Inside);
            }
            let inner = if n > 1 { r.shrink(4.0) } else { r };
            p.area = r;
            let mut child = ui.new_child(UiBuilder::new().id_salt(("pane", i)).max_rect(inner));
            child.set_clip_rect(inner.intersect(ui.clip_rect()));
            if n > 1 {
                child.label(bold(p.loc.title()).size(12.5).color(if *active == i { TEXT } else { MUTED }));
            }
            let mut mine = vec![];
            p.ui(&mut child, &look, &mut self.icons, &mut self.types, &mut mine);
            // A click in the other pane also ends a rename here; that must not
            // make this the active one again.
            if mine.iter().any(|a| !matches!(a, Act::Run(_))) {
                *active = i;
            }
            acts.extend(mine);
        }
        ui.allocate_rect(area, Sense::hover());
    }

    fn settings_page(&mut self, ui: &mut Ui) {
        let mut s = self.settings.clone();
        let exe = std::env::current_exe().unwrap_or_default();
        let mut result = Ok(());
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            Frame::new().inner_margin(Margin::symmetric(20, 14)).show(ui, |ui| {
                ui.set_max_width(640.0);
                ui.heading("Settings");
                let group = |ui: &mut Ui, t: &str, f: &mut dyn FnMut(&mut Ui)| {
                    ui.add_space(12.0);
                    ui.label(bold(t).size(15.0));
                    ui.add_space(3.0);
                    Frame::new().fill(PANEL).stroke(Stroke::new(1.0, LINE)).corner_radius(8).inner_margin(14).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        f(ui);
                    });
                };
                group(ui, "Default file manager", &mut |ui| {
                    let mut on = self.is_default;
                    if ui.checkbox(&mut on, "Open folders in Noctis instead of File Explorer").changed() {
                        let roots = Default::default();
                        let r = if on { integration::set_default(&roots, &exe) } else { integration::restore(&roots) };
                        self.is_default = integration::is_default(&roots);
                        result = r.map_err(|e| e.to_string());
                    }
                    ui.weak("For your Windows account only. What was set before is saved and put back when you turn this off. The taskbar, the desktop and Open/Save windows stay with Windows.");
                    ui.add_space(6.0);
                    let mut on = self.hotkey;
                    if ui.checkbox(&mut on, "Win+E opens Noctis, also where Windows ignores the setting above").changed() {
                        let r = integration::set_hotkey(on.then_some(exe.as_path()));
                        if on && r.is_ok() {
                            let _ = std::process::Command::new(&exe).arg("--hotkey").spawn();
                        } else if !on {
                            integration::stop_hotkey_helper();
                        }
                        self.hotkey = integration::hotkey_enabled();
                        result = r.map_err(|e| e.to_string());
                    }
                    ui.weak("A small helper that starts when you sign in and watches for Win+E only.");
                });
                group(ui, "Browsing", &mut |ui| {
                    ui.checkbox(&mut s.show_hidden, "Show hidden files and folders");
                    ui.checkbox(&mut s.show_extensions, "Show file name extensions");
                    ui.checkbox(&mut s.preview, "Show the preview panel");
                    ui.checkbox(&mut s.reopen_tabs, "Reopen my tabs when Noctis starts");
                    ui.checkbox(&mut s.confirm_recycle, "Ask before moving things to the Recycle Bin");
                });
                group(ui, "Keyboard", &mut |ui| {
                    Grid::new("keys").num_columns(4).spacing(vec2(18.0, 5.0)).show(ui, |ui| {
                        for r in [
                            ["Ctrl+T / Ctrl+W", "New / close tab", "Ctrl+F", "Search"],
                            ["Ctrl+L", "Edit the path", "F6", "Two panes"],
                            ["Ctrl+Shift+N", "New folder", "Ctrl+P", "Preview"],
                            ["F2", "Rename", "Ctrl+H", "Hidden items"],
                            ["Ctrl+Z", "Undo", "Ctrl+Shift+M", "Task Manager"],
                            ["Shift+Del", "Delete for good", "Ctrl+Shift+P", "Control Panel"],
                            ["Alt+arrows", "Back, forward, up", "", ""],
                        ] {
                            for (i, t) in r.iter().enumerate() {
                                if i % 2 == 0 { ui.label(RichText::new(*t).color(ACCENT)); } else { ui.label(*t); }
                            }
                            ui.end_row();
                        }
                    });
                });
                group(ui, "About", &mut |ui| {
                    ui.label(bold(format!("{APP_NAME} {VERSION}")));
                    ui.weak("A file manager and task manager in one, written in Rust. No telemetry; it never goes online.");
                    ui.weak(exe.display().to_string());
                });
            });
        });
        self.set(s);
        if let Err(e) = result {
            self.toast(e, true);
        }
    }

    fn overlays(&mut self, ctx: &Context) {
        if let Some(op) = self.confirm.clone() {
            let (v, forever) = match &op {
                Op::Delete(v) => (v, true),
                Op::Recycle(v) => (v, false),
                _ => return,
            };
            let what = if let [one] = &v[..] { format!("\"{}\"", name_of(one)) } else { format!("these {} items", v.len()) };
            let why = if forever && !v.iter().all(|p| fileops::recycles(p)) {
                "\n\nThe Recycle Bin is off or not available for this drive, so Windows deletes files right away."
            } else {
                ""
            };
            let mut answer = None;
            let r = Modal::new(Id::unique("confirm")).show(ctx, |ui| {
                ui.set_width(380.0);
                ui.label(bold(if forever { "Delete permanently?" } else { "Move to the Recycle Bin?" }).size(17.0));
                ui.add_space(4.0);
                ui.label(if forever { format!("{what} will be deleted for good. This can't be undone.{why}") } else { format!("{what} will move to the Recycle Bin.") });
                ui.add_space(12.0);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let b = Button::new(RichText::new("Delete").color(Color32::WHITE)).fill(if forever { Color32::from_rgb(150, 32, 48) } else { ACCENT_DEEP });
                    if ui.add(b).clicked() {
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
                self.confirm = None;
            }
            if answer == Some(true) {
                match self.confirm_undo.take() {
                    Some(what) => self.run_then(ctx, op.clone(), After { is_undo: true, undoing: Some((what, op)), cut: None }),
                    None => self.run_op(ctx, op),
                }
            } else if self.confirm.is_none()
                && let (Some(what), Op::Delete(v)) = (self.confirm_undo.take(), op)
            {
                self.can_undo(what, Some(Op::Recycle(v)));
            }
        }
        // What is being dragged, beside the pointer.
        if let (Some(d), Some(at)) = (DragAndDrop::payload::<Dragged>(ctx), ctx.pointer_latest_pos()) {
            let label = if let [one] = &d.0[..] { name_of(one) } else { format!("{} items", d.0.len()) };
            let m = ctx.input(|i| i.modifiers);
            let how = if m.command { "Copy  " } else if m.shift { "Move  " } else { "" };
            Area::new(Id::unique("drag")).order(Order::Tooltip).interactable(false).fixed_pos(at + vec2(14.0, 10.0)).show(ctx, |ui| {
                Frame::popup(ui.style()).show(ui, |ui| ui.label(format!("{how}{label}")));
            });
            // Out of the window: Windows takes over, so other programs get the files.
            if !ctx.content_rect().contains(at) {
                self.drag_out = Some(d.0.clone());
                DragAndDrop::clear_payload(ctx);
            }
        }
        let now = Instant::now();
        self.toasts.retain(|t| t.until > now);
        let mut gone = None;
        for (i, t) in self.toasts.iter().enumerate() {
            Area::new(Id::unique(("toast", i))).order(Order::Foreground).anchor(Align2::RIGHT_BOTTOM, vec2(-18.0, -44.0 - i as f32 * 48.0)).show(ctx, |ui| {
                let c = if t.bad { BAD } else { ACCENT };
                Frame::new().fill(CARD).stroke(Stroke::new(1.0, c)).corner_radius(8).inner_margin(Margin::symmetric(14, 9)).show(ui, |ui| {
                    ui.set_max_width(420.0);
                    if ui.add(Label::new(&t.text).wrap().sense(Sense::click())).clicked() {
                        gone = Some(i);
                    }
                });
            });
            ctx.request_repaint_after(t.until - now);
        }
        if let Some(i) = gone {
            self.toasts.remove(i);
        }
    }

    fn remember(&mut self, ctx: &Context) {
        self.settings.tabs = self.tabs.iter().filter_map(|t| match &t.kind {
            Kind::Folder { panes, .. } => Some(panes[0].loc.dir().map(Path::to_owned)),
            _ => None,
        }).collect();
        if let Some(r) = ctx.input(|i| i.viewport().inner_rect)
            && !ctx.input(|i| i.viewport().maximized.unwrap_or(false) || i.viewport().minimized.unwrap_or(false))
        {
            self.settings.window = Some([r.width(), r.height()]);
        }
        if self.settings != self.saved && !ctx.input(|i| i.pointer.any_down()) {
            // A failure is not worth a message each time; the next change tries again.
            let _ = settings::save(&self.settings);
            self.saved = self.settings.clone();
        }
    }
}

/// Exactly this combination, and only when it goes down: Alt+F4 is not F4, and a
/// held Ctrl+V pastes once.
pub fn pressed(ctx: &Context, m: Modifiers, k: Key) -> bool {
    ctx.input_mut(|i| {
        let mut hit = false;
        i.events.retain(|e| match e {
            Event::Key { key, pressed: true, repeat, modifiers, .. } if *key == k && modifiers.matches_exact(m) => {
                hit |= !repeat;
                false
            }
            _ => true,
        });
        hit
    })
}

fn path_bar(ui: &mut Ui, p: &mut Pane, w: f32, acts: &mut Vec<Act>) {
    let (r, _) = ui.allocate_exact_size(vec2(w, 30.0), Sense::hover());
    if let Some((text, begun)) = &mut p.path_edit {
        let id = Id::unique("path-edit");
        let out = ui.place(r, TextEdit::singleline(text).id(id).margin(Margin::symmetric(8, 6)));
        if !*begun {
            *begun = true;
            out.request_focus();
            let mut st = TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
            st.cursor.set_char_range(Some(text::CCursorRange::two(text::CCursor::new(0), text::CCursor::new(text.chars().count()))));
            st.store(ui.ctx(), id);
        } else if out.lost_focus() {
            let (text, _) = p.path_edit.take().unwrap();
            if ui.input(|i| i.key_pressed(Key::Enter)) && !text.trim().is_empty() {
                p.go_typed(text);
            }
        }
        return;
    }
    let bg = ui.interact(r, Id::unique("path-bar"), Sense::click());
    ui.painter().rect(r, 6, FIELD, Stroke::new(1.0, if bg.hovered() { ACCENT_DEEP } else { LINE }), StrokeKind::Inside);
    let mut parts: Vec<(String, Loc)> = vec![("Home".into(), Loc::Home)];
    if let Some(d) = p.loc.dir() {
        let up: Vec<&Path> = d.ancestors().collect();
        parts.extend(up.iter().rev().filter(|a| !a.as_os_str().is_empty()).map(|a| {
            (name_of(a).trim_end_matches('\\').to_owned(), Loc::Dir(a.to_path_buf()))
        }));
    }
    let font = FontId::proportional(13.0);
    let size = |t: &str| ui.painter().layout_no_wrap(t.to_owned(), font.clone(), TEXT).size().x;
    let widths: Vec<f32> = parts.iter().map(|x| size(&x.0).min(200.0) + 14.0).collect();
    // The end of the path matters most: leave out from the start.
    let mut from = 0;
    while from + 1 < parts.len() && widths[from..].iter().sum::<f32>() + (parts.len() - from) as f32 * 12.0 > w - 40.0 {
        from += 1;
    }
    let mut x = r.left() + 6.0;
    for (i, (name, loc)) in parts.iter().enumerate().skip(from) {
        if i > from || from > 0 {
            ui.painter().text(pos2(x + 5.0, r.center().y), Align2::CENTER_CENTER, '\u{E76C}', FontId::new(8.0, icon_family()), MUTED);
            x += 12.0;
        }
        let b = Rect::from_min_size(pos2(x, r.top() + 4.0), vec2(widths[i], 22.0));
        let resp = ui.interact(b, Id::unique(("crumb", i)), Sense::click());
        if resp.hovered() {
            ui.painter().rect_filled(b, 4, CARD_HOVER);
        }
        let last = i + 1 == parts.len();
        text_in(&ui.painter_at(b), b.shrink2(vec2(7.0, 0.0)), name, &font, if last { TEXT } else { MUTED }, Align::Min);
        if let Some(d) = loc.dir() {
            open_on_click(&resp, d, acts);
            drop_target(ui, &resp, d, acts);
        } else if resp.clicked() {
            acts.push(Act::Go(Loc::Home));
        }
        x += widths[i];
    }
    if bg.clicked() {
        p.path_edit = Some((p.loc.dir().map(|d| d.display().to_string()).unwrap_or_default(), false));
    }
    bg.on_hover_cursor(CursorIcon::Text);
}

impl eframe::App for App {
    fn raw_input_hook(&mut self, ctx: &Context, raw: &mut RawInput) {
        if std::mem::take(&mut self.release_pointer) {
            // Windows swallowed the button release at the end of a drag out.
            raw.events.push(Event::PointerButton {
                pos: ctx.pointer_latest_pos().unwrap_or_default(),
                button: PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            });
        }
        // Ctrl+C/X/V mean text in a text box and files everywhere else.
        if ctx.text_edit_focused() {
            for e in &mut raw.events {
                if let Event::Key { key, pressed: true, modifiers: m, .. } = e
                    && m.command && !m.shift && !m.alt
                {
                    match key {
                        Key::C => *e = Event::Copy,
                        Key::X => *e = Event::Cut,
                        Key::V => *e = Event::Paste(fileops::clipboard_text().unwrap_or_default().replace(['\r', '\n'], "")),
                        _ => {}
                    }
                }
            }
        }
    }

    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.icons.update(&ctx);
        self.receive(&ctx);
        let mut acts = vec![];
        self.shortcuts(&ctx, &mut acts);
        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_owned()).collect());
        if !dropped.is_empty() {
            // Another program holds the mouse and keyboard, so egui knows neither.
            let (at, m) = win::pointer_and_keys(ctx.pixels_per_point());
            let to = match &self.tabs[self.active].kind {
                Kind::Folder { panes, .. } => panes.iter().find(|p| p.area.contains(at)).and_then(|p| p.loc.dir()),
                _ => None,
            };
            match to {
                Some(d) => acts.push(Act::Run(drop_op(dropped, d, m))),
                None => self.toast("Drop files onto an open folder", false),
            }
        }
        let bar = |m: Margin| Frame::new().fill(PANEL).inner_margin(m);
        Panel::left("side").default_size(214.0).size_range(170.0..=360.0).frame(bar(Margin::same(8))).show(ui, |ui| self.sidebar(ui, &mut acts));
        Panel::top("tabs").frame(bar(Margin { left: 8, right: 8, top: 4, bottom: 4 })).show(ui, |ui| self.tab_bar(ui, &mut acts));
        match self.tabs[self.active].kind {
            Kind::Folder { .. } => {
                Panel::top("tools").frame(Frame::new().fill(BG).inner_margin(Margin::symmetric(8, 6))).show(ui, |ui| self.toolbar(ui, &mut acts));
                Panel::bottom("status").frame(bar(Margin::symmetric(12, 3))).show(ui, |ui| self.status(ui));
                CentralPanel::default().frame(Frame::new().fill(BG).inner_margin(Margin::symmetric(8, 4))).show(ui, |ui| self.folder_tab(ui, &mut acts));
            }
            Kind::Tasks => {
                let elevated = self.elevated;
                CentralPanel::default().frame(Frame::new().fill(BG).inner_margin(Margin::symmetric(14, 8))).show(ui, |ui| self.tasks.ui(ui, elevated, &mut acts));
            }
            Kind::Control => {
                let focus = std::mem::take(&mut self.focus_search);
                let (control, icons) = (&mut self.control, &mut self.icons);
                CentralPanel::default().frame(Frame::new().fill(BG).inner_margin(Margin::symmetric(14, 8))).show(ui, |ui| control.ui(ui, icons, focus, &mut acts));
            }
            Kind::Bin => {
                let focus = std::mem::take(&mut self.focus_search);
                let (bin, icons) = (&mut self.bin, &mut self.icons);
                CentralPanel::default().frame(Frame::new().fill(BG).inner_margin(Margin::symmetric(14, 8))).show(ui, |ui| bin.ui(ui, icons, focus));
            }
            Kind::Settings => {
                CentralPanel::default().frame(Frame::new().fill(BG)).show(ui, |ui| self.settings_page(ui));
            }
        }
        let on_tasks = matches!(self.tabs[self.active].kind, Kind::Tasks);
        self.tasks.set_open(on_tasks);
        let on_control = matches!(self.tabs[self.active].kind, Kind::Control);
        self.control.set_open(on_control);
        for t in self.bin.messages() {
            // Ctrl+Z must not take back something older instead.
            if !t.1 {
                self.can_undo("Recycle Bin", None);
            }
            self.toast(t.0, t.1);
        }
        for t in self.control.messages() {
            self.toast(t.0, t.1);
        }
        for t in self.tasks.messages() {
            self.toast(t.0, t.1);
        }
        self.do_all(&ctx, acts);
        self.overlays(&ctx);
        self.remember(&ctx);
        if let Some(v) = self.drag_out.take() {
            fileops::drag_out(&v);
            self.release_pointer = true;
            ctx.request_repaint();
        }
    }

    fn clear_color(&self, _: &Visuals) -> [f32; 4] {
        BG.to_normalized_gamma_f32()
    }
    fn on_exit(&mut self, _: Option<&eframe::glow::Context>) {
        self.control.finish();
        let _ = settings::save(&self.settings);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortcuts_are_exact_and_do_not_repeat() {
        let ctx = Context::default();
        let try_with = |modifiers, repeat, m, k| {
            // The second time without a release in between, egui calls it a repeat.
            let event = |pressed| Event::Key { key: k, physical_key: None, pressed, repeat: false, modifiers };
            let mut hit = false;
            for events in if repeat { vec![vec![event(true)], vec![event(true)]] } else { vec![vec![event(true)]] } {
                ctx.run_ui(RawInput { events, ..Default::default() }, |ui| hit = pressed(ui.ctx(), m, k))
                    .textures_delta.clear();
            }
            ctx.run_ui(RawInput { events: vec![event(false)], ..Default::default() }, |_| ()).textures_delta.clear();
            hit
        };
        let ctrl = Modifiers { ctrl: true, command: true, ..Default::default() };
        assert!(try_with(ctrl, false, Modifiers::COMMAND, Key::V));
        assert!(!try_with(ctrl, true, Modifiers::COMMAND, Key::V));
        assert!(!try_with(ctrl | Modifiers::SHIFT, false, Modifiers::COMMAND, Key::C));
        assert!(!try_with(Modifiers::ALT, false, Modifiers::NONE, Key::F4));
        assert!(!try_with(Modifiers::ALT, false, Modifiers::NONE, Key::Delete));
        assert!(try_with(Modifiers::NONE, false, Modifiers::NONE, Key::Delete));
    }
}
