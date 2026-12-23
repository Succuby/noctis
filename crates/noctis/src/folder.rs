//! One folder pane: what it shows, its selection, and how it is drawn.

use crate::fileops::{self, Op, same_path};
use crate::icons::Icons;
use crate::listing::{self, Entry, Query, SortBy};
use crate::settings::{Settings, View};
use crate::target::{self, Target};
use crate::win::{self, Watcher};
use eframe::egui::*;
use noctis_shell::theme::*;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, mpsc};

#[derive(Clone, Debug, PartialEq)]
pub enum Loc {
    Home,
    Dir(PathBuf),
}
impl Loc {
    pub fn title(&self) -> String {
        match self {
            Loc::Home => "Home".into(),
            Loc::Dir(p) => name_of(p),
        }
    }
    pub fn dir(&self) -> Option<&Path> {
        match self {
            Loc::Home => None,
            Loc::Dir(p) => Some(p),
        }
    }
}
pub fn name_of(p: &Path) -> String {
    p.file_name().map_or_else(|| p.display().to_string(), |n| n.to_string_lossy().into_owned())
}

/// What the interface asks the app to do, after the frame is drawn.
#[derive(Clone, Debug)]
pub enum Act {
    Go(Loc),
    Tab(Loc),
    OtherPane(Loc),
    OpenFile(PathBuf),
    OpenWith(PathBuf),
    Admin(PathBuf),
    Copy,
    Cut,
    Paste,
    Recycle,
    Delete,
    Rename,
    NewFolder,
    NewFile,
    CopyPath,
    Compress,
    Extract(PathBuf),
    Properties(PathBuf),
    Terminal(PathBuf),
    Pin(PathBuf),
    Unpin(PathBuf),
    WindowsMenu(Vec<PathBuf>),
    Refresh,
    Run(Op),
    Tasks,
    /// One page of the task manager.
    TaskPage(crate::tasks::Page),
    Control,
    Bin,
    Settings,
    /// Use a picture as the desktop background.
    Wallpaper(PathBuf),
    Search,
    /// Open its folder and select it.
    Reveal(PathBuf),
    /// A place only File Explorer can show.
    Explorer(String),
}

/// Files being dragged inside the window.
pub struct Dragged(pub Vec<PathBuf>);

/// A value that counts its changes, so that what is worked out from it (the
/// selection in a folder of 100,000 files) isn't worked out again every frame.
#[derive(Default)]
pub struct Tracked<T> {
    value: T,
    version: u64,
}
impl<T> std::ops::Deref for Tracked<T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.value
    }
}
impl<T> std::ops::DerefMut for Tracked<T> {
    fn deref_mut(&mut self) -> &mut T {
        self.version += 1;
        &mut self.value
    }
}

/// The selection, in the order shown.
#[derive(Default)]
pub struct Selection {
    pub at: Vec<usize>,
    pub bytes: u64,
    pub folders: bool,
}

enum Msg {
    /// What a typed path turned out to be.
    Typed(u64, Target),
    Listed(u64, Result<Vec<Entry>, String>),
    Hits(u64, Vec<Entry>),
    SearchDone(u64),
}

pub struct Pane {
    pub loc: Loc,
    pub back: Vec<Loc>,
    pub forward: Vec<Loc>,
    pub items: Tracked<Vec<Entry>>,
    pub selected: Tracked<HashSet<PathBuf>>,
    chosen: RefCell<((u64, u64), Rc<Selection>)>,
    /// Where it was last drawn, for files dropped from other programs.
    pub area: Rect,
    rename_drawn: bool,
    typed_target: Option<Target>,
    pub cursor: usize,
    anchor: usize,
    pub error: Option<String>,
    pub loading: bool,
    pub search: String,
    pub searching: bool,
    search_at: Option<f64>,
    pub rename: Option<(PathBuf, String, bool)>,
    pub path_edit: Option<(String, bool)>,
    pub select_next: Vec<PathBuf>,
    pub sort: SortBy,
    pub descending: bool,
    scroll_to: bool,
    typed: (String, f64),
    /// Items per row in the last frame (1 in details).
    per_row: usize,
    page: usize,
    marquee: Option<Pos2>,
    generation: Arc<AtomicU64>,
    stop: Arc<AtomicBool>,
    tx: mpsc::Sender<Msg>,
    rx: mpsc::Receiver<Msg>,
    dirty: Arc<AtomicBool>,
    _watch: Option<Watcher>,
    ctx: Context,
    id: u64,
}

static NEXT: AtomicU64 = AtomicU64::new(1);

impl Pane {
    pub fn new(ctx: &Context, loc: Loc, s: &Settings) -> Self {
        let (tx, rx) = mpsc::channel();
        let mut p = Self {
            loc: Loc::Home,
            back: vec![],
            forward: vec![],
            items: Default::default(),
            selected: Default::default(),
            chosen: RefCell::new(((u64::MAX, 0), Default::default())),
            area: Rect::NOTHING,
            rename_drawn: false,
            typed_target: None,
            cursor: 0,
            anchor: 0,
            error: None,
            loading: false,
            search: String::new(),
            searching: false,
            search_at: None,
            rename: None,
            path_edit: None,
            select_next: vec![],
            sort: s.sort,
            descending: s.descending,
            scroll_to: false,
            typed: Default::default(),
            per_row: 1,
            page: 10,
            marquee: None,
            generation: Default::default(),
            stop: Default::default(),
            tx,
            rx,
            dirty: Default::default(),
            _watch: None,
            ctx: ctx.clone(),
            id: NEXT.fetch_add(1, Relaxed),
        };
        p.show(loc, s);
        p
    }

    pub fn go(&mut self, loc: Loc, s: &Settings) {
        if loc != self.loc {
            self.back.push(self.loc.clone());
            self.forward.clear();
        }
        self.show(loc, s);
    }
    pub fn go_back(&mut self, s: &Settings) {
        if let Some(l) = self.back.pop() {
            self.forward.push(self.loc.clone());
            self.leave_to(l, s);
        }
    }
    pub fn go_forward(&mut self, s: &Settings) {
        if let Some(l) = self.forward.pop() {
            self.back.push(self.loc.clone());
            self.leave_to(l, s);
        }
    }
    /// Coming back out of a folder selects it.
    fn leave_to(&mut self, to: Loc, s: &Settings) {
        let from = self.loc.dir().map(Path::to_owned);
        self.show(to, s);
        self.select_next.extend(from);
    }
    pub fn go_up(&mut self, s: &Settings) {
        let Some(d) = self.loc.dir() else { return };
        let (from, up) = (d.to_owned(), d.parent().map(Path::to_owned));
        self.go(up.map_or(Loc::Home, Loc::Dir), s);
        self.select_next = vec![from];
    }

    fn show(&mut self, loc: Loc, s: &Settings) {
        self.loc = loc;
        self.items.clear();
        self.selected.clear();
        self.select_next.clear();
        (self.cursor, self.anchor) = (0, 0);
        self.search.clear();
        self.search_at = None;
        self.rename = None;
        self.path_edit = None;
        self.scroll_to = true;
        let (dirty, ctx) = (self.dirty.clone(), self.ctx.clone());
        self._watch = self.loc.dir().and_then(|d| {
            Watcher::new(d, move || {
                dirty.store(true, Relaxed);
                ctx.request_repaint();
            })
        });
        self.reload(s);
    }

