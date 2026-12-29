#![cfg_attr(not(test), windows_subsystem = "windows")]

mod archive;
mod drag;
mod fileop;
mod ops;
mod search;
mod settings;
mod shell;
mod thumbs;
mod ui;
mod watch;


use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use eframe::egui;
use fileop::Report;
use ops::{Entry, SortBy};
use search::Only;
use settings::Settings;
use windows_sys::Win32::UI::Shell as sh;

pub struct Tab {
    id: u64,
    path: PathBuf,
    back: Vec<PathBuf>,
    forward: Vec<PathBuf>,
    entries: Vec<Entry>,
    /// Indexes into `entries` that match the filter.
    visible: Vec<usize>,
    filter: String,
    /// The filter text searches whole drives, and `entries` are the results.
    search: bool,
    /// The drives searched.
    roots: Vec<PathBuf>,
    only: Only,
    /// Shows what takes up space: folders with all inside them, biggest first.
    space: bool,
    /// How many files matched, which can be more than are listed.
    total: usize,
    /// The files shown have changed since they were read; `listed` is when that was.
    stale: bool,
    listed: Instant,
    /// Select and scroll to this once the folder is listed.
    reveal: Option<OsString>,
    /// Same for every tab; see `App::hidden`.
    hidden: bool,
    selected: HashSet<OsString>,
    /// Last row clicked or reached by keyboard, and where a Shift range starts.
    cursor: usize,
    anchor: usize,
    scroll_to_cursor: bool,
    scroll: f32,
    /// Files next to each other in the grid; 1 in the list.
    columns: usize,
    /// Counts the times a folder came up, and from which side, for the animation.
    entered: u32,
    from: egui::Vec2,
    /// Bumped on every load so a slow, outdated listing is ignored.
    load: u64,
    loading: bool,
    took: Duration,
    error: Option<String>,
}

impl Tab {
    fn title(&self) -> String {
        name_of(&self.path)
    }

    fn apply_filter(&mut self) {
        let f = if self.search { String::new() } else { self.filter.to_lowercase() };
        self.visible = (0..self.entries.len()).filter(|&i| {
            let e = &self.entries[i];
            (self.hidden || self.search || self.space || !e.hidden) && e.lower.contains(&f)
        }).collect();
        self.cursor = self.cursor.min(self.visible.len().saturating_sub(1));
        self.anchor = self.anchor.min(self.visible.len().saturating_sub(1));
    }

    pub fn root(&self) -> &Path {
        self.path.ancestors().last().unwrap_or(&self.path)
    }

    fn row(&self, row: usize) -> Option<&Entry> {
        self.visible.get(row).map(|&i| &self.entries[i])
    }

    fn select(&mut self, row: usize, ctrl: bool, shift: bool) {
        let Some(name) = self.row(row).map(|e| e.name.clone()) else { return };
        if shift {
            let (a, b) = (self.anchor.min(row), self.anchor.max(row));
            self.selected = self.visible[a..=b].iter().map(|&i| self.entries[i].name.clone()).collect();
        } else if ctrl {
            if !self.selected.remove(&name) {
                self.selected.insert(name);
            }
            self.anchor = row;
        } else {
            self.selected = HashSet::from([name]);
            self.anchor = row;
        }
        self.cursor = row;
    }

    /// Goes to the next name that starts with what was typed.
    fn jump(&mut self, text: &str) {
        let count = self.visible.len();
        // A new letter, or the same one again, moves on; more letters may stay on this row.
        let first = text.chars().next().unwrap_or_default();
        let again = text.chars().all(|c| c == first);
        let (text, skip) = if again { (first.to_string(), 1) } else { (text.to_owned(), 0) };
        let skip = if self.selected.is_empty() { 0 } else { skip };
        let next = (0..count).map(|i| (self.cursor + skip + i) % count).find(|&r| self.row(r).is_some_and(|e| e.lower.starts_with(&text)));
        if let Some(row) = next {
            self.select(row, false, false);
            self.scroll_to_cursor = true;
        }
    }

    /// In the order on screen, for numbering.
    fn selected_in_order(&self) -> Vec<PathBuf> {
        self.visible.iter().map(|&i| &self.entries[i].name).filter(|n| self.selected.contains(*n)).map(|n| self.path.join(n)).collect()
    }

    fn selected_paths(&self) -> Vec<PathBuf> {
        self.selected.iter().map(|n| self.path.join(n)).collect()
    }
}

pub fn name_of(path: &Path) -> String {
    match path.file_name() {
        Some(n) => n.to_string_lossy().into_owned(),
        None => path.display().to_string().trim_end_matches('\\').to_owned(),
    }
}

pub enum Act {
    Go(PathBuf),
    NewTab(PathBuf),
    SelectTab(usize),
    CloseTab(usize),
    Back,
    Forward,
    Up,
    Refresh,
    /// Turn whole-drive search on or off.
    Search(bool),
    /// Same, keeping what was typed: only this folder, this drive, or all drives.
    Scope(Option<bool>),
    /// Narrow the search to a kind, size or age.
    Only(Only),
    /// Turn the space finder on or off.
    Space(bool),
    /// The biggest files on this drive.
    Biggest,
    /// Open or close a folder in the tree on the left.
    Branch(PathBuf),
    /// The search text changed.
    Query,
    /// Go to the folder a search result is in.
    Reveal(PathBuf),
    Sort(SortBy),
    Open,
    Copy,
    Cut,
    Paste,
    Undo,
    Redo,
    Delete,
    /// Show or hide hidden files.
    Hidden,
    /// Edit the path as text, and where that leads.
    TypePath,
    Typed(String),
    NewFile,
    RenameMany(String),
    Properties,
    OpenWith,
    CopyPath,
    /// Grid or list.
    Grid(bool),
    Preview,
    Dark,
    /// Pin a folder to the sidebar, or take it off.
    Pin(PathBuf),
    /// Count how big the selected folders are.
    Measure,
    RecycleBin,
    /// List the folders in this one, for the menu in the path bar.
    LookInside(PathBuf),
    Zip,
    Unzip,
    Terminal,
    /// The menu Explorer shows.
    FullMenu,
    Rename,
    NewFolder,
    /// Drag the selected files out of the window.
    Drag,
}