    pub fn reload(&mut self, s: &Settings) {
        // Whatever is still running answers for an older generation.
        self.stop.store(true, Relaxed);
        self.stop = Default::default();
        let generation = self.generation.fetch_add(1, Relaxed) + 1;
        self.searching = false;
        self.error = None;
        self.dirty.store(false, Relaxed);
        let q = Query::parse(&self.search);
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        if !q.is_empty() {
            self.items.clear();
            self.searching = true;
            let (stop, hidden) = (self.stop.clone(), s.show_hidden);
            let root = self.loc.dir().map(Path::to_owned);
            std::thread::spawn(move || {
                let roots = match root {
                    Some(r) => vec![r],
                    None => win::drives()
                        .into_iter()
                        .filter(|d| d.kind == win::DriveKind::Fixed)
                        .map(|d| d.root)
                        .collect(),
                };
                for r in roots {
                    listing::search(&r, &q, hidden, &stop, |v| {
                        let _ = tx.send(Msg::Hits(generation, v));
                        ctx.request_repaint();
                    });
                }
                let _ = tx.send(Msg::SearchDone(generation));
                ctx.request_repaint();
            });
            return;
        }
        let Some(dir) = self.loc.dir().map(Path::to_owned) else {
            self.items.clear();
            self.loading = false;
            return;
        };
        self.loading = true;
        let (hidden, by, desc) = (s.show_hidden, self.sort, self.descending);
        std::thread::spawn(move || {
            let r = listing::read(&dir).map(|mut v| {
                v.retain(|e| hidden && !listing::is_protected(e) || !e.hidden());
                listing::sort(&mut v, by, desc);
                v
            });
            let _ = tx.send(Msg::Listed(generation, r));
            ctx.request_repaint();
        });
    }

    fn receive(&mut self, s: &Settings) {
        let now = self.generation.load(Relaxed);
        let mut hits = false;
        while let Ok(m) = self.rx.try_recv() {
            match m {
                Msg::Listed(g, r) if g == now => {
                    self.loading = false;
                    let at = self.items.get(self.cursor).map(|e| e.path.clone());
                    match r {
                        Ok(v) => *self.items = v,
                        Err(e) => {
                            self.items.clear();
                            self.error = Some(e);
                        }
                    }
                    self.keep_selection(at);
                }
                Msg::Hits(g, v) if g == now => {
                    self.items.extend(v);
                    hits = true;
                }
                Msg::Typed(g, t) if g == now => self.typed_target = Some(t),
                Msg::SearchDone(g) if g == now => self.searching = false,
                _ => {}
            }
        }
        if hits {
            let at = self.items.get(self.cursor).map(|e| e.path.clone());
            listing::sort(&mut self.items, self.sort, self.descending);
            self.keep_selection(at.filter(|_| !self.selected.is_empty()));
        }
        // A search shows a moment in time; only plain folders follow changes.
        if self.dirty.swap(false, Relaxed) && self.search.is_empty() && !self.loading {
            self.reload(s);
        }
        let time = self.ctx.input(|i| i.time);
        if let Some(at) = self.search_at {
            if time >= at {
                self.search_at = None;
                self.selected.clear();
                self.cursor = 0;
                self.reload(s);
            } else {
                self.ctx.request_repaint_after_secs((at - time) as f32);
            }
        }
    }

    fn keep_selection(&mut self, at: Option<PathBuf>) {
        let want = std::mem::take(&mut self.select_next);
        let index: HashMap<&Path, usize> =
            self.items.iter().enumerate().map(|(i, e)| (e.path.as_path(), i)).collect();
        if !want.is_empty() {
            let found: Vec<usize> = want
                .iter()
                .filter_map(|w| {
                    index.get(w.as_path()).copied().or_else(|| {
                        self.items.iter().position(|e| same_path(&e.path, w))
                    })
                })
                .collect();
            if let Some(first) = found.first() {
                *self.selected = found.iter().map(|i| self.items[*i].path.clone()).collect();
                (self.cursor, self.anchor) = (*first, *first);
                self.scroll_to = true;
                return;
            }
        }
        self.selected.retain(|p| index.contains_key(p.as_path()));
        if let Some(i) = at.and_then(|p| index.get(p.as_path()).copied()) {
            (self.cursor, self.anchor) = (i, i);
        }
        self.cursor = self.cursor.min(self.items.len().saturating_sub(1));
        self.anchor = self.anchor.min(self.items.len().saturating_sub(1));
    }

    pub fn search_changed(&mut self) {
        self.search_at = Some(self.ctx.input(|i| i.time) + 0.2);
    }

    pub fn resort(&mut self, by: SortBy) {
        if self.sort == by {
            self.descending = !self.descending;
        } else {
            self.sort = by;
            // Newest and biggest first is what one looks for.
            self.descending = matches!(by, SortBy::Modified | SortBy::Size);
        }
        let at = self.items.get(self.cursor).map(|e| e.path.clone());
        listing::sort(&mut self.items, self.sort, self.descending);
        self.keep_selection(at);
    }

    /// Which items are selected; only worked out again after a change.
    pub fn chosen(&self) -> Rc<Selection> {
        let now = (self.items.version, self.selected.version);
        let mut c = self.chosen.borrow_mut();
        if c.0 != now {
            let mut s = Selection::default();
            if !self.selected.is_empty() {
                for (i, e) in self.items.iter().enumerate() {
                    if self.selected.contains(&e.path) {
                        s.at.push(i);
                        s.bytes += e.size;
                        s.folders |= e.is_dir;
                    }
                }
            }
            *c = (now, Rc::new(s));
        }
        c.1.clone()
    }
    /// Changes whenever the items or the selection do.
    pub fn version(&self) -> (u64, u64, u64) {
        (self.id, self.items.version, self.selected.version)
    }
    pub fn selection(&self) -> Vec<PathBuf> {
        self.selected_entries().map(|e| e.path.clone()).collect()
    }
    pub fn selected_entries(&self) -> impl Iterator<Item = &Entry> {
        let c = self.chosen();
        (0..c.at.len()).map(move |i| &self.items[c.at[i]])
    }
    pub fn select_all(&mut self) {
        *self.selected = self.items.iter().map(|e| e.path.clone()).collect();
    }

    fn click(&mut self, i: usize, m: Modifiers) {
        let Some(p) = self.items.get(i).map(|e| e.path.clone()) else { return };
        if m.shift {
            if !m.command {
                self.selected.clear();
            }
            let (a, b) = (self.anchor.min(i), self.anchor.max(i));
            self.selected.extend(self.items[a..=b].iter().map(|e| e.path.clone()));
        } else if m.command {
            if !self.selected.remove(&p) {
                self.selected.insert(p);
            }
            self.anchor = i;
        } else {
            *self.selected = HashSet::from([p]);
            self.anchor = i;
        }
        self.cursor = i;
    }

    pub fn start_rename(&mut self) {
        if self.selected.len() == 1
            && let Some(p) = self.selection().pop()
        {
            // It may have been scrolled away; the box has to be seen to be used.
            if let Some(&i) = self.chosen().at.first() {
                self.cursor = i;
                self.scroll_to = true;
            }
            self.rename = Some((p.clone(), name_of(&p), false));
        }
    }

    /// Goes where a typed path leads. Finding out can take long (a share that is
    /// gone), so not on this thread.
    pub fn go_typed(&self, text: String) {
        let (g, tx, ctx) = (self.generation.load(Relaxed), self.tx.clone(), self.ctx.clone());
        let base = self.loc.dir().map(Path::to_owned);
        std::thread::spawn(move || {
            let _ = tx.send(Msg::Typed(g, target::parse_in(&[text], base.as_deref())));
            ctx.request_repaint();
        });
    }
    fn arrive(&mut self, t: Target, s: &Settings, acts: &mut Vec<Act>) {
        match t {
            Target::Dir(d) => self.go(Loc::Dir(d), s),
            Target::Select(f) => {
                self.go(f.parent().map_or(Loc::Home, |d| Loc::Dir(d.to_owned())), s);
                self.select_next = vec![f];
            }
            Target::Home => self.go(Loc::Home, s),
            Target::Tasks => acts.push(Act::Tasks),
            Target::Control => acts.push(Act::Control),
            Target::Bin => acts.push(Act::Bin),
            Target::Explorer(x) => acts.push(Act::Explorer(x)),
            Target::Show => {}
        }
    }

    /// Arrow keys, Enter and typing a name. Only when nothing else has the keyboard.
    pub fn keyboard(&mut self, acts: &mut Vec<Act>) {
        let n = self.items.len();
        let (m, time) = self.ctx.input(|i| (i.modifiers, i.time));
        let ctx = self.ctx.clone();
        let hit = |k| ctx.input(|i| i.key_pressed(k));
        if n > 0 && !m.alt {
            let c = self.cursor;
            let r = self.per_row.max(1);
            let to = if self.selected.is_empty() && (hit(Key::ArrowDown) || hit(Key::ArrowUp)) {
                Some(c)
            } else if hit(Key::ArrowDown) {
                Some(if c + r < n { c + r } else { c })
            } else if hit(Key::ArrowUp) {
                Some(c.checked_sub(r).unwrap_or(c))
            } else if hit(Key::ArrowRight) && r > 1 {
                Some((c + 1).min(n - 1))
            } else if hit(Key::ArrowLeft) && r > 1 {
                Some(c.saturating_sub(1))
            } else if hit(Key::Home) {
                Some(0)
            } else if hit(Key::End) {
                Some(n - 1)
            } else if hit(Key::PageDown) {
                Some((c + self.page * r).min(n - 1))
            } else if hit(Key::PageUp) {
                Some(c.saturating_sub(self.page * r))
            } else {
                None
            };
            if let Some(i) = to {
                self.click(i, Modifiers { command: false, ..m });
                self.scroll_to = true;
            }
        }
        if hit(Key::Enter) && !m.alt {
            self.open_selected(m, acts);
        }
        // Typing jumps to the first name that starts that way.
        let text: String = self.ctx.input(|i| {
            i.events
                .iter()
                .filter_map(|e| if let Event::Text(t) = e { Some(t.as_str()) } else { None })
                .collect()
        });
        if !text.is_empty() && (text != " " || time - self.typed.1 < 1.0) {
            if time - self.typed.1 > 1.0 {
                self.typed.0.clear();
            }
            self.typed.0 += &text.to_lowercase();
            self.typed.1 = time;
            let t = &self.typed.0;
            let start = if t.chars().count() == 1 { self.cursor + 1 } else { self.cursor };
            if let Some(i) = (0..n)
                .map(|k| (start + k) % n)
                .find(|i| self.items[*i].name.to_lowercase().starts_with(t.as_str()))
            {
                self.click(i, Modifiers::NONE);
                self.scroll_to = true;
            }
        }
    }

    pub fn open_selected(&self, m: Modifiers, acts: &mut Vec<Act>) {
        let many = self.selected.len() > 1;
        for (i, e) in self.selected_entries().enumerate() {
            if i >= 15 {
                break; // Ctrl+A then Enter shouldn't start a thousand programs
            }
            acts.push(match (e.is_dir, many || m.command) {
                (true, true) => Act::Tab(Loc::Dir(e.path.clone())),
                (true, false) => Act::Go(Loc::Dir(e.path.clone())),
                (false, _) => Act::OpenFile(e.path.clone()),
            });
        }
    }

    pub fn ui(&mut self, ui: &mut Ui, st: &Look, icons: &mut Icons, types: &mut Types, acts: &mut Vec<Act>) {
        self.receive(st.settings);
        if let Some(t) = self.typed_target.take() {
            self.arrive(t, st.settings, acts);
        }
        self.rename_drawn = false;
        self.contents(ui, st, icons, types, acts);
        // The item is gone or scrolled away: a box nobody sees must not wait.
        if self.rename.is_some() && !self.rename_drawn && !self.loading {
            self.rename = None;
        }
    }

    fn contents(&mut self, ui: &mut Ui, st: &Look, icons: &mut Icons, types: &mut Types, acts: &mut Vec<Act>) {
        if self.loc == Loc::Home && self.search.is_empty() {
            home(ui, st, icons, acts);
            return;
        }
        if let Some(e) = self.error.clone() {
            message(ui, '\u{E7BA}', &e, "");
            let area = self.background(ui, st, acts, false);
            self.drop_here(ui, &area, acts);
            return;
        }
        if self.items.is_empty() {
            if self.searching || self.loading {
                // Most folders are there within a frame or two; don't flash.
                ui.ctx().request_repaint_after_secs(0.2);
                if self.searching {
                    message(ui, '\u{E721}', "Searching…", "");
                }
            } else if self.search.is_empty() {
                message(ui, '\u{E8B7}', "This folder is empty", "Drop files here or press Ctrl+V");
            } else {
                message(ui, '\u{E721}', "Nothing found", "Try fewer words, *.ext or size:>10mb");
            }
            let area = self.background(ui, st, acts, false);
            self.drop_here(ui, &area, acts);
            return;
        }
        match st.settings.view {
            View::Details => self.details(ui, st, icons, types, acts),
            View::Grid => self.grid(ui, st, icons, types, acts),
        }
    }

    /// The empty area: clears the selection, takes drops, has the folder's menu.
    fn background(&mut self, ui: &mut Ui, st: &Look, acts: &mut Vec<Act>, marquee: bool) -> Response {
        let r = ui.interact(
            ui.available_rect_before_wrap().intersect(ui.clip_rect()),
            Id::unique(("bg", self.id)),
            Sense::click_and_drag(),
        );
        if r.clicked() || r.secondary_clicked() {
            self.selected.clear();
        }
        if marquee {
            if r.drag_started() {
                self.marquee = r.interact_pointer_pos();
                if !ui.input(|i| i.modifiers.command) {
                    self.selected.clear();
                }
            }
            if !r.dragged() {
                self.marquee = None;
            }
        }
        r.context_menu(|ui| self.folder_menu(ui, st, acts));
        r
    }

    /// Drops into this folder itself. Call it after the items: whoever asks first
    /// takes the drop, and a folder under the pointer comes before the one around it.
    fn drop_here(&self, ui: &Ui, area: &Response, acts: &mut Vec<Act>) {
        if let Some(d) = self.loc.dir() {
            drop_target(ui, area, d, acts);
        }
    }

    fn marquee_rect(&self, ui: &Ui) -> Option<Rect> {
        let r = Rect::from_two_pos(self.marquee?, ui.ctx().pointer_latest_pos()?);
        ui.painter().rect(
            r,
            2,
            ACCENT.gamma_multiply(0.15),
            Stroke::new(1.0, ACCENT),
            StrokeKind::Inside,
        );
        Some(r)
    }