enum Msg {
    Listed { tab: u64, load: u64, took: Duration, result: Result<Vec<Entry>, String>, total: usize },
    /// Whether the drive was read just now; else this is the list of an earlier run.
    Indexed(PathBuf, Arc<search::Index>, bool),
    Changed(PathBuf, search::Changes),
    /// Something in the folder this tab shows changed.
    Touched(u64),
    Dropped(drag::Dropped),
    /// A copy, move or delete ended; the word names it for undo.
    Done(&'static str, Report),
    /// An undo ended; the report holds what is still to be put back.
    /// The moves are what was undone.
    Undone(&'static str, fileop::Moves, Report),
    Redone(&'static str, Report),
    /// A typed path, for a tab: the full path and whether it is a folder.
    Typed(u64, Result<(PathBuf, bool), String>),
    /// A zip or folder was made, for this tab to show.
    Made(u64, Result<PathBuf, String>),
    Space(HashMap<PathBuf, (u64, u64)>),
    Measured(PathBuf, u64),
    /// A folder in the tree: how many items it has and, if it is open, its folders. None if it is gone.
    Branch(PathBuf, Option<usize>, Vec<PathBuf>),
    /// The folders in a folder, for the menu in the path bar.
    Inside(PathBuf, Vec<PathBuf>),
    Failed(String),
}

pub struct App {
    tabs: Vec<Tab>,
    active: usize,
    next_id: u64,
    set: Settings,
    /// Where `set` is kept, and what is in there now. No file in tests.
    kept: (Option<PathBuf>, Settings),
    /// Dark or light as the frosted glass last got it.
    glass_dark: bool,
    thumbs: thumbs::Thumbs,
    /// Counted folder sizes; None while counting.
    sizes: HashMap<PathBuf, Option<u64>>,
    /// Free and total bytes per drive.
    space: HashMap<PathBuf, (u64, u64)>,
    /// The tree on the left: open folders with the folders in them, and how many items each has.
    tree: HashMap<PathBuf, Vec<PathBuf>>,
    counts: HashMap<PathBuf, usize>,
    side_scroll: f32,
    side_height: f32,
    /// Files cut here, shown faded while the clipboard is still at this version.
    cut: (Vec<PathBuf>, u32),
    /// What Ctrl+Z puts back, latest last: a word for it, and the moves it made.
    undo: Vec<(&'static str, fileop::Moves)>,
    /// What Ctrl+Y does again, in the same form.
    redo: Vec<(&'static str, fileop::Moves)>,
    undoing: bool,
    renaming: Option<(PathBuf, String)>,
    /// Files to rename together, and the pattern for it.
    renaming_many: Option<(Vec<PathBuf>, String)>,
    typing_path: Option<String>,
    /// Letters typed to jump to a file, and when the last one was.
    jump: (String, Instant),
    /// How many zips are being made or read.
    zipping: usize,
    refreshes: u32,
    /// What the menu in the path bar shows; None while reading.
    inside: (PathBuf, Option<Vec<PathBuf>>),
    /// Frames until Windows' menu opens. It stops drawing here, so ours must be gone first.
    full_menu_in: u8,
    toast: Option<(String, Instant)>,
    places: Vec<(&'static str, char, PathBuf)>,
    drives: Vec<PathBuf>,
    /// Per drive; None while its first index is being built.
    indexes: HashMap<PathBuf, Option<Arc<search::Index>>>,
    indexing: HashSet<PathBuf>,
    folders: watch::Folders,
    zones: drag::SharedZones,
    hwnd: isize,
    focus_filter: bool,
    had_focus: bool,
    frosted: bool,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
}

impl App {
    #[cfg(test)]
    fn new(ctx: &egui::Context, start: Option<PathBuf>, frosted: bool) -> Self {
        App::with(ctx, start, frosted, Settings::default())
    }

    /// Opens `start`, or else the tabs from last time.
    fn with(ctx: &egui::Context, start: Option<PathBuf>, frosted: bool, set: Settings) -> Self {
        ui::setup(ctx);
        ui::set_dark(ctx, set.dark as u8 as f32);
        ui::set_motion(ctx, false);
        let places: Vec<_> = [
            ("Home", '\u{E80F}', &sh::FOLDERID_Profile),
            ("Desktop", '\u{E7F4}', &sh::FOLDERID_Desktop),
            ("Documents", '\u{E8A5}', &sh::FOLDERID_Documents),
            ("Downloads", '\u{E896}', &sh::FOLDERID_Downloads),
            ("Pictures", '\u{E8B9}', &sh::FOLDERID_Pictures),
            ("Music", '\u{EC4F}', &sh::FOLDERID_Music),
            ("Videos", '\u{E714}', &sh::FOLDERID_Videos),
        ]
        .into_iter()
        .filter_map(|(n, icon, id)| Some((n, icon, ops::known_folder(id)?)))
        .collect();
        let (tx, rx) = channel();
        let (mut starts, active) = match start {
            Some(start) => (vec![start], 0),
            None => (set.tabs.clone(), set.active),
        };
        if starts.is_empty() {
            starts.push(places.first().map_or_else(|| "C:\\".into(), |p| p.2.clone()));
        }
        let mut app = App {
            tabs: vec![],
            active: 0,
            next_id: 0,
            kept: (None, set.clone()),
            set,
            glass_dark: false,
            thumbs: Default::default(),
            sizes: HashMap::new(),
            space: HashMap::new(),
            tree: HashMap::new(),
            counts: HashMap::new(),
            side_scroll: 0.0,
            side_height: 0.0,
            cut: (vec![], 0),
            undo: vec![],
            redo: vec![],
            undoing: false,
            renaming: None,
            renaming_many: None,
            typing_path: None,
            jump: (String::new(), Instant::now()),
            zipping: 0,
            refreshes: 0,
            inside: Default::default(),
            full_menu_in: 0,
            toast: None,
            places,
            drives: ops::drives(),
            indexes: HashMap::new(),
            indexing: HashSet::new(),
            folders: Default::default(),
            zones: Default::default(),
            hwnd: 0,
            focus_filter: false,
            had_focus: true,
            frosted,
            tx,
            rx,
        };
        starts.into_iter().for_each(|path| app.new_tab(ctx, path));
        app.active = active.min(app.tabs.len() - 1);
        app.look_at_drives(ctx);
        app.grow_all(ctx);
        app
    }

    fn accept_files(&mut self, cc: &eframe::CreationContext<'_>) {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        let Ok(RawWindowHandle::Win32(window)) = cc.window_handle().map(|h| h.as_raw()) else { return };
        self.hwnd = window.hwnd.get();
        let (tx, ctx) = (self.tx.clone(), cc.egui_ctx.clone());
        let accepted = drag::accept(self.hwnd, self.zones.clone(), move |dropped| {
            if let Some(d) = dropped {
                let _ = tx.send(Msg::Dropped(d));
            }
            ctx.request_repaint();
        });
        if let Err(e) = accepted {
            self.say(format!("Dropping files here won't work: {}", e.message()));
        }
    }

    fn new_tab(&mut self, ctx: &egui::Context, path: PathBuf) {
        self.next_id += 1;
        self.tabs.push(Tab {
            id: self.next_id,
            path,
            back: vec![],
            forward: vec![],
            entries: vec![],
            visible: vec![],
            filter: String::new(),
            search: false,
            roots: vec![],
            only: Only::default(),
            space: false,
            total: 0,
            stale: false,
            listed: Instant::now(),
            reveal: None,
            hidden: self.set.hidden,
            selected: HashSet::new(),
            cursor: 0,
            anchor: 0,
            scroll_to_cursor: false,
            scroll: 0.0,
            columns: 1,
            entered: 0,
            from: egui::vec2(0.0, 10.0),
            load: 0,
            loading: false,
            took: Duration::ZERO,
            error: None,
        });
        self.active = self.tabs.len() - 1;
        self.reload(ctx, self.active);
    }

    fn reload(&mut self, ctx: &egui::Context, index: usize) {
        let tab = &mut self.tabs[index];
        tab.load += 1;
        tab.loading = true;
        tab.stale = false;
        let (id, load, path) = (tab.id, tab.load, tab.path.clone());
        let (sort, desc, tx, ctx) = (self.set.sort, self.set.descending, self.tx.clone(), ctx.clone());
        if tab.search {
            // Without any index yet, the tab stays "loading" until Msg::Indexed.
            let ready: Vec<_> = tab.roots.iter().filter_map(|r| self.indexes.get(r)?.clone()).collect();
            if ready.is_empty() {
                return;
            }
            let (query, only) = (tab.filter.clone(), tab.only);
            std::thread::spawn(move || {
                let start = Instant::now();
                let (paths, total) = search::find(&ready, &query, only);
                let gone = paths.len();
                let mut entries = ops::found_all(paths);
                only.check(&mut entries);
                let total = total - (gone - entries.len());
                let _ = tx.send(Msg::Listed { tab: id, load, took: start.elapsed(), result: Ok(entries), total });
                ctx.request_repaint();
            });
            return;
        }
        let folders = self.folders.clone();
        let space = tab.space.then(|| self.indexes.get(tab.root()).cloned().flatten());
        std::thread::spawn(move || {
            let changed = {
                let (tx, ctx) = (tx.clone(), ctx.clone());
                move |tab| {
                    let _ = tx.send(Msg::Touched(tab));
                    ctx.request_repaint();
                }
            };
            folders.follow(id, load, &path, changed);
            let start = Instant::now();
            let result = ops::list(&path).map_err(|e| e.to_string()).map(|mut e| {
                if let Some(index) = space {
                    let inside = index.map(|i| i.space(&path)).unwrap_or_default();
                    for e in e.iter_mut().filter(|e| e.is_dir) {
                        e.size = inside.get(&e.label).copied().unwrap_or(0);
                    }
                    e.sort_by_key(|e| std::cmp::Reverse(e.size));
                } else {
                    ops::sort(&mut e, sort, desc);
                }
                e
            });
            let _ = tx.send(Msg::Listed { tab: id, load, took: start.elapsed(), result, total: 0 });
            ctx.request_repaint();
        });
    }

    /// Reads a drive in the background, unless its index is still good. Old results
    /// stay usable meanwhile.
    fn index(&mut self, ctx: &egui::Context, root: PathBuf, force: bool) {
        // When Windows can't report changes, a minute between reads keeps the PC usable.
        let good = matches!(self.indexes.get(&root), Some(Some(i)) if i.whole && (i.current() || i.built.elapsed() < Duration::from_secs(60)));
        if (good && !force) || !self.indexing.insert(root.clone()) {
            return;
        }
        let first = self.indexes.entry(root.clone()).or_default().is_none();
        let list = self.kept.0.as_ref().and_then(|_| Settings::list(&root));
        let (tx, ctx) = (self.tx.clone(), ctx.clone());
        std::thread::spawn(move || {
            let changed = {
                let (tx, ctx, root) = (tx.clone(), ctx.clone(), root.clone());
                move |c| {
                    let _ = tx.send(Msg::Changed(root.clone(), c));
                    ctx.request_repaint();
                }
            };
            // What an earlier run saw can be searched while the drive is read again.
            if first && let Some(old) = list.as_ref().and_then(|l| search::Index::load(l)) {
                let _ = tx.send(Msg::Indexed(root.clone(), Arc::new(old), false));
                ctx.request_repaint();
            }
            let index = Arc::new(search::Index::build(&root, changed));
            let _ = tx.send(Msg::Indexed(root, index.clone(), true));
            ctx.request_repaint();
            // If it can't be saved, the next run just waits for the drive.
            if index.whole && let Some(list) = list {
                let _ = index.save(&list);
            }
        });
    }

    /// Points the search of the tab in front at its drives.
    fn search_in(&mut self, ctx: &egui::Context, force: bool) {
        let tab = &mut self.tabs[self.active];
        tab.roots = if self.set.all_drives { ops::local_drives() } else { vec![tab.root().to_path_buf()] };
        for root in tab.roots.clone() {
            self.index(ctx, root, force);
        }
    }

    /// Reads the drive of the tab in front for the space finder, again if that was long ago.
    fn measure_drive(&mut self, ctx: &egui::Context, force: bool) {
        let root = self.tabs[self.active].root().to_path_buf();
        if ops::local_drives().contains(&root) {
            let force = force || self.old(&root);
            self.index(ctx, root, force);
        } else {
            self.tabs[self.active].space = false;
            self.say("The space finder only works on drives in this PC".into());
        }
    }

    /// Sizes of files that grew are only seen when the drive is read.
    fn old(&self, root: &Path) -> bool {
        matches!(self.indexes.get(root), Some(Some(i)) if i.built.elapsed() > Duration::from_secs(600))
    }

    /// Looks again at the folders in the tree on the left.
    fn grow_all(&self, ctx: &egui::Context) {
        let tops = self.places.iter().map(|p| &p.2).chain(&self.set.pins).chain(self.tree.keys());
        self.grow(ctx, tops.cloned().collect());
    }

    fn grow(&self, ctx: &egui::Context, paths: Vec<PathBuf>) {
        let (tx, ctx, hidden) = (self.tx.clone(), ctx.clone(), self.set.hidden);
        let open: HashSet<PathBuf> = paths.iter().filter(|p| self.tree.contains_key(*p)).cloned().collect();
        std::thread::spawn(move || {
            let look = |path: &Path| ops::list(path).ok().map(|mut all| {
                all.retain(|e| hidden || !e.hidden);
                all
            });
            for path in paths {
                let all = look(&path);
                let count = all.as_ref().map(Vec::len);
                let mut inside = all.filter(|_| open.contains(&path)).unwrap_or_default();
                inside.retain(|e| e.is_dir);
                ops::sort(&mut inside, SortBy::Name, false);
                let inside: Vec<_> = inside.into_iter().map(|e| path.join(e.name)).collect();
                let _ = tx.send(Msg::Branch(path, count, inside.clone()));
                ctx.request_repaint();
                for path in inside {
                    // One that is open itself has its own turn.
                    if !open.contains(&path) && let Some(all) = look(&path) {
                        let _ = tx.send(Msg::Branch(path, Some(all.len()), vec![]));
                    }
                }
                ctx.request_repaint();
            }
        });
    }

    fn look_at_drives(&mut self, ctx: &egui::Context) {
        self.drives = ops::drives();
        let (drives, tx, ctx) = (self.drives.clone(), self.tx.clone(), ctx.clone());
        // A sleeping disk takes seconds to answer.
        std::thread::spawn(move || {
            let space = drives.into_iter().filter_map(|d| Some((d.clone(), ops::space(&d)?))).collect();
            let _ = tx.send(Msg::Space(space));
            ctx.request_repaint();
        });
    }

    fn remember(&mut self) {
        self.set.tabs = self.tabs.iter().map(|t| t.path.clone()).collect();
        self.set.active = self.active;
        if let Some(file) = &self.kept.0
            && self.set != self.kept.1
        {
            // Not worth bothering anyone with; the next change tries again.
            let _ = self.set.save(file);
            self.kept.1 = self.set.clone();
        }
    }

    fn reload_all(&mut self, ctx: &egui::Context) {
        self.look_at_drives(ctx);
        self.grow_all(ctx);
        for i in 0..self.tabs.len() {
            self.reload(ctx, i);
        }
    }

    /// Points the active tab at another folder. The old rows go at once, so an
    /// action can never combine the new folder with names from the old one.
    fn show(&mut self, ctx: &egui::Context, path: PathBuf) -> PathBuf {
        let tab = &mut self.tabs[self.active];
        let old = std::mem::replace(&mut tab.path, path);
        tab.from = if tab.path.starts_with(&old) {
            egui::vec2(28.0, 0.0)
        } else if old.starts_with(&tab.path) {
            egui::vec2(-28.0, 0.0)
        } else {
            egui::vec2(0.0, 10.0)
        };
        tab.entries.clear();
        tab.visible.clear();
        tab.selected.clear();
        tab.filter.clear();
        tab.search = false;
        tab.only = Only::default();
        tab.reveal = None;
        tab.error = None;
        if tab.space {
            self.measure_drive(ctx, false);
        }
        let tab = &mut self.tabs[self.active];
        (tab.cursor, tab.anchor, tab.scroll_to_cursor) = (0, 0, true);
        self.reload(ctx, self.active);
        old
    }

    fn background(&self, ctx: &egui::Context, what: &'static str, work: impl FnOnce() -> Report + Send + 'static) {
        let (tx, ctx) = (self.tx.clone(), ctx.clone());
        ops::in_background(move || {
            let _ = tx.send(Msg::Done(what, work()));
            ctx.request_repaint();
        });
    }

    /// Remembers something for undo.
    fn did(&mut self, what: &'static str, moves: fileop::Moves) {
        if !moves.is_empty() {
            self.undo.push((what, moves));
            self.redo.clear();
        }
    }

    fn say(&mut self, text: String) {
        self.toast = Some((text, Instant::now()));
    }

    fn receive(&mut self, ctx: &egui::Context) {
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                Msg::Listed { tab, load, took, result, total } => {
                    let Some(tab) = self.tabs.iter_mut().find(|t| t.id == tab && t.load == load) else { continue };
                    tab.loading = false;
                    tab.listed = Instant::now();
                    // Rows may shift, so the keyboard position follows its file.
                    let at = tab.row(tab.cursor).map(|e| e.name.clone());
                    tab.took = took;
                    tab.total = total;
                    match result {
                        Ok(entries) => {
                            tab.entered += (tab.entries.is_empty() && !tab.search) as u32;
                            tab.entries = entries;
                            tab.error = None;
                        }
                        Err(e) => {
                            tab.entries.clear();
                            tab.error = Some(e);
                            // The drive itself may be gone.
                            self.drives = ops::drives();
                        }
                    }
                    if !tab.selected.is_empty() {
                        let selected = std::mem::take(&mut tab.selected);
                        let kept = tab.entries.iter().filter(|e| selected.contains(&e.name));
                        tab.selected = kept.map(|e| e.name.clone()).collect();
                    }
                    tab.apply_filter();
                    if let Some(row) = (0..tab.visible.len()).find(|&r| tab.row(r).map(|e| &e.name) == at.as_ref()) {
                        (tab.cursor, tab.anchor) = (row, row);
                    }
                    if let Some(name) = tab.reveal.take()
                        && let Some(row) = (0..tab.visible.len()).find(|&r| tab.row(r).is_some_and(|e| e.name == name))
                    {
                        tab.select(row, false, false);
                        tab.scroll_to_cursor = true;
                    }
                    // The tree shows the same folder, so it follows.
                    if !tab.search && tab.error.is_none() {
                        let path = tab.path.clone();
                        let count = tab.entries.iter().filter(|e| tab.hidden || !e.hidden).count();
                        let changed = self.counts.insert(path.clone(), count) != Some(count);
                        if changed && self.tree.contains_key(&path) {
                            self.grow(ctx, vec![path]);
                        }
                    }
                }
                Msg::Indexed(root, index, done) => {
                    if done {
                        self.indexing.remove(&root);
                    }
                    let first = self.indexes.insert(root.clone(), Some(index)).flatten().is_none();
                    for i in 0..self.tabs.len() {
                        let tab = &mut self.tabs[i];
                        if tab.search && tab.roots.contains(&root) {
                            // Results already on screen must not move under a click.
                            match tab.entries.is_empty() {
                                true => self.reload(ctx, i),
                                false => tab.stale = true,
                            }
                        } else if tab.space && tab.root() == root {
                            match first {
                                true => self.reload(ctx, i),
                                false => tab.stale = true,
                            }
                        }
                    }
                }
                Msg::Changed(root, changes) => {
                    let mut searching = false;
                    for tab in self.tabs.iter_mut().filter(|t| t.space && !t.search && t.root() == root) {
                        searching = true;
                        tab.stale = true;
                    }
                    for tab in self.tabs.iter_mut().filter(|t| t.search && t.roots.contains(&root)) {
                        searching = true;
                        let query = tab.filter.to_lowercase();
                        let mut words = query.split_whitespace().peekable();
                        tab.stale |= words.peek().is_some()
                            && changes.iter().flatten().any(|name| words.clone().all(|w| name.contains(w)));
                    }
                    if changes.is_none() {
                        self.look_at_drives(ctx);
                    }
                    let letter = root.to_string_lossy().ends_with(":\\");
                    if changes.is_none() && letter && !self.drives.contains(&root) {
                        // Ejected. Its folder can't be shown either, and says so.
                        self.indexes.remove(&root);
                        for i in 0..self.tabs.len() {
                            if self.tabs[i].root() == root {
                                self.tabs[i].search = false;
                                self.tabs[i].filter.clear();
                                self.reload(ctx, i);
                            } else if self.tabs[i].search && self.tabs[i].roots.contains(&root) {
                                self.tabs[i].roots.retain(|r| *r != root);
                                self.reload(ctx, i);
                            }
                        }
                    } else if changes.is_none() && searching {
                        self.index(ctx, root, false);
                    }
                }
                Msg::Touched(id) => {
                    if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == id && !t.search) {
                        tab.stale = true;
                    }
                }
                Msg::Dropped(drag::Dropped { paths, to, cut }) => {
                    self.background(ctx, "move", move || if cut { fileop::move_to(&paths, &to) } else { fileop::copy(&paths, &to) });
                }
                Msg::Done(what, Report { result, moved }) => {
                    // Also after an error or cancel: some items may have moved by then.
                    self.did(what, moved);
                    if let Err(e) = result {
                        self.say(e);
                    }
                    self.reload_all(ctx);
                }
                Msg::Undone(what, done, Report { result, moved }) => {
                    self.undoing = false;
                    let back = done.len();
                    if !done.is_empty() {
                        self.redo.push((what, done));
                    }
                    self.say(match result {
                        Err(e) => format!("Could not undo the {what}: {e}"),
                        Ok(()) if back == 0 => format!("The {what} was not undone"),
                        Ok(()) if back == 1 => format!("Undid the {what} of 1 item"),
                        Ok(()) => format!("Undid the {what} of {back} items"),
                    });
                    if !moved.is_empty() {
                        self.undo.push((what, moved));
                    }
                    self.reload_all(ctx);
                }
                Msg::Redone(what, Report { result, moved }) => {
                    self.undoing = false;
                    self.say(match result {
                        Err(e) => format!("Could not redo the {what}: {e}"),
                        Ok(()) => format!("Did the {what} again"),
                    });
                    if !moved.is_empty() {
                        self.undo.push((what, moved));
                    }
                    self.reload_all(ctx);
                }
                Msg::Typed(tab, found) => match found {
                    Err(e) => self.say(e),
                    Ok(_) if self.tabs[self.active].id != tab => {}
                    Ok((path, true)) => self.act(ctx, Act::Go(path)),
                    Ok((path, false)) => self.act(ctx, Act::Reveal(path)),
                },
                Msg::Made(id, made) => {
                    self.zipping -= 1;
                    match made {
                        Err(e) => self.say(e),
                        Ok(path) => {
                            if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == id && Some(&*t.path) == path.parent() && !t.search) {
                                tab.reveal = path.file_name().map(Into::into);
                            }
                            self.say(format!("Made {}", name_of(&path)));
                            self.reload_all(ctx);
                        }
                    }
                }
                Msg::Space(space) => self.space = space,
                Msg::Branch(path, Some(count), inside) => {
                    if let Some(old) = self.tree.get_mut(&path) {
                        *old = inside;
                    }
                    self.counts.insert(path, count);
                }
                Msg::Branch(path, None, _) => {
                    self.tree.remove(&path);
                    self.counts.remove(&path);
                }
                Msg::Inside(path, folders) if path == self.inside.0 => self.inside.1 = Some(folders),
                Msg::Inside(..) => {}
                Msg::Measured(path, size) => drop(self.sizes.insert(path, Some(size))),
                Msg::Failed(e) => self.say(e),
            }
        }
    }

    /// Rereads folders and searches that changed, but never moves rows under an open
    /// menu or between the two clicks of a double click.
    fn refresh_stale(&mut self, ctx: &egui::Context) {
        const PAUSE: Duration = Duration::from_millis(500);
        for i in 0..self.tabs.len() {
            let tab = &self.tabs[i];
            // Adding up a drive for a tab nobody sees can wait.
            if !tab.stale || tab.loading || (tab.space && i != self.active) {
                continue;
            }
            // A slow folder that never stops changing must not be read nonstop.
            let pause = PAUSE.max(tab.took * 10) * if tab.space { 6 } else { 1 };
            let clicked = ctx.input(|i| i.pointer.time_since_last_click()) < PAUSE.as_secs_f32();
            if clicked || tab.listed.elapsed() < pause || egui::Popup::is_any_open(ctx) {
                ctx.request_repaint_after(if clicked { PAUSE } else { pause });
            } else {
                self.reload(ctx, i);
            }
        }
    }

    fn act(&mut self, ctx: &egui::Context, act: Act) {
        let tab = &mut self.tabs[self.active];
        match act {
            Act::Go(path) => {
                if tab.search && path == tab.path {
                    self.act(ctx, Act::Search(false));
                } else if path != tab.path {
                    let old = self.show(ctx, path);
                    let tab = &mut self.tabs[self.active];
                    tab.back.push(old);
                    tab.forward.clear();
                }
            }
            // The search is a view on top of the folder, so Back first returns to the folder.
            Act::Back if tab.search => self.act(ctx, Act::Search(false)),
            Act::Search(on) => {
                let text = if on { std::mem::take(&mut tab.filter) } else { String::new() };
                let only = tab.only;
                let path = tab.path.clone();
                self.show(ctx, path);
                if on {
                    let tab = &mut self.tabs[self.active];
                    (tab.search, tab.filter, tab.only) = (true, text, only);
                    let id = tab.id;
                    self.folders.leave(id);
                    self.search_in(ctx, false);
                    self.reload(ctx, self.active);
                    self.focus_filter = true;
                }
            }
            Act::Scope(None) => {
                let text = std::mem::take(&mut tab.filter);
                self.act(ctx, Act::Search(false));
                self.tabs[self.active].filter = text;
                self.focus_filter = true;
            }
            Act::Scope(Some(all)) => {
                self.set.all_drives = all;
                self.act(ctx, Act::Search(true));
            }
            Act::Query => self.reload(ctx, self.active),
            Act::Only(only) => {
                tab.only = only;
                (tab.cursor, tab.anchor, tab.scroll_to_cursor) = (0, 0, true);
                tab.selected.clear();
                if only.bigger > 0 || only.days > 0 {
                    for root in tab.roots.clone() {
                        let old = self.old(&root);
                        self.index(ctx, root, old);
                    }
                }
                self.reload(ctx, self.active);
            }
            Act::Space(on) => {
                tab.space = on;
                tab.entered += 1;
                (tab.cursor, tab.anchor, tab.scroll_to_cursor) = (0, 0, true);
                if on {
                    self.measure_drive(ctx, false);
                }
                self.reload(ctx, self.active);
            }
            Act::Biggest => {
                self.act(ctx, Act::Scope(Some(false)));
                self.act(ctx, Act::Only(Only { bigger: 100 << 20, ..Default::default() }));
            }
            Act::Branch(path) => {
                if self.tree.remove(&path).is_none() {
                    self.tree.insert(path.clone(), vec![]);
                    self.grow(ctx, vec![path]);
                }
            }
            Act::Reveal(path) => {
                if let Some(parent) = path.parent() {
                    self.act(ctx, Act::Go(parent.to_owned()));
                    self.tabs[self.active].reveal = path.file_name().map(Into::into);
                }
            }
            Act::Back => {
                if let Some(p) = tab.back.pop() {
                    let old = self.show(ctx, p);
                    self.tabs[self.active].forward.push(old);
                }
            }
            Act::Forward => {
                if let Some(p) = tab.forward.pop() {
                    let old = self.show(ctx, p);
                    self.tabs[self.active].back.push(old);
                }
            }
            Act::Up => {
                if let Some(p) = tab.path.parent().map(Path::to_owned) {
                    self.act(ctx, Act::Go(p));
                }
            }
            Act::NewTab(path) => self.new_tab(ctx, path),
            Act::SelectTab(i) => {
                let i = i.min(self.tabs.len() - 1);
                self.tabs[i].from = egui::vec2(if i < self.active { -28.0 } else { 28.0 }, 0.0);
                self.active = i;
            }
            Act::CloseTab(i) => {
                if self.tabs.len() == 1 {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    return;
                }
                let id = self.tabs.remove(i).id;
                self.folders.leave(id);
                if self.active > i || self.active == self.tabs.len() {
                    self.active -= 1;
                }
            }
            Act::Refresh => {
                self.refreshes += 1;
                if tab.search {
                    self.search_in(ctx, true);
                } else if tab.space {
                    self.measure_drive(ctx, true);
                }
                self.reload_all(ctx);
            }
            Act::Sort(by) => {
                self.set.descending = self.set.sort == by && !self.set.descending;
                self.set.sort = by;
                for tab in &mut self.tabs {
                    ops::sort(&mut tab.entries, by, self.set.descending);
                    tab.apply_filter();
                }
            }
            Act::Open => {
                let paths = tab.selected_paths();
                if let [path] = &paths[..]
                    && tab.entries.iter().any(|e| e.is_dir && tab.selected.contains(&e.name))
                {
                    return self.act(ctx, Act::Go(path.clone()));
                }
                if paths.len() > 10 {
                    return self.say("Select 10 items or fewer to open them together".into());
                }
                let (tx, ctx) = (self.tx.clone(), ctx.clone());
                ops::in_background(move || {
                    for p in paths {
                        if let Err(e) = ops::open(&p) {
                            let _ = tx.send(Msg::Failed(e.to_string()));
                            ctx.request_repaint();
                        }
                    }
                });
            }
            Act::Copy | Act::Cut => {
                let paths = tab.selected_paths();
                if !paths.is_empty() {
                    let cut = matches!(act, Act::Cut);
                    match ops::clip_write(&paths, cut) {
                        Ok(()) => self.cut = (if cut { paths } else { vec![] }, ops::clip_version()),
                        Err(e) => self.say(e.to_string()),
                    }
                }
            }
            // The folder it would go to isn't the one on screen.
            Act::Paste if tab.search => self.say("Open a folder first, then paste".into()),
            Act::Paste => {
                let to = tab.path.clone();
                let version = ops::clip_version();
                let (from, cut) = match ops::clip_read() {
                    Ok((from, _)) if from.is_empty() => return self.say("There are no files to paste".into()),
                    Ok(clip) => clip,
                    Err(e) => return self.say(e.to_string()),
                };
                if cut && from.iter().all(|p| p.parent() == Some(&to)) {
                    return;
                }
                self.background(ctx, "move", move || {
                    if !cut {
                        return fileop::copy(&from, &to);
                    }
                    let report = fileop::move_to(&from, &to);
                    if report.result.is_ok() {
                        ops::clip_clear(version);
                    }
                    report
                });
            }
            Act::Delete => {
                let paths = tab.selected_paths();
                if !paths.is_empty() {
                    self.background(ctx, "delete", move || fileop::recycle(&paths));
                }
            }
            // One at a time: each undo relies on the one after it being finished.
            Act::Undo if self.undoing => {}
            Act::Undo => match self.undo.pop() {
                None => self.say("Nothing to undo".into()),
                Some((what, moves)) => {
                    self.undoing = true;
                    let (tx, ctx) = (self.tx.clone(), ctx.clone());
                    ops::in_background(move || {
                        let report = fileop::put_back(moves.clone());
                        let back = |m: &(PathBuf, PathBuf)| !report.moved.contains(m) && std::fs::symlink_metadata(&m.0).is_ok();
                        let done = moves.into_iter().filter(back).collect();
                        let _ = tx.send(Msg::Undone(what, done, report));
                        ctx.request_repaint();
                    });
                }
            },
            Act::Redo if self.undoing => {}
            Act::Redo => match self.redo.pop() {
                None => self.say("Nothing to redo".into()),
                Some((what, moves)) => {
                    self.undoing = true;
                    let (tx, ctx) = (self.tx.clone(), ctx.clone());
                    ops::in_background(move || {
                        let report = if what == "delete" {
                            fileop::recycle(&moves.into_iter().map(|m| m.0).collect::<Vec<_>>())
                        } else {
                            fileop::again(moves)
                        };
                        let _ = tx.send(Msg::Redone(what, report));
                        ctx.request_repaint();
                    });
                }
            },
            Act::Hidden => {
                self.set.hidden = !self.set.hidden;
                for tab in &mut self.tabs {
                    tab.hidden = self.set.hidden;
                    // Never leave files selected that can't be seen.
                    tab.selected.clear();
                    tab.apply_filter();
                }
                self.grow_all(ctx);
            }
            Act::TypePath => self.typing_path = Some(tab.path.display().to_string()),
            Act::Typed(text) => {
                let (id, path) = (tab.id, ops::typed_path(&text, &tab.path));
                let (tx, ctx) = (self.tx.clone(), ctx.clone());
                // A network path can take long to answer.
                std::thread::spawn(move || {
                    let found = std::fs::metadata(&path).map(|m| (path.clone(), m.is_dir()));
                    let _ = tx.send(Msg::Typed(id, found.map_err(|e| format!("{}: {e}", path.display()))));
                    ctx.request_repaint();
                });
            }
            Act::Properties => {
                let mut paths = tab.selected_paths();
                if paths.is_empty() {
                    paths.push(tab.path.clone());
                }
                if let Err(e) = shell::properties(&paths) {
                    self.say(e.message());
                }
            }
            Act::OpenWith => {
                if let [path] = &tab.selected_paths()[..] {
                    let path = path.clone();
                    ops::in_background(move || drop(shell::open_with(&path)));
                }
            }
            Act::CopyPath => {
                let mut paths = tab.selected_in_order();
                if paths.is_empty() {
                    paths.push(tab.path.clone());
                }
                let lines: Vec<_> = paths.iter().map(|p| format!("\"{}\"", p.display())).collect();
                ctx.copy_text(lines.join("\r\n"));
                self.say(if lines.len() == 1 { "Path copied".into() } else { format!("{} paths copied", lines.len()) });
            }
            Act::Grid(on) => {
                self.set.grid = on;
                self.tabs.iter_mut().for_each(|t| (t.scroll_to_cursor, t.from) = (true, egui::vec2(0.0, 10.0)));
            }
            Act::Preview => self.set.preview = !self.set.preview,
            Act::Dark => self.set.dark = !self.set.dark,
            Act::LookInside(path) => {
                self.inside = (path.clone(), None);
                let (tx, ctx, hidden) = (self.tx.clone(), ctx.clone(), self.set.hidden);
                std::thread::spawn(move || {
                    let mut all = ops::list(&path).unwrap_or_default();
                    all.retain(|e| e.is_dir && (hidden || !e.hidden));
                    ops::sort(&mut all, SortBy::Name, false);
                    let _ = tx.send(Msg::Inside(path.clone(), all.into_iter().map(|e| path.join(e.name)).collect()));
                    ctx.request_repaint();
                });
            }
            Act::Pin(path) => {
                let before = self.set.pins.len();
                self.set.pins.retain(|p| *p != path);
                if self.set.pins.len() == before {
                    self.set.pins.push(path);
                }
            }
            Act::Measure => {
                let dirs = tab.entries.iter().filter(|e| e.is_dir && tab.selected.contains(&e.name));
                for path in dirs.map(|e| tab.path.join(&e.name)).collect::<Vec<_>>() {
                    self.sizes.insert(path.clone(), None);
                    let (tx, ctx) = (self.tx.clone(), ctx.clone());
                    std::thread::spawn(move || {
                        let size = ops::folder_size(&path);
                        let _ = tx.send(Msg::Measured(path, size));
                        ctx.request_repaint();
                    });
                }
            }
            Act::RecycleBin => {
                if let Err(e) = ops::open(Path::new("shell:RecycleBinFolder")) {
                    self.say(e.to_string());
                }
            }
            Act::Zip | Act::Unzip => {
                let (id, paths) = (tab.id, tab.selected_in_order());
                let jobs = if let Act::Zip = act { vec![paths] } else { paths.into_iter().map(|p| vec![p]).collect() };
                self.zipping += jobs.len();
                let (tx, ctx, zip) = (self.tx.clone(), ctx.clone(), matches!(act, Act::Zip));
                std::thread::spawn(move || {
                    for job in jobs {
                        let made = if zip { archive::pack(&job) } else { archive::unpack(&job[0]) };
                        let _ = tx.send(Msg::Made(id, made.map_err(|e| e.to_string())));
                        ctx.request_repaint();
                    }
                });
            }
            Act::Terminal => {
                if let Err(e) = ops::terminal(&tab.path) {
                    self.say(e.to_string());
                }
            }
            // This frame, one without our menu, and the one it opens in.
            Act::FullMenu => self.full_menu_in = 3,
            Act::RenameMany(pattern) => {
                let Some((paths, _)) = self.renaming_many.take() else { return };
                let mut moves = vec![];
                for (path, name) in ops::new_names(&paths, &pattern) {
                    match ops::rename(&path, &name) {
                        Ok(new) => moves.push((path, new)),
                        Err(e) => {
                            self.say(format!("Stopped at {}: {e}", name_of(&path)));
                            break;
                        }
                    }
                }
                // Undone last first, as a name may have become free only along the way.
                moves.reverse();
                self.did("rename", moves);
                self.reload_all(ctx);
            }
            Act::Drag => {
                let paths = tab.selected_paths();
                if let Err(e) = drag::out(self.hwnd, &paths) {
                    self.say(e.message());
                }
            }
            Act::Rename => {
                if let [path] = &tab.selected_paths()[..] {
                    self.renaming = Some((path.clone(), name_of(path)));
                } else if !tab.selected.is_empty() {
                    self.renaming_many = Some((tab.selected_in_order(), "* #".into()));
                }
            }
            Act::NewFolder | Act::NewFile => match if let Act::NewFile = act { ops::new_file(&tab.path) } else { ops::new_folder(&tab.path) } {
                Ok(path) => {
                    tab.filter.clear();
                    tab.search = false;
                    tab.selected = path.file_name().map(Into::into).into_iter().collect();
                    self.renaming = Some((path.clone(), name_of(&path)));
                    self.reload_all(ctx);
                }
                Err(e) => self.say(e.to_string()),
            },
        }
    }

    fn keys(&mut self, ctx: &egui::Context, acts: &mut Vec<Act>) {
        use egui::{Key, Modifiers as M};
        let hit = |m, k| ctx.input_mut(|i| i.consume_key(m, k));
        let dialog = self.renaming.is_some() || self.renaming_many.is_some();
        let typing = dialog || ctx.memory(|m| m.focused()).is_some();
        if hit(M::CTRL | M::SHIFT, Key::C) && !typing { acts.push(Act::CopyPath) }
        for (key, act, text) in [
            (Key::C, Act::Copy, egui::ViewportCommand::RequestCopy),
            (Key::X, Act::Cut, egui::ViewportCommand::RequestCut),
            (Key::V, Act::Paste, egui::ViewportCommand::RequestPaste),
        ] {
            if hit(M::CTRL, key) {
                if typing { ctx.send_viewport_cmd(text) } else { acts.push(act) }
            }
        }
        if dialog {
            return;
        }
        if hit(M::CTRL, Key::L) || hit(M::ALT, Key::D) { acts.push(Act::TypePath) }
        if hit(M::CTRL, Key::H) { acts.push(Act::Hidden) }
        if hit(M::CTRL, Key::Num1) { acts.push(Act::Grid(false)) }
        if hit(M::CTRL, Key::Num2) { acts.push(Act::Grid(true)) }
        if hit(M::CTRL, Key::D) { acts.push(Act::Dark) }
        if hit(M::CTRL | M::SHIFT, Key::N) { acts.push(Act::NewFolder) }
        if hit(M::CTRL | M::SHIFT, Key::Tab) { acts.push(Act::SelectTab(self.active.checked_sub(1).unwrap_or(usize::MAX))) }
        if hit(M::CTRL, Key::Tab) { acts.push(Act::SelectTab((self.active + 1) % self.tabs.len())) }
        let tab_path = self.tabs[self.active].path.clone();
        if hit(M::CTRL, Key::T) { acts.push(Act::NewTab(tab_path)) }
        if hit(M::CTRL, Key::W) { acts.push(Act::CloseTab(self.active)) }
        if hit(M::CTRL | M::SHIFT, Key::F) { acts.push(Act::Search(true)) }
        if hit(M::CTRL, Key::F) { self.focus_filter = true }
        if hit(M::ALT, Key::ArrowLeft) { acts.push(Act::Back) }
        if hit(M::ALT, Key::ArrowRight) { acts.push(Act::Forward) }
        if hit(M::ALT, Key::ArrowUp) { acts.push(Act::Up) }
        if hit(M::NONE, Key::F5) { acts.push(Act::Refresh) }
        // The rest would steal typing from a text field or menu.
        if typing || egui::Popup::is_any_open(ctx) {
            return;
        }
        let tab = &mut self.tabs[self.active];
        if hit(M::NONE, Key::Backspace) { acts.push(Act::Back) }
        if hit(M::ALT, Key::Enter) { acts.push(Act::Properties) }
        if hit(M::NONE, Key::Enter) { acts.push(Act::Open) }
        if hit(M::CTRL | M::SHIFT, Key::Z) || hit(M::CTRL, Key::Y) { acts.push(Act::Redo) }
        if hit(M::CTRL, Key::Z) { acts.push(Act::Undo) }
        if hit(M::NONE, Key::F2) { acts.push(Act::Rename) }
        if hit(M::NONE, Key::Delete) { acts.push(Act::Delete) }
        if hit(M::NONE, Key::Escape) { tab.selected.clear() }
        if hit(M::CTRL, Key::A) {
            tab.selected = tab.visible.iter().map(|&i| tab.entries[i].name.clone()).collect();
        }
        let typed: String = ctx.input(|i| i.events.iter().filter_map(|e| match e {
            egui::Event::Text(t) => Some(t.to_lowercase()),
            _ => None,
        }).collect());
        if self.jump.1.elapsed() > Duration::from_secs(1) {
            self.jump.0.clear();
        }
        if typed == " " && self.jump.0.is_empty() {
            acts.push(Act::Preview);
        } else if !typed.is_empty() {
            self.jump = (std::mem::take(&mut self.jump.0) + &typed, Instant::now());
            tab.jump(&self.jump.0);
        }
        let line = tab.columns as isize;
        let side = (line > 1) as isize;
        for (key, step) in [(Key::ArrowLeft, -side), (Key::ArrowRight, side), (Key::ArrowUp, -line), (Key::ArrowDown, line), (Key::PageUp, -15), (Key::PageDown, 15), (Key::Home, isize::MIN), (Key::End, isize::MAX)] {
            for shift in [true, false] {
                if step != 0 && hit(if shift { M::SHIFT } else { M::NONE }, key) && !tab.visible.is_empty() {
                    let last = tab.visible.len() - 1;
                    let row = if tab.selected.is_empty() && step.unsigned_abs() <= tab.columns { tab.cursor } else { tab.cursor.saturating_add_signed(step).min(last) };
                    tab.select(row, false, shift);
                    tab.scroll_to_cursor = true;
                }
            }
        }
    }
}

impl eframe::App for App {
    fn clear_color(&self, _: &egui::Visuals) -> [f32; 4] {
        if self.frosted { [0.0; 4] } else if self.set.dark { [0.12, 0.13, 0.16, 1.0] } else { [0.80, 0.86, 0.95, 1.0] }
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        if self.frosted && self.glass_dark != self.set.dark {
            self.glass_dark = self.set.dark;
            let _ = window_vibrancy::apply_acrylic(&*frame, Some(glass(self.set.dark)));
            // Windows 11 ignores the tint and goes by the window's theme, else its own.
            shell::set_dark(self.hwnd, self.set.dark);
        }
        if ui.input(|i| i.events.contains(&egui::Event::WindowFocused(true))) {
            shell::find_mouse(self.hwnd);
            ui::set_motion(ui.ctx(), shell::animations_on());
            // Other apps may have changed folders that no tab shows.
            self.grow_all(ui.ctx());
        }
        self.update(ui);
        if self.full_menu_in > 0 {
            self.full_menu_in -= 1;
            ui.ctx().request_repaint();
            if self.full_menu_in == 0 {
                let tab = &self.tabs[self.active];
                let mut paths = tab.selected_paths();
                if paths.is_empty() {
                    paths.push(tab.path.clone());
                }
                if let Err(e) = shell::full_menu(self.hwnd, &paths) {
                    self.say(e.message());
                }
            }
        }
    }

    fn on_exit(&mut self, _: Option<&eframe::glow::Context>) {
        self.remember();
    }
}

impl App {
    fn update(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        self.receive(&ctx);
        self.refresh_stale(&ctx);
        // Picks up changes made in other apps while this window was in the background.
        let focus = ctx.input(|i| i.focused);
        if focus && !self.had_focus {
            self.reload_all(&ctx);
        }
        self.had_focus = focus;
        let mut acts = vec![];
        self.keys(&ctx, &mut acts);
        self.draw(ui, &mut acts);
        let (size, normal) = ctx.input(|i| (i.content_rect().size(), !i.viewport().maximized.unwrap_or(false) && !i.viewport().minimized.unwrap_or(false)));
        if normal {
            self.set.size = size.into();
        }
        if !acts.is_empty() {
            for a in acts {
                self.act(&ctx, a);
            }
            self.remember();
        }
    }
}

/// The tint of the frosted glass.
fn glass(dark: bool) -> window_vibrancy::Color {
    if dark { (24, 25, 30, 150) } else { (235, 240, 250, 120) }
}

fn main() -> eframe::Result {
    let file = Settings::file();
    let set = file.as_ref().map(Settings::load).unwrap_or_default();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Files")
            .with_inner_size(set.size)
            .with_min_inner_size([640.0, 400.0])
            .with_decorations(false)
            .with_transparent(true)
            // The built-in one can only copy, and doesn't say where files land. See `drag`.
            .with_drag_and_drop(false),
        // Otherwise Ctrl+V is swallowed when the clipboard holds files. See `App::keys`.
        clipboard_shortcuts: false,
        ..Default::default()
    };
    eframe::run_native("file-manager", options, Box::new(|cc| {
        let frosted = window_vibrancy::apply_acrylic(cc, Some(glass(set.dark))).is_ok();
        let start = std::env::args_os().nth(1).and_then(|a| std::path::absolute(a).ok());
        let mut app = App::with(&cc.egui_ctx, start, frosted, set);
        // Unlike the setting, so the first frame sets it up.
        app.glass_dark = !app.set.dark;
        ui::set_motion(&cc.egui_ctx, shell::animations_on());
        app.kept.0 = file;
        app.accept_files(cc);
        Ok(Box::new(app))
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Event, Key, Modifiers, PointerButton, pos2, vec2};

    /// Drives the real UI with fake mouse and keyboard, without opening a window.
    struct Sim {
        ctx: egui::Context,
        app: App,
        time: f64,
    }

    impl Sim {
        fn frame(&mut self, modifiers: Modifiers, mut events: Vec<Event>) {
            events.insert(0, Event::ModifiersChanged(modifiers));
            self.run(events);
        }

        fn run(&mut self, events: Vec<Event>) {
            self.time += 0.02;
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(pos2(0.0, 0.0), vec2(1100.0, 700.0))),
                time: Some(self.time),
                events,
                focused: true,
                ..Default::default()
            };
            let app = &mut self.app;
            self.ctx.run_ui(input, |ui| app.update(ui)).textures_delta.clear();
        }

        fn click(&mut self, row: usize, button: PointerButton, modifiers: Modifiers) {
            let pos = pos2(400.0, 147.0 + 34.0 * row as f32);
            self.frame(modifiers, vec![Event::PointerMoved(pos)]);
            for pressed in [true, false] {
                self.frame(modifiers, vec![Event::PointerButton { pos, button, pressed, modifiers }]);
            }
        }

        fn key(&mut self, key: Key, modifiers: Modifiers) {
            self.frame(modifiers, vec![Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers }]);
        }

        /// Long enough that the next click isn't a double click.
        fn settle(&mut self) {
            for _ in 0..200 {
                std::thread::sleep(Duration::from_millis(5));
                self.frame(Modifiers::NONE, vec![]);
                if self.app.tabs.iter().all(|t| !t.loading) {
                    break;
                }
            }
            self.time += 2.0;
            self.frame(Modifiers::NONE, vec![]);
        }

        fn picked(&self) -> Vec<String> {
            let mut v: Vec<_> = self.app.tabs[self.app.active].selected.iter().map(|n| n.to_string_lossy().into_owned()).collect();
            v.sort();
            v
        }
    }