    fn details(&mut self, ui: &mut Ui, st: &Look, icons: &mut Icons, types: &mut Types, acts: &mut Vec<Act>) {
        let full = ui.available_width() - 10.0;
        let hits = !self.search.is_empty();
        // Narrow panes drop the less important columns.
        let (mw, tw, sw) = (
            if full > 380.0 { 128.0 } else { 0.0 },
            if full > 560.0 { if hits { 230.0 } else { 150.0 } } else { 0.0 },
            if full > 260.0 { 80.0 } else { 0.0 },
        );
        let nw = (full - mw - tw - sw - 8.0).max(80.0);
        let (head, _) = ui.allocate_exact_size(vec2(ui.available_width(), 28.0), Sense::hover());
        let mut x = head.left();
        for (label, by, w, right) in [
            ("Name", SortBy::Name, nw, false),
            ("Modified", SortBy::Modified, mw, false),
            (if hits { "Folder" } else { "Type" }, SortBy::Type, tw, false),
            ("Size", SortBy::Size, sw, true),
        ] {
            if w == 0.0 {
                continue;
            }
            let r = Rect::from_min_size(pos2(x, head.top()), vec2(w, head.height()));
            x += w;
            let resp = ui.interact(r, Id::unique(("head", self.id, label)), Sense::click());
            let color = if resp.hovered() { TEXT } else { MUTED };
            let arrow = if self.sort != by { "" } else if self.descending { "  ↓" } else { "  ↑" };
            let (at, al) = if right {
                (r.right_center() - vec2(4.0, 0.0), Align2::RIGHT_CENTER)
            } else {
                (r.left_center() + vec2(8.0, 0.0), Align2::LEFT_CENTER)
            };
            ui.painter().text(at, al, format!("{label}{arrow}"), FontId::proportional(12.0), color);
            if resp.clicked() {
                self.resort(by);
            }
        }
        ui.painter().hline(head.x_range(), head.bottom(), Stroke::new(1.0, LINE));

        const H: f32 = 28.0;
        self.per_row = 1;
        self.page = ((ui.available_height() / H) as usize).max(1);
        let area = self.background(ui, st, acts, true);
        let offset = self.wanted_offset(ui, "list", H, 1);
        let font = FontId::proportional(13.5);
        let small = FontId::proportional(12.0);
        ui.spacing_mut().item_spacing.y = 0.0;
        let mut sa = ScrollArea::vertical().id_salt(("list", self.id)).auto_shrink(false);
        if let Some(o) = offset {
            sa = sa.vertical_scroll_offset(o);
        }
        sa.show_rows(ui, H, self.items.len(), |ui, range| {
            let lasso = self.marquee_rect(ui);
            for i in range {
                let e = self.items[i].clone();
                let (rect, _) = ui.allocate_exact_size(vec2(full, H), Sense::hover());
                let resp = self.item(ui, st, i, &e, rect, lasso, acts);
                let p = ui.painter_at(rect.intersect(ui.clip_rect()));
                let fade = st.dimmed(&e);
                let ir = Rect::from_center_size(pos2(rect.left() + 20.0, rect.center().y), Vec2::splat(18.0));
                paint_icon(ui, &p, icons, &e, ir, 32, fade);
                let nx = rect.left() + 38.0;
                let name_rect = Rect::from_min_max(pos2(nx, rect.top()), pos2(rect.left() + nw - 6.0, rect.bottom()));
                if !self.rename_box(ui, &e, name_rect, acts) {
                    text_in(&p, name_rect, st.name(&e), &font, TEXT.gamma_multiply(fade), Align::Min);
                }
                let mut x = rect.left() + nw;
                let muted = MUTED.gamma_multiply(fade);
                let mut cell = |w: f32, t: &str, al| {
                    if w > 0.0 {
                        let r = Rect::from_min_max(pos2(x + 8.0, rect.top()), pos2(x + w - 4.0, rect.bottom()));
                        text_in(&p, r, t, &small, muted, al);
                        x += w;
                    }
                };
                cell(mw, &types.time(e.modified), Align::Min);
                if hits {
                    let dir = e.path.parent().map(|p| p.display().to_string()).unwrap_or_default();
                    cell(tw, &dir, Align::Min);
                } else {
                    cell(tw, &types.name(&e), Align::Min);
                }
                cell(sw, &if e.is_dir { String::new() } else { win::format_size(e.size) }, Align::Max);
                if name_rect.width() > 0.0 && resp.hovered() && st.name(&e).chars().count() as f32 * 7.0 > name_rect.width() {
                    resp.on_hover_text(st.name(&e));
                }
            }
        });
        self.drop_here(ui, &area, acts);
    }

    fn grid(&mut self, ui: &mut Ui, st: &Look, icons: &mut Icons, _types: &mut Types, acts: &mut Vec<Act>) {
        let t = st.settings.tile;
        let width = ui.available_width() - 12.0;
        let cols = ((width / t) as usize).max(1);
        let tw = width / cols as f32;
        let th = t + 26.0;
        self.per_row = cols;
        self.page = ((ui.available_height() / th) as usize).max(1);
        let area = self.background(ui, st, acts, true);
        let offset = self.wanted_offset(ui, "grid", th, cols);
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        let mut sa = ScrollArea::vertical().id_salt(("grid", self.id)).auto_shrink(false);
        if let Some(o) = offset {
            sa = sa.vertical_scroll_offset(o);
        }
        let px = if t > 170.0 { 256 } else { 128 };
        sa.show_rows(ui, th, self.items.len().div_ceil(cols), |ui, rows| {
            let lasso = self.marquee_rect(ui);
            for row in rows {
                let (line, _) = ui.allocate_exact_size(vec2(width, th), Sense::hover());
                for c in 0..cols {
                    let i = row * cols + c;
                    let Some(e) = self.items.get(i).cloned() else { break };
                    let rect = Rect::from_min_size(line.min + vec2(c as f32 * tw, 0.0), vec2(tw, th)).shrink(3.0);
                    self.item(ui, st, i, &e, rect, lasso, acts);
                    let p = ui.painter_at(rect.intersect(ui.clip_rect()));
                    let fade = st.dimmed(&e);
                    let pic = Rect::from_min_max(rect.min + vec2(8.0, 8.0), pos2(rect.right() - 8.0, rect.bottom() - 38.0));
                    if e.is_dir {
                        paint_folder(&p, Rect::from_center_size(pic.center(), Vec2::splat(pic.height().min(pic.width()) * 0.8)), fade);
                    } else if let Some(tex) = icons.thumb(&e, px) {
                        let s = tex.resolution_vec2();
                        // Small icons keep their size; pictures fill the tile.
                        let scale = (pic.width() / s.x).min(pic.height() / s.y).min(if s.x < 100.0 { 0.75 } else { 1.0 });
                        let r = Rect::from_center_size(pic.center(), s * scale);
                        p.image(tex.id(), r, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE.gamma_multiply(fade));
                    }
                    let nr = Rect::from_min_max(pos2(rect.left() + 5.0, rect.bottom() - 36.0), rect.max - vec2(5.0, 2.0));
                    if !self.rename_box(ui, &e, nr, acts) {
                        let mut job = text::LayoutJob::simple(st.name(&e).to_owned(), FontId::proportional(12.0), TEXT.gamma_multiply(fade), nr.width());
                        job.wrap.max_rows = 2;
                        job.wrap.break_anywhere = true;
                        job.halign = Align::Center;
                        let g = p.layout_job(job);
                        p.galley(nr.center_top(), g, TEXT);
                    }
                }
            }
        });
        self.drop_here(ui, &area, acts);
    }

    /// Where to scroll to bring the cursor into view, if it was just moved.
    fn wanted_offset(&mut self, ui: &Ui, name: &str, h: f32, cols: usize) -> Option<f32> {
        if !std::mem::take(&mut self.scroll_to) {
            return None;
        }
        let id = ui.make_persistent_id(IdSalt::new((name, self.id)));
        let now = scroll_area::State::load(ui.ctx(), id).map_or(0.0, |s| s.clamped_offset().y);
        let (top, view) = ((self.cursor / cols) as f32 * h, ui.available_height());
        Some(if top < now {
            top
        } else if top + h > now + view {
            (top + h - view).max(0.0)
        } else {
            now
        })
    }

    /// Everything one item does whatever its shape: select, open, drag, drop, menu.
    #[allow(clippy::too_many_arguments)]
    fn item(&mut self, ui: &mut Ui, st: &Look, i: usize, e: &Entry, rect: Rect, lasso: Option<Rect>, acts: &mut Vec<Act>) -> Response {
        let resp = ui.interact(rect, Id::unique((self.id, &e.path)), Sense::click_and_drag());
        let m = ui.input(|i| i.modifiers);
        if resp.double_clicked() {
            self.click(i, Modifiers::NONE);
            self.open_selected(m, acts);
        } else if resp.clicked() {
            self.click(i, m);
        } else if resp.middle_clicked() && e.is_dir {
            acts.push(Act::Tab(Loc::Dir(e.path.clone())));
        }
        if (resp.secondary_clicked() || resp.drag_started()) && !self.selected.contains(&e.path) {
            self.click(i, Modifiers::NONE);
        }
        if resp.drag_started_by(PointerButton::Primary) {
            DragAndDrop::set_payload(ui.ctx(), Dragged(self.selection()));
        }
        if let Some(l) = lasso {
            if l.intersects(rect) {
                self.selected.insert(e.path.clone());
                self.cursor = i;
            } else if !m.command {
                self.selected.remove(&e.path);
            }
        }
        let over = e.is_dir && drop_target(ui, &resp, &e.path, acts);
        let sel = self.selected.contains(&e.path);
        let fill = if sel { SELECT_SOFT } else if resp.hovered() { CARD } else { Color32::TRANSPARENT };
        ui.painter().rect_filled(rect, 5, fill);
        if sel {
            let bar = Rect::from_min_size(rect.left_top() + vec2(1.0, 6.0), vec2(3.0, rect.height() - 12.0));
            ui.painter().rect_filled(bar, 2, ACCENT);
        }
        if over {
            ui.painter().rect_stroke(rect, 5, Stroke::new(1.5, ACCENT), StrokeKind::Inside);
        }
        resp.context_menu(|ui| self.item_menu(ui, st, e, acts));
        resp
    }

    fn rename_box(&mut self, ui: &mut Ui, e: &Entry, r: Rect, acts: &mut Vec<Act>) -> bool {
        let Some((path, text, begun)) = &mut self.rename else { return false };
        if *path != e.path {
            return false;
        }
        let id = Id::unique(("rename", self.id));
        let r = Rect::from_center_size(r.center(), vec2(r.width(), 24.0));
        let out = ui.place(r, TextEdit::singleline(text).id(id).margin(Margin::symmetric(4, 3)));
        let was_begun = *begun;
        if !*begun {
            *begun = true;
            out.request_focus();
            // The name without its extension is selected, ready to type over.
            let stem = if e.is_dir || e.ext.is_empty() { text.chars().count() } else {
                text.chars().count() - e.ext.chars().count() - 1
            };
            let mut s = TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
            s.cursor.set_char_range(Some(text::CCursorRange::two(
                text::CCursor::new(0),
                text::CCursor::new(stem),
            )));
            s.store(ui.ctx(), id);
        }
        self.rename_drawn = true;
        if was_begun && !out.has_focus() && !out.lost_focus() {
            // Another tab was shown meanwhile.
            self.rename = None;
            return false;
        }
        if out.lost_focus() {
            let cancelled = ui.input(|i| i.key_pressed(Key::Escape));
            let (path, name, _) = self.rename.take().unwrap();
            if !cancelled && name != e.name {
                acts.push(Act::Run(Op::Rename { path, name }));
            }
        }
        true
    }

    fn item_menu(&self, ui: &mut Ui, st: &Look, e: &Entry, acts: &mut Vec<Act>) {
        ui.set_max_width(250.0);
        let one = self.selected.len() <= 1;
        ui.horizontal(|ui| {
            for (ic, tip, act) in [
                ('\u{E8C6}', "Cut (Ctrl+X)", Act::Cut),
                ('\u{E8C8}', "Copy (Ctrl+C)", Act::Copy),
                ('\u{E8AC}', "Rename (F2)", Act::Rename),
                ('\u{E74D}', "Delete (Del)", Act::Recycle),
            ] {
                if icon_button(ui, ic, tip, true) {
                    acts.push(act);
                    ui.close();
                }
            }
        });
        let mut add = |ui: &mut Ui, ic, label: &str, key: &str, act: Act| {
            if menu_item(ui, ic, label, key) {
                acts.push(act);
            }
        };
        ui.separator();
        if one {
            if e.is_dir {
                let to = Loc::Dir(e.path.clone());
                add(ui, '\u{E8E5}', "Open", "Enter", Act::Go(to.clone()));
                add(ui, '\u{E8A7}', "Open in new tab", "Ctrl+Enter", Act::Tab(to.clone()));
                add(ui, '\u{E89F}', "Open in other pane", "", Act::OtherPane(to));
                add(ui, '\u{E756}', "Open in Terminal", "", Act::Terminal(e.path.clone()));
                if st.settings.pinned.contains(&e.path) {
                    add(ui, '\u{E77A}', "Unpin from sidebar", "", Act::Unpin(e.path.clone()));
                } else {
                    add(ui, '\u{E718}', "Pin to sidebar", "", Act::Pin(e.path.clone()));
                }
            } else {
                add(ui, '\u{E8E5}', "Open", "Enter", Act::OpenFile(e.path.clone()));
                add(ui, '\u{E7AC}', "Open with…", "", Act::OpenWith(e.path.clone()));
                if matches!(e.ext.as_str(), "exe" | "msi" | "bat" | "cmd" | "lnk") {
                    add(ui, '\u{E7EF}', "Run as administrator", "", Act::Admin(e.path.clone()));
                }
                if matches!(e.ext.as_str(), "jpg" | "jpeg" | "png" | "bmp" | "tif" | "tiff" | "gif") {
                    add(ui, '\u{E771}', "Set as desktop background", "", Act::Wallpaper(e.path.clone()));
                }
                if e.ext == "zip" {
                    add(ui, '\u{E8B7}', "Extract to new folder", "", Act::Extract(e.path.clone()));
                }
            }
            if !self.search.is_empty()
                && let Some(d) = e.path.parent()
            {
                add(ui, '\u{E838}', "Open its folder", "", Act::Tab(Loc::Dir(d.to_owned())));
            }
            ui.separator();
        }
        add(ui, '\u{E71B}', "Copy path", "Ctrl+Shift+C", Act::CopyPath);
        add(ui, '\u{E7B8}', "Compress to ZIP", "", Act::Compress);
        add(ui, '\u{E74D}', "Delete permanently…", "Shift+Del", Act::Delete);
        ui.separator();
        if one {
            add(ui, '\u{E946}', "Properties", "Alt+Enter", Act::Properties(e.path.clone()));
        }
        // The Windows menu needs items that share a folder.
        if self.search.is_empty() || one {
            if menu_item(ui, '\u{E712}', "More options (Windows)", "") {
                let v = if self.selected.is_empty() { vec![e.path.clone()] } else { self.selection() };
                acts.push(Act::WindowsMenu(v));
            }
        }
    }

    fn folder_menu(&self, ui: &mut Ui, _st: &Look, acts: &mut Vec<Act>) {
        ui.set_max_width(250.0);
        let mut add = |ui: &mut Ui, ic, label: &str, key: &str, act: Act| {
            if menu_item(ui, ic, label, key) {
                acts.push(act);
            }
        };
        if let Some(d) = self.loc.dir().map(Path::to_owned) {
            add(ui, '\u{E8F4}', "New folder", "Ctrl+Shift+N", Act::NewFolder);
            add(ui, '\u{E7C3}', "New text file", "", Act::NewFile);
            add(ui, '\u{E77F}', "Paste", "Ctrl+V", Act::Paste);
            ui.separator();
            add(ui, '\u{E72C}', "Refresh", "F5", Act::Refresh);
            add(ui, '\u{E756}', "Open in Terminal", "", Act::Terminal(d.clone()));
            add(ui, '\u{E718}', "Pin to sidebar", "", Act::Pin(d.clone()));
            ui.separator();
            add(ui, '\u{E946}', "Properties", "", Act::Properties(d.clone()));
            add(ui, '\u{E712}', "More options (Windows)", "", Act::WindowsMenu(vec![d]));
        } else {
            add(ui, '\u{E72C}', "Refresh", "F5", Act::Refresh);
        }
    }
}

impl Drop for Pane {
    fn drop(&mut self) {
        self.stop.store(true, Relaxed);
    }
}