    /// Moves this test process to a hidden window station, which has its own clipboard,
    /// so the tests below can never touch what the user has copied.
    fn own_clipboard() {
        use windows_sys::Win32::System::StationsAndDesktops::*;
        use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
        const NONE: *const SECURITY_ATTRIBUTES = std::ptr::null();
        unsafe {
            let real = GetProcessWindowStation();
            let station = CreateWindowStationW(std::ptr::null(), 0, 0x37F, NONE);
            assert!(!station.is_null() && SetProcessWindowStation(station) != 0);
            assert_ne!(GetProcessWindowStation(), real);
            let desktop = CreateDesktopW(windows_sys::w!("t"), std::ptr::null(), std::ptr::null(), 0, 0x1FF, NONE);
            assert!(!desktop.is_null() && SetThreadDesktop(desktop) != 0);
            let mut name = [0u16; 64];
            GetUserObjectInformationW(station as _, UOI_NAME, name.as_mut_ptr() as _, 128, std::ptr::null_mut());
            let name = String::from_utf16_lossy(&name);
            assert!(name.starts_with("Service-"), "still on the user's clipboard: {name}");
        }
    }

    impl Sim {
        fn new(name: &str) -> (Sim, PathBuf) {
            let dir = std::env::temp_dir().join(format!("fm-{name}-{}", std::process::id()));
            std::fs::create_dir_all(dir.join("sub")).unwrap();
            for f in ["a.txt", "b.txt", "c.txt"] {
                std::fs::write(dir.join(f), f).unwrap();
            }
            let ctx = egui::Context::default();
            let app = App::new(&ctx, Some(dir.clone()), false);
            let mut s = Sim { ctx, app, time: 0.0 };
            s.settle();
            (s, dir)
        }