/// What drawing needs to know from the app.
pub struct Look<'a> {
    pub settings: &'a Settings,
    pub cut: &'a HashSet<PathBuf>,
    pub drives: &'a [win::Drive],
    pub places: &'a [(&'static str, char, PathBuf)],
}
impl Look<'_> {
    fn dimmed(&self, e: &Entry) -> f32 {
        if self.cut.contains(&e.path) || e.hidden() { 0.5 } else { 1.0 }
    }
    fn name<'e>(&self, e: &'e Entry) -> &'e str {
        let hide = !self.settings.show_extensions || matches!(e.ext.as_str(), "lnk" | "url");
        if hide && !e.ext.is_empty() && e.name.len() > e.ext.len() + 1 {
            // Lowercasing can change a name's length; fall back to all of it.
            e.name.get(..e.name.len() - e.ext.len() - 1).unwrap_or(&e.name)
        } else {
            &e.name
        }
    }
}

/// Windows' names for file types, and formatted times: asked once each.
#[derive(Default)]
pub struct Types {
    names: HashMap<String, String>,
    times: HashMap<u64, String>,
}
impl Types {
    pub fn name(&mut self, e: &Entry) -> String {
        let key = if e.is_dir { "/" } else { e.ext.as_str() };
        if let Some(n) = self.names.get(key) {
            return n.clone();
        }
        let n = win::type_name(&e.ext, e.is_dir);
        self.names.insert(key.to_owned(), n.clone());
        n
    }
    pub fn time(&mut self, t: u64) -> String {
        if self.times.len() > 20_000 {
            self.times.clear();
        }
        self.times.entry(t).or_insert_with(|| win::format_time(t)).clone()
    }
}

// ---- Drawing helpers shared with the rest of the app ----

pub fn menu_item(ui: &mut Ui, ic: char, label: &str, key: &str) -> bool {
    let (r, resp) = ui.allocate_exact_size(vec2(250.0, 27.0), Sense::click());
    if resp.hovered() {
        ui.painter().rect_filled(r, 5, CARD_HOVER);
    }
    let p = ui.painter();
    p.text(r.left_center() + vec2(16.0, 0.0), Align2::CENTER_CENTER, ic, FontId::new(14.0, icon_family()), ACCENT);
    p.text(r.left_center() + vec2(34.0, 0.0), Align2::LEFT_CENTER, label, FontId::proportional(13.0), TEXT);
    p.text(r.right_center() - vec2(8.0, 0.0), Align2::RIGHT_CENTER, key, FontId::proportional(11.0), MUTED);
    resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, label));
    let hit = resp.clicked();
    if hit {
        ui.close();
    }
    hit
}

pub fn icon_button(ui: &mut Ui, ic: char, tip: &str, enabled: bool) -> bool {
    icon_toggle(ui, ic, tip, enabled, false)
}
pub fn icon_toggle(ui: &mut Ui, ic: char, tip: &str, enabled: bool, on: bool) -> bool {
    let (r, resp) = ui.allocate_exact_size(Vec2::splat(30.0), if enabled { Sense::click() } else { Sense::hover() });
    let color = if !enabled { MUTED.gamma_multiply(0.35) } else if on { ACCENT } else { TEXT };
    if enabled && (resp.hovered() || on) {
        ui.painter().rect_filled(r, 6, if resp.hovered() { CARD_HOVER } else { CARD });
    }
    ui.painter().text(r.center(), Align2::CENTER_CENTER, ic, FontId::new(15.0, icon_family()), color);
    let name = tip.to_owned();
    resp.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, &name));
    resp.on_hover_text(tip).clicked()
}

pub fn text_in(p: &Painter, r: Rect, t: &str, font: &FontId, color: Color32, al: Align) {
    let mut job = text::LayoutJob::simple_singleline(t.to_owned(), font.clone(), color);
    job.wrap = text::TextWrapping::truncate_at_width(r.width());
    let g = p.layout_job(job);
    let x = if al == Align::Max { r.right() - g.size().x } else { r.left() };
    p.galley(pos2(x, r.center().y - g.size().y / 2.0), g, color);
}

pub fn paint_folder(p: &Painter, r: Rect, fade: f32) {
    let c = |a: u8, b: u8, d: u8| Color32::from_rgb(a, b, d).gamma_multiply(fade);
    let (w, h) = (r.width(), r.height());
    let at = |x: f32, y: f32, x2: f32, y2: f32| {
        Rect::from_min_max(r.min + vec2(x * w, y * h), r.min + vec2(x2 * w, y2 * h))
    };
    let rad = CornerRadius::same((w * 0.09).clamp(1.5, 12.0) as u8);
    p.rect_filled(at(0.04, 0.13, 0.50, 0.5), rad, c(32, 84, 196));
    p.rect_filled(at(0.04, 0.23, 0.96, 0.86), rad, c(32, 84, 196));
    p.rect_filled(at(0.04, 0.34, 0.96, 0.88), rad, c(66, 130, 255));
}

fn paint_icon(ui: &Ui, p: &Painter, icons: &mut Icons, e: &Entry, r: Rect, px: u16, fade: f32) {
    if e.is_dir {
        paint_folder(p, r, fade);
    } else if let Some(t) = icons.icon(e, (px as f32 * ui.pixels_per_point().max(1.0)) as u16) {
        p.image(t.id(), r, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE.gamma_multiply(fade));
    } else {
        p.text(r.center(), Align2::CENTER_CENTER, '\u{E7C3}', FontId::new(r.height() * 0.85, icon_family()), MUTED.gamma_multiply(fade));
    }
}

fn message(ui: &mut Ui, ic: char, text: &str, hint: &str) {
    let c = ui.available_rect_before_wrap().center();
    let p = ui.painter();
    p.text(c - vec2(0.0, 40.0), Align2::CENTER_CENTER, ic, FontId::new(40.0, icon_family()), SELECT);
    p.text(c, Align2::CENTER_CENTER, text, FontId::proportional(15.0), TEXT);
    p.text(c + vec2(0.0, 22.0), Align2::CENTER_CENTER, hint, FontId::proportional(12.5), MUTED);
}

/// Copy or move for a drop: like Explorer, move on the same drive, Ctrl copies,
/// Shift moves.
pub fn drop_op(files: Vec<PathBuf>, to: &Path, m: Modifiers) -> Op {
    let drive = |p: &Path| p.components().next().map(|c| c.as_os_str().to_ascii_uppercase());
    let same = files.first().is_some_and(|f| drive(f) == drive(to));
    if m.shift || (same && !m.command) {
        Op::Move { from: files, to: to.to_owned() }
    } else {
        Op::Copy { from: files, to: to.to_owned() }
    }
}

/// `true` while files that could go to `dir` hover over it.
pub fn drop_target(ui: &Ui, r: &Response, dir: &Path, acts: &mut Vec<Act>) -> bool {
    let ok = |d: &Dragged| {
        !d.0.iter().any(|f| f == dir || dir.starts_with(f) || f.parent() == Some(dir))
    };
    if let Some(d) = r.dnd_release_payload::<Dragged>() {
        if ok(&d) {
            acts.push(Act::Run(drop_op(d.0.clone(), dir, ui.input(|i| i.modifiers))));
        }
        return false;
    }
    r.dnd_hover_payload::<Dragged>().is_some_and(|d| ok(&d))
}

pub fn usage_bar(ui: &Ui, r: Rect, used: f32) {
    ui.painter().rect_filled(r, 3, FIELD);
    let mut f = r;
    f.set_width((r.width() * used.clamp(0.0, 1.0)).max(3.0));
    let c = if used > 0.92 { BAD } else if used > 0.8 { WARN } else { ACCENT };
    ui.painter().rect_filled(f, 3, c);
}

fn home(ui: &mut Ui, st: &Look, _icons: &mut Icons, acts: &mut Vec<Act>) {
    ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        Frame::new().inner_margin(Margin::symmetric(18, 12)).show(ui, |ui| {
            let section = |ui: &mut Ui, t: &str| {
                ui.add_space(6.0);
                ui.label(bold(t).size(16.0));
                ui.add_space(4.0);
            };
            let card = |ui: &mut Ui, w: f32, h: f32, id: &str| {
                let (r, resp) = ui.allocate_exact_size(vec2(w, h), Sense::click());
                let hot = resp.hovered();
                ui.painter().rect(r, 8, if hot { CARD_HOVER } else { CARD },
                    Stroke::new(1.0, if hot { ACCENT_DEEP } else { LINE }), StrokeKind::Inside);
                let id = id.to_owned();
                resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, &id));
                (r, resp)
            };
            let fit = |ui: &Ui, min: f32| {
                let w = ui.available_width();
                let n = (w / min).floor().max(1.0);
                (w - (n - 1.0) * 8.0) / n - 0.5
            };
            section(ui, "Your folders");
            ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
            ui.horizontal_wrapped(|ui| {
                let w = fit(ui, 170.0);
                for (name, ic, path) in st.places {
                    let (r, resp) = card(ui, w, 58.0, name);
                    let p = ui.painter();
                    p.text(r.left_center() + vec2(28.0, 0.0), Align2::CENTER_CENTER, ic, FontId::new(22.0, icon_family()), ACCENT);
                    p.text(r.left_center() + vec2(54.0, 0.0), Align2::LEFT_CENTER, name, FontId::proportional(14.0), TEXT);
                    open_on_click(&resp, path, acts);
                    drop_target(ui, &resp, path, acts);
                }
            });
            section(ui, "Drives");
            ui.horizontal_wrapped(|ui| {
                let w = fit(ui, 260.0);
                for d in st.drives {
                    let title = format!("{} ({})", d.label, d.root.display().to_string().trim_end_matches('\\'));
                    let (r, resp) = card(ui, w, 86.0, &title);
                    let p = ui.painter();
                    let ic = drive_icon(d.kind);
                    p.text(r.left_top() + vec2(26.0, 28.0), Align2::CENTER_CENTER, ic, FontId::new(22.0, icon_family()), ACCENT);
                    text_in(p, Rect::from_min_max(r.min + vec2(50.0, 14.0), pos2(r.right() - 10.0, r.top() + 40.0)), &title, &FontId::new(14.0, bold_family()), TEXT, Align::Min);
                    if d.total > 0 {
                        usage_bar(ui, Rect::from_min_size(r.left_top() + vec2(14.0, 50.0), vec2(r.width() - 28.0, 6.0)), 1.0 - d.free as f32 / d.total as f32);
                        p.text(r.left_bottom() + vec2(14.0, -14.0), Align2::LEFT_CENTER,
                            format!("{} free of {}", win::format_size(d.free), win::format_size(d.total)), FontId::proportional(12.0), MUTED);
                    }
                    open_on_click(&resp, &d.root, acts);
                }
            });
            section(ui, "Manage this PC");
            ui.horizontal_wrapped(|ui| {
                let w = fit(ui, 220.0);
                for (name, sub, ic, act) in [
                    ("Task Manager", "Processes, services, startup", '\u{E9D9}', Act::Tasks),
                    ("Control Panel", "Settings, apps and devices", '\u{E9E9}', Act::Control),
                    ("Search this PC", "Every fixed drive", '\u{E721}', Act::Search),
                    ("Noctis settings", "Default file manager, view", '\u{E713}', Act::Settings),
                ] {
                    let (r, resp) = card(ui, w, 62.0, name);
                    let p = ui.painter();
                    p.text(r.left_center() + vec2(28.0, 0.0), Align2::CENTER_CENTER, ic, FontId::new(22.0, icon_family()), ACCENT);
                    p.text(r.left_center() + vec2(54.0, -9.0), Align2::LEFT_CENTER, name, FontId::new(14.0, bold_family()), TEXT);
                    p.text(r.left_center() + vec2(54.0, 10.0), Align2::LEFT_CENTER, sub, FontId::proportional(11.5), MUTED);
                    if resp.clicked() {
                        acts.push(act);
                    }
                }
            });
        });
    });
}
pub fn drive_icon(k: win::DriveKind) -> char {
    match k {
        win::DriveKind::Fixed => '\u{EDA2}',
        win::DriveKind::Removable => '\u{E88E}',
        win::DriveKind::Network => '\u{E968}',
        win::DriveKind::Optical => '\u{E958}',
    }
}
pub fn open_on_click(r: &Response, path: &Path, acts: &mut Vec<Act>) {
    if r.middle_clicked() || (r.clicked() && r.ctx.input(|i| i.modifiers.command)) {
        acts.push(Act::Tab(Loc::Dir(path.to_owned())));
    } else if r.clicked() {
        acts.push(Act::Go(Loc::Dir(path.to_owned())));
    }
}