        fn text(&mut self, text: &str) {
            self.frame(Modifiers::NONE, vec![Event::Text(text.into())]);
        }

        fn wait(&mut self, done: impl Fn(&App) -> bool) {
            for _ in 0..400 {
                std::thread::sleep(Duration::from_millis(10));
                self.frame(Modifiers::NONE, vec![]);
                if done(&self.app) {
                    return self.settle();
                }
            }
            panic!("waited too long: {:?}", self.app.toast);
        }

        fn rows(&self) -> Vec<&str> {
            let tab = &self.app.tabs[self.app.active];
            tab.visible.iter().map(|&i| &tab.entries[i].label[..]).collect()
        }
    }

    #[test]
    fn hidden_files_typed_paths_and_jumping() {
        let (mut s, dir) = Sim::new("typing");
        assert!(std::process::Command::new("attrib").arg("+h").arg(dir.join("b.txt")).status().unwrap().success());
        s.key(Key::F5, Modifiers::NONE);
        s.settle();
        assert_eq!(s.rows(), ["sub", "a.txt", "c.txt"]);
        s.key(Key::H, Modifiers::CTRL);
        assert_eq!(s.rows(), ["sub", "a.txt", "b.txt", "c.txt"]);

        s.text("c");
        assert_eq!(s.picked(), ["c.txt"]);
        s.app.jump.1 -= Duration::from_secs(2);
        s.text("b");
        s.text(".");
        assert_eq!(s.picked(), ["b.txt"]);

        for (text, path) in [("sub", dir.join("sub")), ("..", dir.clone())] {
            s.key(Key::L, Modifiers::CTRL);
            s.frame(Modifiers::NONE, vec![]);
            // The old path is selected, so typing replaces it.
            s.text(text);
            assert_eq!(s.app.typing_path.as_deref(), Some(text));
            s.key(Key::Enter, Modifiers::NONE);
            s.wait(|a| a.tabs[a.active].path == path);
            assert!(s.app.typing_path.is_none());
        }
        // A file's path shows the file in its folder.
        s.app.act(&s.ctx.clone(), Act::Go(dir.join("sub")));
        s.app.act(&s.ctx.clone(), Act::Typed(dir.join("a.txt").display().to_string()));
        s.wait(|a| a.tabs[a.active].path == dir);
        assert_eq!(s.picked(), ["a.txt"]);
        s.app.act(&s.ctx.clone(), Act::Typed("no such".into()));
        s.wait(|a| a.toast.is_some());
        s.key(Key::L, Modifiers::CTRL);
        s.frame(Modifiers::NONE, vec![]);
        s.key(Key::Escape, Modifiers::NONE);
        s.frame(Modifiers::NONE, vec![]);
        assert!(s.app.typing_path.is_none());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn grid_pins_sizes_and_settings() {
        let (mut s, dir) = Sim::new("grid");
        s.key(Key::Num2, Modifiers::CTRL);
        s.frame(Modifiers::NONE, vec![]);
        let columns = s.app.tabs[0].columns;
        assert!(columns > 3);
        for (key, name) in [(Key::ArrowDown, "sub"), (Key::ArrowRight, "a.txt"), (Key::ArrowRight, "b.txt"), (Key::ArrowLeft, "a.txt"), (Key::ArrowDown, "c.txt"), (Key::Home, "sub"), (Key::End, "c.txt")] {
            s.key(key, Modifiers::NONE);
            assert_eq!(s.picked(), [name], "{key:?}");
        }
        // The second tile, by mouse.
        let pos = pos2(230.0 + 122.0 * 1.5, 190.0);
        s.frame(Modifiers::NONE, vec![Event::PointerMoved(pos)]);
        for pressed in [true, false] {
            s.frame(Modifiers::NONE, vec![Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE }]);
        }
        assert_eq!(s.picked(), ["a.txt"]);
        // A quick Shift-click: Shift is up again before the frame is drawn.
        let second = pos2(230.0 + 122.0 * 2.5, 190.0);
        s.frame(Modifiers::NONE, vec![Event::PointerMoved(second)]);
        let button = |pressed| Event::PointerButton { pos: second, button: PointerButton::Primary, pressed, modifiers: Modifiers::SHIFT };
        s.frame(Modifiers::SHIFT, vec![button(true), button(false), Event::ModifiersChanged(Modifiers::NONE)]);
        assert_eq!(s.picked(), ["a.txt", "b.txt"]);
        s.key(Key::Home, Modifiers::NONE);
        s.key(Key::ArrowRight, Modifiers::NONE);
        s.frame(Modifiers::NONE, vec![Event::PointerMoved(pos)]);
        // Right click opens the menu, and it stays when the mouse leaves the window.
        for pressed in [true, false] {
            s.frame(Modifiers::NONE, vec![Event::PointerButton { pos, button: PointerButton::Secondary, pressed, modifiers: Modifiers::NONE }]);
        }
        s.frame(Modifiers::NONE, vec![]);
        assert!(egui::Popup::is_any_open(&s.ctx));
        s.frame(Modifiers::NONE, vec![Event::PointerGone]);
        s.frame(Modifiers::NONE, vec![]);
        assert!(egui::Popup::is_any_open(&s.ctx));
        s.key(Key::Escape, Modifiers::NONE);
        s.frame(Modifiers::NONE, vec![]);
        s.text(" ");
        assert!(s.app.set.preview);
        for _ in 0..3 {
            s.settle();
        }
        s.key(Key::Num1, Modifiers::CTRL);
        s.key(Key::D, Modifiers::CTRL);
        s.settle();
        s.key(Key::D, Modifiers::CTRL);
        assert!(!s.app.set.grid && !s.app.set.dark);

        let ctx = s.ctx.clone();
        std::fs::write(dir.join("sub/big"), vec![0; 5000]).unwrap();
        s.key(Key::Home, Modifiers::NONE);
        s.app.act(&ctx, Act::Measure);
        s.wait(|a| a.sizes.get(&dir.join("sub")) == Some(&Some(5000)));
        s.wait(|a| !a.space.is_empty());

        // Kept in a file, and back in the next run.
        let file = dir.join("settings.txt");
        s.app.kept.0 = Some(file.clone());
        s.app.act(&ctx, Act::Pin(dir.join("sub")));
        s.app.act(&ctx, Act::NewTab(dir.join("sub")));
        s.key(Key::H, Modifiers::CTRL);
        let app = App::with(&ctx, None, false, Settings::load(&file));
        assert_eq!(app.tabs.iter().map(|t| t.path.clone()).collect::<Vec<_>>(), [dir.clone(), dir.join("sub")]);
        assert!(app.active == 1 && app.set.hidden && app.set.pins == [dir.join("sub")]);
        assert_eq!(App::with(&ctx, Some(dir.clone()), false, Settings::load(&file)).tabs.len(), 1);
        s.app.act(&ctx, Act::Pin(dir.join("sub")));
        assert!(s.app.set.pins.is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn animates_and_comes_to_rest() {
        let (mut s, dir) = Sim::new("motion");
        let ctx = s.ctx.clone();
        ui::set_motion(&ctx, true);
        // True once nothing asks for another frame; an animation that never ends would eat the battery.
        let rests = |s: &mut Sim| (0..100).any(|_| {
            // Pictures fade by the real clock.
            std::thread::sleep(Duration::from_millis(5));
            s.run(vec![]);
            !s.ctx.requested_repaint_last_pass()
        });
        s.key(Key::Num2, Modifiers::CTRL);
        s.key(Key::Home, Modifiers::NONE);
        assert!(s.ctx.requested_repaint_last_pass());
        for act in [Act::Preview, Act::Dark, Act::NewTab(dir.join("sub")), Act::Up, Act::Refresh, Act::Grid(false), Act::Dark, Act::SelectTab(0), Act::CloseTab(1)] {
            s.app.act(&ctx, act);
            s.settle();
            assert!(rests(&mut s), "{:?}", ctx.repaint_causes());
        }
        // A click in the middle of an animation still lands.
        s.app.act(&ctx, Act::Go(dir.join("sub")));
        s.settle();
        s.app.act(&ctx, Act::Back);
        s.wait(|a| !a.tabs[0].entries.is_empty());
        s.click(1, PointerButton::Primary, Modifiers::NONE);
        assert_eq!(s.picked(), ["a.txt"]);

        s.app.act(&ctx, Act::LookInside(dir.clone()));
        s.wait(|a| a.inside == (dir.clone(), Some(vec![dir.join("sub")])));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn tree_and_space_finder() {
        let (mut s, dir) = Sim::new("tree");
        let ctx = s.ctx.clone();
        std::fs::create_dir_all(dir.join("sub/in/deep")).unwrap();
        std::fs::create_dir(dir.join("big")).unwrap();
        std::fs::write(dir.join("sub/in/x.bin"), vec![0; 7000]).unwrap();
        std::fs::write(dir.join("big/y.bin"), vec![0; 90_000]).unwrap();
        let root = s.app.tabs[0].root().to_path_buf();
        s.app.indexes.insert(root, Some(Arc::new(search::Index::build(&dir, |_| {}))));
        s.app.act(&ctx, Act::Space(true));
        s.settle();
        let rows = s.rows().iter().map(|r| r.to_string()).collect::<Vec<_>>();
        assert_eq!(rows[..2], ["big", "sub"]);
        assert_eq!(s.app.tabs[0].entries[0].size, 90_000);
        // It stays on while walking around, and off gives the usual order back.
        s.app.act(&ctx, Act::Go(dir.join("sub")));
        s.settle();
        assert_eq!((s.rows()[0], s.app.tabs[0].entries[0].size), ("in", 7000));
        s.app.act(&ctx, Act::Space(false));
        s.app.act(&ctx, Act::Back);
        s.settle();
        assert_eq!(s.app.tabs[0].entries.iter().find(|e| e.label == "big").unwrap().size, 0);

        for open in [dir.clone(), dir.join("sub")] {
            s.app.act(&ctx, Act::Branch(open.clone()));
            s.wait(|a| a.tree.get(&open).is_some_and(|t| !t.is_empty()));
        }
        assert_eq!(s.app.tree[&dir], [dir.join("big"), dir.join("sub")]);
        s.wait(|a| a.counts.get(&dir.join("sub/in")) == Some(&2));
        // Changes show up, and a folder that is gone leaves the tree.
        std::fs::remove_dir_all(dir.join("sub")).unwrap();
        s.app.act(&ctx, Act::Refresh);
        s.wait(|a| !a.tree.contains_key(&dir.join("sub")) && a.tree[&dir] == [dir.join("big")]);
        s.app.act(&ctx, Act::Branch(dir.clone()));
        assert!(s.app.tree.is_empty());
        s.app.indexes.clear();
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// By hand, with --release: what one frame costs in a big folder.
    #[test]
    #[ignore]
    fn bench_frames() {
        let (mut s, dir) = Sim::new("frames");
        (0..5000).for_each(|i| std::fs::write(dir.join(format!("file {i}.txt")), "").unwrap());
        s.app.act(&s.ctx.clone(), Act::Refresh);
        s.wait(|a| a.tabs[0].entries.len() > 5000);
        for on in [false, true] {
            ui::set_motion(&s.ctx, on);
            s.settle();
            // Tab entries count up, so the list keeps sliding in.
            let mut worst = Duration::ZERO;
            let start = Instant::now();
            for i in 0..600 {
                s.app.tabs[0].entered += (i % 10 == 0) as u32;
                let one = Instant::now();
                s.run(vec![Event::PointerMoved(pos2(400.0, 150.0 + i as f32 % 400.0))]);
                worst = worst.max(one.elapsed());
            }
            println!("FRAME motion {on}: {:.2} ms, worst {:.2} ms", start.elapsed().as_secs_f64() / 0.6, worst.as_secs_f64() * 1000.0);
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn renames_many_and_redoes() {
        let (mut s, dir) = Sim::new("many");
        let left = PointerButton::Primary;
        s.click(1, left, Modifiers::NONE);
        s.click(3, left, Modifiers::SHIFT);
        s.key(Key::F2, Modifiers::NONE);
        s.frame(Modifiers::NONE, vec![]);
        assert_eq!(s.app.renaming_many.as_ref().unwrap().0.len(), 3);
        // Each new name is the old name of the next file, which works only from the top.
        s.app.renaming_many.as_mut().unwrap().1 = "trip #".into();
        s.key(Key::Enter, Modifiers::NONE);
        s.settle();
        let (old, new) = (["sub", "a.txt", "b.txt", "c.txt"], ["sub", "trip 1.txt", "trip 2.txt", "trip 3.txt"]);
        assert_eq!(s.rows(), new, "{:?}", s.app.toast);
        for (key, rows) in [(Key::Z, old), (Key::Y, new), (Key::Z, old)] {
            s.key(key, Modifiers::CTRL);
            s.wait(|a| !a.undoing);
            assert_eq!(s.rows(), rows, "{:?}", s.app.toast);
        }
        assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "a.txt");
        // Something new ends what can be redone.
        s.app.did("move", vec![(dir.join("x"), dir.join("y"))]);
        assert!(s.app.redo.is_empty());

        s.app.act(&s.ctx.clone(), Act::NewFile);
        s.settle();
        assert!(dir.join("New file.txt").exists() && s.app.renaming.is_some());
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// These three run on demand, one per process. FM_CLIP is a folder.
    #[test]
    #[ignore]
    fn clip_keys() {
        own_clipboard();
        let dir = PathBuf::from(std::env::var("FM_CLIP").unwrap());
        let (left, none) = (PointerButton::Primary, Modifiers::NONE);
        let ctx = egui::Context::default();
        let app = App::new(&ctx, Some(dir.clone()), false);
        let mut s = Sim { ctx, app, time: 0.0 };
        s.settle();
        // Rows: sub, a.txt, b.txt
        for (row, key, keeps) in [(1, Key::C, true), (2, Key::X, false)] {
            let name = ["", "a.txt", "b.txt"][row];
            s.click(row, left, none);
            s.key(key, Modifiers::CTRL);
            assert_eq!(ops::clip_read().unwrap(), (vec![dir.join(name)], !keeps));
            s.app.act(&s.ctx.clone(), Act::Go(dir.join("sub")));
            s.settle();
            s.key(Key::V, Modifiers::CTRL);
            for _ in 0..200 {
                std::thread::sleep(Duration::from_millis(20));
                s.frame(none, vec![]);
                if dir.join("sub").join(name).exists() && (keeps || !ops::clip_has_files()) {
                    break;
                }
            }
            assert!(dir.join("sub").join(name).exists(), "{name} {:?}", s.app.toast);
            assert_eq!(dir.join(name).exists(), keeps);
            assert_eq!(ops::clip_has_files(), keeps);
            s.app.act(&s.ctx.clone(), Act::Go(dir.clone()));
            s.settle();
        }
    }

    #[test]
    #[ignore]
    fn clip_out() {
        own_clipboard();
        let dir = PathBuf::from(std::env::var("FM_CLIP").unwrap());
        ops::clip_write(&[dir.join("a.txt"), dir.join("ünï 文.txt")], true).unwrap();
    }

    #[test]
    #[ignore]
    fn clip_in() {
        own_clipboard();
        let dir = PathBuf::from(std::env::var("FM_CLIP").unwrap());
        let cut = std::env::var("FM_CUT").unwrap() == "1";
        assert_eq!(ops::clip_read().unwrap(), (vec![dir.join("a.txt"), dir.join("ünï 文.txt")], cut));
    }

    #[test]
    fn mouse_and_keyboard() {
        let dir = std::env::temp_dir().join(format!("fm-ui-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        for f in ["a.txt", "b.txt", "c.txt"] {
            std::fs::write(dir.join(f), f).unwrap();
        }
        let (left, right, none) = (PointerButton::Primary, PointerButton::Secondary, Modifiers::NONE);
        let ctx = egui::Context::default();
        let app = App::new(&ctx, Some(dir.clone()), false);
        let mut s = Sim { ctx, app, time: 0.0 };
        s.settle();

        s.click(1, left, none);
        assert_eq!(s.picked(), ["a.txt"]);
        s.settle();
        s.click(3, left, Modifiers::SHIFT);
        assert_eq!(s.picked(), ["a.txt", "b.txt", "c.txt"]);
        s.settle();
        s.click(2, left, Modifiers::CTRL);
        assert_eq!(s.picked(), ["a.txt", "c.txt"]);
        s.settle();
        s.key(Key::A, Modifiers::CTRL);
        assert_eq!(s.picked().len(), 4);
        s.key(Key::Escape, none);
        assert!(s.picked().is_empty());

        s.click(2, right, none);
        s.frame(none, vec![]);
        assert_eq!(s.picked(), ["b.txt"]);
        assert!(egui::Popup::is_any_open(&s.ctx), "context menu");
        s.key(Key::Escape, none);
        s.settle();

        s.click(1, left, none);
        s.key(Key::ArrowDown, none);
        assert_eq!(s.picked(), ["b.txt"]);
        s.key(Key::F2, none);
        assert!(s.app.renaming.is_some());
        s.frame(none, vec![]);
        s.app.renaming.as_mut().unwrap().1 = "z.txt".into();
        s.frame(none, vec![]);
        s.key(Key::Enter, none);
        s.settle();
        assert!(s.app.renaming.is_none() && dir.join("z.txt").exists() && !dir.join("b.txt").exists());

        s.click(0, left, none);
        s.click(0, left, none);
        s.settle();
        assert_eq!(s.app.tabs[0].path, dir.join("sub"));
        s.key(Key::Backspace, none);
        s.settle();
        assert_eq!(s.app.tabs[0].path, dir);

        s.key(Key::T, Modifiers::CTRL);
        s.settle();
        assert_eq!(s.app.tabs.len(), 2);
        s.key(Key::W, Modifiers::CTRL);
        s.settle();
        assert_eq!(s.app.tabs.len(), 1);

        // Ctrl+Z puts the renamed file's old name back, then has nothing left.
        s.key(Key::Z, Modifiers::CTRL);
        for _ in 0..300 {
            std::thread::sleep(Duration::from_millis(10));
            s.frame(none, vec![]);
            if !s.app.undoing {
                break;
            }
        }
        s.settle();
        assert!(dir.join("b.txt").exists() && !dir.join("z.txt").exists(), "{:?}", s.app.toast);
        assert_eq!(s.app.toast.as_ref().unwrap().0, "Undid the rename of 1 item");
        s.key(Key::Z, Modifiers::CTRL);
        assert_eq!(s.app.toast.as_ref().unwrap().0, "Nothing to undo");
        std::fs::rename(dir.join("b.txt"), dir.join("z.txt")).unwrap();
        s.app.act(&s.ctx.clone(), Act::Refresh);
        s.settle();

        // Changes made by other apps show up without a refresh, also in a renamed parent.
        let watch = |s: &mut Sim, done: &dyn Fn(&Tab) -> bool, what: &str| {
            for _ in 0..500 {
                std::thread::sleep(Duration::from_millis(10));
                s.frame(none, vec![]);
                if done(&s.app.tabs[0]) {
                    return;
                }
            }
            panic!("not seen: {what}");
        };
        let has = |name: &'static str| move |t: &Tab| t.entries.iter().any(|e| e.label == name);
        s.click(1, left, none);
        assert_eq!(s.picked(), ["a.txt"]);
        std::fs::write(dir.join("a new one.txt"), "").unwrap();
        watch(&mut s, &has("a new one.txt"), "new file");
        assert_eq!(s.picked(), ["a.txt"]);
        std::fs::write(dir.join("a new one.txt"), "12345").unwrap();
        watch(&mut s, &|t| t.entries.iter().any(|e| e.label == "a new one.txt" && e.size == 5), "new size");
        std::fs::remove_file(dir.join("a new one.txt")).unwrap();
        watch(&mut s, &|t| !has("a new one.txt")(t), "deleted file");
        // More at once than Windows reports one by one.
        std::fs::create_dir(dir.join("many")).unwrap();
        s.app.act(&s.ctx.clone(), Act::Go(dir.join("many")));
        s.settle();
        (0..2000).for_each(|i| std::fs::write(dir.join(format!("many/{i}")), "").unwrap());
        watch(&mut s, &|t| t.entries.len() == 2000, "2000 files");
        s.app.act(&s.ctx.clone(), Act::Go(dir.clone()));
        std::fs::remove_dir_all(dir.join("many")).unwrap();
        std::fs::create_dir_all(dir.join("up/in")).unwrap();
        s.app.act(&s.ctx.clone(), Act::Go(dir.join("up/in")));
        s.settle();
        std::fs::rename(dir.join("up"), dir.join("up2")).expect("an open folder must not lock its parent");
        watch(&mut s, &|t| t.error.is_some(), "folder gone");
        std::fs::remove_dir_all(dir.join("up2")).unwrap();

        // Search from inside "sub"; the index stands in for the whole drive.
        s.app.act(&s.ctx.clone(), Act::Go(dir.join("sub")));
        s.settle();
        s.app.set.all_drives = false;
        let root = s.app.tabs[0].root().to_path_buf();
        s.app.indexes.insert(root, Some(Arc::new(search::Index::build(&dir, |_| {}))));
        s.key(Key::F, Modifiers::CTRL | Modifiers::SHIFT);
        s.settle();
        assert!(s.app.tabs[0].search);
        s.frame(none, vec![Event::Text("Z.t".into())]);
        s.settle();
        assert_eq!(s.app.tabs[0].entries.len(), 1);
        s.key(Key::Enter, none);
        assert_eq!(s.app.tabs[0].selected_paths(), [dir.join("z.txt")]);
        s.key(Key::Backspace, none);
        s.settle();
        assert!(!s.app.tabs[0].search && s.app.tabs[0].path == dir.join("sub"));
        s.app.act(&s.ctx.clone(), Act::Reveal(dir.join("z.txt")));
        s.settle();
        assert_eq!((&s.app.tabs[0].path, s.picked()), (&dir, vec!["z.txt".to_string()]));
        // The drive of a search is ejected: the tab says so and the index is freed.
        let gone = ('F'..='Z').map(|c| PathBuf::from(format!("{c}:\\"))).find(|d| !ops::drives().contains(d)).unwrap();
        let ctx = s.ctx.clone();
        s.app.new_tab(&ctx, gone.clone());
        let tab = s.app.active;
        s.app.tabs[tab].search = true;
        s.app.indexes.insert(gone.clone(), Some(Arc::new(search::Index::build(&dir, |_| {}))));
        s.app.tx.send(Msg::Changed(gone.clone(), None)).unwrap();
        s.settle();
        assert!(!s.app.indexes.contains_key(&gone) && !s.app.tabs[tab].search && s.app.tabs[tab].error.is_some());
        s.app.act(&ctx, Act::CloseTab(tab));
        s.settle();

        // All drives at once, where the first one stands for another folder.
        let (one, two) = (dir.join("one"), dir.join("two"));
        for (d, f) in [(&one, "both 1.txt"), (&two, "both 2.txt")] {
            std::fs::create_dir(d).unwrap();
            std::fs::write(d.join(f), "").unwrap();
        }
        let kept = s.app.indexes.clone();
        for (i, drive) in ops::local_drives().into_iter().enumerate() {
            s.app.indexes.insert(drive, Some(Arc::new(search::Index::build(if i == 0 { &one } else { &two }, |_| {}))));
        }
        s.app.tabs[0].filter = "both".into();
        s.app.act(&ctx, Act::Scope(Some(true)));
        s.settle();
        assert_eq!(s.app.tabs[0].entries.len(), ops::local_drives().len().min(2));
        // One drive is ejected: the rest stays. Then back to the folder, with the text kept.
        s.app.indexes.insert(gone.clone(), None);
        s.app.tabs[0].roots.push(gone.clone());
        s.app.tx.send(Msg::Changed(gone.clone(), None)).unwrap();
        s.settle();
        assert!(s.app.tabs[0].search && !s.app.tabs[0].roots.contains(&gone));
        s.app.act(&ctx, Act::Scope(None));
        s.settle();
        assert!(!s.app.tabs[0].search && s.app.tabs[0].filter == "both" && s.app.tabs[0].visible.is_empty());
        (s.app.indexes, s.app.set.all_drives) = (kept, false);

        // A deleted file must not show up from an old index.
        std::fs::remove_file(dir.join("z.txt")).unwrap();
        s.app.act(&s.ctx.clone(), Act::Search(true));
        s.app.tabs[0].filter = "z.txt".into();
        s.app.act(&s.ctx.clone(), Act::Query);
        s.settle();
        assert_eq!((s.app.tabs[0].entries.len(), s.app.tabs[0].total), (0, 0));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