/// New, empty and in place before it is renamed.
pub fn create(dir: &Path, folder: bool) -> Result<PathBuf, String> {
    let r = if folder {
        let p = fileops::free_name(dir, "New folder", "");
        std::fs::create_dir(&p).map(|_| p)
    } else {
        let p = fileops::free_name(dir, "New text file", "txt");
        std::fs::File::create_new(&p).map(|_| p)
    };
    r.map_err(|e| match e.kind() {
        std::io::ErrorKind::PermissionDenied => "You don't have permission to create files here".into(),
        _ => e.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn drops_move_on_the_same_drive_and_copy_across() {
        let f = || vec![PathBuf::from(r"C:\a\x.txt")];
        let is_move = |op| matches!(op, Op::Move { .. });
        assert!(is_move(drop_op(f(), Path::new(r"c:\b"), Modifiers::NONE)));
        assert!(!is_move(drop_op(f(), Path::new(r"D:\b"), Modifiers::NONE)));
        assert!(!is_move(drop_op(f(), Path::new(r"C:\b"), Modifiers::COMMAND)));
        assert!(is_move(drop_op(f(), Path::new(r"D:\b"), Modifiers::SHIFT)));
    }

    /// A pane over a scratch folder, driven the way a mouse and keyboard would.
    struct Rig {
        ctx: Context,
        pane: Pane,
        icons: Icons,
        types: Types,
        settings: Settings,
        dir: PathBuf,
        time: f64,
    }
    impl Rig {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("noctis-ui-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(dir.join("sub")).unwrap();
            for f in ["a.txt", "b.txt", "c.txt"] {
                std::fs::write(dir.join(f), f).unwrap();
            }
            let ctx = Context::default();
            noctis_shell::theme::apply(&ctx);
            let settings = Settings::default();
            let pane = Pane::new(&ctx, Loc::Dir(dir.clone()), &settings);
            let mut rig = Self { icons: Icons::new(&ctx), types: Types::default(), ctx, pane, settings, dir, time: 0.0 };
            for _ in 0..200 {
                rig.frame(vec![]);
                if rig.pane.items.len() == 4 {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            assert_eq!(rig.pane.items.len(), 4, "the folder was not listed");
            rig
        }
        fn frame(&mut self, events: Vec<Event>) -> Vec<Act> {
            self.time += 0.03;
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(900.0, 700.0))),
                time: Some(self.time),
                events,
                ..Default::default()
            };
            let mut acts = vec![];
            let Self { ctx, pane, icons, types, settings, .. } = self;
            let look = Look { settings, cut: &HashSet::new(), drives: &[], places: &[] };
            let mut out = ctx.run_ui(input, |ui| pane.ui(ui, &look, icons, types, &mut acts));
            out.textures_delta.clear(); // nothing is drawn here
            acts
        }
        /// The middle of the n-th row.
        fn row(&self, n: usize) -> Pos2 {
            pos2(120.0, 28.0 + 28.0 * n as f32 + 18.0)
        }
        fn button(p: Pos2, button: PointerButton, pressed: bool) -> Event {
            Event::PointerButton { pos: p, button, pressed, modifiers: Modifiers::NONE }
        }
        fn click(&mut self, p: Pos2, b: PointerButton) -> Vec<Act> {
            let mut a = self.frame(vec![Event::PointerMoved(p)]);
            a.extend(self.frame(vec![Self::button(p, b, true)]));
            a.extend(self.frame(vec![Self::button(p, b, false)]));
            a.extend(self.frame(vec![]));
            a
        }
        fn names(&self) -> Vec<String> {
            let mut v: Vec<_> = self.pane.selected_entries().map(|e| e.name.clone()).collect();
            v.sort();
            v
        }
    }
    impl Drop for Rig {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    #[test]
    fn click_selects_and_double_click_opens() {
        let mut r = Rig::new("click");
        let (sub, a) = (r.row(0), r.row(1));
        r.click(a, PointerButton::Primary);
        assert_eq!(r.names(), ["a.txt"]);
        r.time += 1.0;
        let mut acts = r.click(sub, PointerButton::Primary);
        assert_eq!(r.names(), ["sub"]);
        assert!(acts.is_empty(), "one click must not open anything");
        acts.extend(r.click(sub, PointerButton::Primary));
        assert!(matches!(&acts[..], [Act::Go(Loc::Dir(d))] if *d == r.dir.join("sub")));
    }

    /// Drags from one point to another and returns the one move that came of it.
    fn drag(r: &mut Rig, from: Pos2, to: Pos2) -> Option<(Vec<PathBuf>, PathBuf)> {
        r.frame(vec![Event::PointerMoved(from)]);
        r.frame(vec![Rig::button(from, PointerButton::Primary, true)]);
        for i in 1..=6 {
            r.frame(vec![Event::PointerMoved(from + (to - from) * (i as f32 / 6.0))]);
        }
        let mut acts = r.frame(vec![Rig::button(to, PointerButton::Primary, false)]);
        assert!(acts.len() <= 1, "one drop did {} things", acts.len());
        match acts.pop() {
            Some(Act::Run(Op::Move { from, to })) => Some((from, to)),
            None => None,
            _ => panic!("expected a move"),
        }
    }

    #[test]
    fn dragging_a_file_onto_a_folder_moves_it() {
        for view in [View::Details, View::Grid] {
            let mut r = Rig::new(&format!("drag{}", view as u8));
            r.settings.view = view;
            r.frame(vec![]);
            let (sub, b) = match view {
                View::Details => (r.row(0), r.row(2)),
                View::Grid => (pos2(60.0, 60.0), pos2(r.settings.tile * 2.5, 60.0)),
            };
            assert_eq!(drag(&mut r, b, sub), Some((vec![r.dir.join("b.txt")], r.dir.join("sub"))));
        }
    }

    #[test]
    fn dropping_beside_the_items_moves_into_the_open_folder() {
        let mut r = Rig::new("into");
        // What another pane would be dragging.
        let file = r.dir.with_extension("other").join("x.txt");
        let empty = pos2(500.0, 500.0);
        r.frame(vec![Event::PointerMoved(empty)]);
        r.frame(vec![Rig::button(empty, PointerButton::Primary, true)]);
        DragAndDrop::set_payload(&r.ctx, Dragged(vec![file.clone()]));
        let acts = r.frame(vec![Rig::button(empty, PointerButton::Primary, false)]);
        assert!(matches!(&acts[..], [Act::Run(Op::Move { from, to })] if *from == [file] && *to == r.dir));
        // Letting go where it already is does nothing.
        let b = r.row(2);
        assert_eq!(drag(&mut r, b, empty), None);
    }

    fn key(key: Key) -> Event {
        Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE }
    }

    #[test]
    fn escape_cancels_a_rename_and_enter_keeps_it() {
        let mut r = Rig::new("rename");
        for (end, wanted) in [(Key::Escape, false), (Key::Enter, true)] {
            let a = r.row(1);
            r.time += 1.0;
            r.click(a, PointerButton::Primary);
            r.pane.start_rename();
            r.frame(vec![]);
            r.frame(vec![Event::Text("new".into())]);
            let acts = r.frame(vec![key(end)]);
            assert!(r.pane.rename.is_none());
            let done = matches!(&acts[..], [Act::Run(Op::Rename { name, .. })] if name == "new.txt");
            assert_eq!((done, acts.is_empty()), (wanted, !wanted));
        }
    }

    #[test]
    fn a_rename_never_waits_unseen() {
        let mut r = Rig::new("unseen");
        let a = r.row(1);
        r.click(a, PointerButton::Primary);
        r.pane.start_rename();
        r.frame(vec![]);
        r.frame(vec![]);
        assert!(r.pane.rename.is_some());
        // Another tab is shown, then this one again.
        for _ in 0..2 {
            r.time += 0.03;
            let input = RawInput { time: Some(r.time), ..Default::default() };
            r.ctx.run_ui(input, |_| ()).textures_delta.clear();
        }
        r.frame(vec![]);
        assert!(r.frame(vec![]).is_empty() && r.pane.rename.is_none());
        // Its file is no longer listed.
        r.pane.start_rename();
        r.frame(vec![]);
        r.pane.items.retain(|e| e.name != "a.txt");
        r.frame(vec![]);
        assert!(r.pane.rename.is_none());
    }

    #[test]
    fn typed_paths_start_from_the_open_folder() {
        let mut r = Rig::new("typed");
        for (text, dir, selected) in [("sub", "sub", None), ("..", "", None), ("b.txt", "", Some("b.txt"))] {
            r.pane.go_typed(text.into());
            for _ in 0..200 {
                r.frame(vec![]);
                let here = r.pane.loc.dir() == Some(r.dir.join(dir).components().collect::<PathBuf>().as_path());
                if here && selected.is_none_or(|s| r.names() == [s]) {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            assert_eq!(r.pane.loc.dir().unwrap(), r.dir.join(dir).components().collect::<PathBuf>(), "{text}");
        }
        assert_eq!(r.names(), ["b.txt"]);
    }

    #[test]
    fn the_selection_follows_every_change() {
        let mut r = Rig::new("chosen");
        assert!(r.pane.chosen().at.is_empty());
        r.pane.select_all();
        assert_eq!((r.pane.chosen().at.len(), r.pane.chosen().bytes, r.pane.chosen().folders), (4, 15, true));
        r.pane.resort(SortBy::Name);
        assert_eq!(r.pane.selection().last().unwrap(), &r.dir.join("a.txt"));
        r.pane.items.remove(0);
        assert_eq!(r.pane.chosen().at.len(), 3);
        r.pane.selected.clear();
        assert!(r.pane.selection().is_empty());
    }

    #[test]
    fn dragging_over_empty_space_selects() {
        let mut r = Rig::new("lasso");
        let (from, to) = (pos2(500.0, 400.0), r.row(2) - vec2(40.0, 0.0));
        r.frame(vec![Event::PointerMoved(from)]);
        r.frame(vec![Rig::button(from, PointerButton::Primary, true)]);
        for i in 1..=6 {
            r.frame(vec![Event::PointerMoved(from + (to - from) * (i as f32 / 6.0))]);
        }
        let acts = r.frame(vec![Rig::button(to, PointerButton::Primary, false)]);
        assert!(acts.is_empty());
        assert_eq!(r.names(), ["b.txt", "c.txt"]);
    }

    #[test]
    fn the_menu_is_compact_and_its_items_work() {
        let mut r = Rig::new("menu");
        let a = r.row(1);
        r.click(a, PointerButton::Secondary);
        r.frame(vec![]);
        assert_eq!(r.names(), ["a.txt"]);
        let menu = r.ctx.memory(|m| {
            m.areas().visible_layer_ids().into_iter().filter(|l| l.order == Order::Foreground)
                .find_map(|l| m.area_rect(l.id))
        }).expect("no menu opened");
        assert!((230.0..320.0).contains(&menu.width()), "the menu is {} wide", menu.width());
        r.time += 1.0;
        let acts = r.click(menu.min + vec2(60.0, 62.0), PointerButton::Primary);
        assert!(matches!(&acts[..], [Act::OpenFile(p)] if *p == r.dir.join("a.txt")));
        assert!(!Popup::is_any_open(&r.ctx), "the menu stayed open");
    }
}
