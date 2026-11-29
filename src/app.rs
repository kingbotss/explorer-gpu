use crate::{
    icons::{icon, item_icon},
    input::{Input, InputEvent},
    jobs::{self, Job, JobEvent},
    native,
};
use explorer::{
    fs::{self, Change, Entry, Listing, Sort},
    interaction::{RowClicks, TypeAhead},
    session::{self, Session},
    trash::{self, History as TrashHistory, Item as TrashItem},
    views::{self, Column, Group, Presentation, View},
};
use gpui::{prelude::*, *};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, Sender},
    },
    time::{Duration, Instant},
};

#[derive(Clone, Copy)]
struct Palette {
    bg: u32,
    surface: u32,
    sidebar: u32,
    border: u32,
    text: u32,
    muted: u32,
    hover: u32,
    selected: u32,
    accent: u32,
}
impl Palette {
    fn new(dark: bool) -> Self {
        if dark {
            Self {
                bg: 0x191919,
                surface: 0x202020,
                sidebar: 0x202020,
                border: 0x363636,
                text: 0xf1f1f1,
                muted: 0xa6a6a6,
                hover: 0x2d2d2d,
                selected: 0x263d50,
                accent: 0x60cdff,
            }
        } else {
            Self {
                bg: 0xffffff,
                surface: 0xf3f3f3,
                sidebar: 0xfafafa,
                border: 0xe5e5e5,
                text: 0x242424,
                muted: 0x6b6b6b,
                hover: 0xf0f0f0,
                selected: 0xe5f3ff,
                accent: 0x0078d4,
            }
        }
    }
}
struct Tab {
    terminal: Option<Entity<crate::terminal_window::TerminalWindow>>,
    terminal_subscription: Option<Subscription>,
    subscriptions: Vec<Subscription>,
    screenshots: Option<Entity<crate::screenshot_window::ScreenshotTool>>,
    archive: Option<Entity<crate::archive_window::ArchiveBrowser>>,
    duplicates: Option<Entity<crate::duplicates_window::Duplicates>>,
    storage: Option<Entity<crate::storage_window::StorageAnalyzer>>,
    git: Option<explorer::git::RepoStatus>,
    id: usize,
    path: PathBuf,
    history: Vec<PathBuf>,
    position: usize,
    entries: Vec<Entry>,
    selected: HashSet<PathBuf>,
    anchor: Option<PathBuf>,
    cursor: Option<PathBuf>,
    query: String,
    recursive: bool,
    loading: bool,
    revision: u64,
    cancel: Arc<AtomicBool>,
    issue: Option<String>,
    watch: Option<(PathBuf, explorer::watch::Watch)>,
    watch_dirty: bool,
    refreshed: Instant,
}
impl Tab {
    fn new(id: usize, path: PathBuf) -> Self {
        Self {
            terminal: None,
            terminal_subscription: None,
            subscriptions: Vec::new(),
            screenshots: None,
            archive: None,
            duplicates: None,
            storage: None,
            git: None,
            id,
            history: vec![path.clone()],
            path,
            position: 0,
            entries: vec![],
            selected: HashSet::new(),
            anchor: None,
            cursor: None,
            query: String::new(),
            recursive: false,
            loading: false,
            revision: 0,
            cancel: Arc::new(AtomicBool::new(false)),
            issue: None,
            watch: None,
            watch_dirty: false,
            refreshed: Instant::now(),
        }
    }
    fn title(&self, cx: &App) -> String {
        if let Some(terminal) = &self.terminal {
            format!(
                "Terminal #{} · {}",
                terminal.read(cx).session_id(),
                display_name(&self.path)
            )
        } else if self.duplicates.is_some() {
            "Find duplicates".into()
        } else if self.storage.is_some() {
            "Large folders".into()
        } else if self.screenshots.is_some() {
            "Screenshots".into()
        } else {
            display_name(&self.path)
        }
    }
    fn glyph(&self) -> &'static str {
        if self.terminal.is_some() {
            "terminal"
        } else if self.screenshots.is_some() {
            "camera"
        } else if self.archive.is_some() {
            "archive"
        } else if self.duplicates.is_some() {
            "search"
        } else if self.storage.is_some() {
            "drive"
        } else {
            "folder"
        }
    }
    fn is_tool(&self) -> bool {
        self.terminal.is_some()
            || self.duplicates.is_some()
            || self.storage.is_some()
            || self.archive.is_some()
            || self.screenshots.is_some()
    }
}
enum Message {
    ApplicationOpened(std::io::Result<()>),
    FolderSize {
        generation: u64,
        path: PathBuf,
        result: std::io::Result<fs::FolderSize>,
    },
    TerminalOpened(std::io::Result<PathBuf>),
    Loaded {
        tab: usize,
        revision: u64,
        result: std::io::Result<Listing>,
    },
    GitStatus {
        tab: usize,
        revision: u64,
        status: Option<explorer::git::RepoStatus>,
    },
    Preview {
        path: PathBuf,
        body: String,
    },
    Tree {
        path: PathBuf,
        children: Vec<PathBuf>,
    },
}
enum SizeValue {
    Calculating,
    Ready(fs::FolderSize),
    Failed(String),
}
#[derive(Clone, Copy)]
enum FileScrollAxis {
    Horizontal,
    Vertical,
}
struct SizeWorker {
    cancel: Arc<AtomicBool>,
}
struct Running {
    size_paths: Vec<PathBuf>,
    cut_clipboard_version: Option<i64>,
    cancel: Arc<AtomicBool>,
    rx: Receiver<JobEvent>,
    label: String,
    bytes: u64,
    worker: Option<std::thread::JoinHandle<()>>,
    control: Arc<jobs::Control>,
}
struct Queued {
    job: Job,
    label: String,
    cut_version: Option<i64>,
}
struct Conflict {
    source: PathBuf,
    target: PathBuf,
    reply: Sender<jobs::ConflictChoice>,
    all: bool,
}
enum ExplorerEvent {
    TabMenu(Option<usize>, Point<Pixels>),
    CloseWindow,
    Split,
    TabChanged,
    TerminalsChanged,
    EndAllTerminals,
    CancelClose,
}
impl EventEmitter<ExplorerEvent> for Explorer {}
#[derive(Clone)]
enum Modal {
    Create {
        parent: PathBuf,
        directory: bool,
    },
    Rename(PathBuf),
    Trash(Vec<PathBuf>),
    DeleteTrash {
        items: Vec<TrashItem>,
        empty: bool,
    },
    Properties(Vec<Entry>),
    Help,
    BatchRename(Vec<PathBuf>),
    SearchHelp,
    CommandPalette,
    Columns,
    OpenWith {
        paths: Vec<PathBuf>,
        applications: Vec<native::Application>,
    },
}
#[derive(Clone)]
enum PaletteTarget {
    Action(Action),
    Navigate(PathBuf),
    SwitchTab(usize),
    OpenEntry(Entry),
}
#[derive(Clone)]
struct PaletteItem {
    title: String,
    subtitle: String,
    shortcut: &'static str,
    glyph: &'static str,
    target: PaletteTarget,
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Screenshots,
    RestoreTrash,
    RestoreTrashTo,
    DeleteForever,
    EmptyTrash,
    FolderSizes,
    CancelSizes,
    Back,
    Forward,
    Up,
    Refresh,
    Home,
    NewTab,
    FolderTab,
    TerminalTab,
    NewWindow,
    FolderWindow,
    TerminalWindow,
    CloseTab,
    NewFolder,
    NewFile,
    Copy,
    CopyPath,
    Cut,
    Paste,
    Duplicate,
    Rename,
    Trash,
    Undo,
    Compress,
    Extract,
    Open,
    OpenExternal,
    OpenWith,
    EditText,
    QuickLook,
    Reveal,
    Terminal,
    BuiltinTerminal,
    Pin,
    Hidden,
    Grid,
    List,
    ExtraLargeIcons,
    MediumIcons,
    SmallIcons,
    SimpleList,
    Tiles,
    Content,
    Compact,
    GroupMenu,
    GroupNone,
    GroupKind,
    GroupExtension,
    GroupModified,
    GroupSize,
    GroupDirection,
    Columns,
    Preview,
    Dark,
    Properties,
    Help,
    SortName,
    SortModified,
    SortKind,
    SortSize,
    SortDirection,
    Quit,
    Split,
    CopyOther,
    MoveOther,
    Compare,
    Duplicates,
    StorageAnalyzer,
    CommandPalette,
    BatchRename,
    SearchHelp,
    Queue,
    Retry,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum MenuKind {
    Background,
    Selection,
    New,
    Sort,
    View,
    Group,
}
struct MenuState {
    position: Point<Pixels>,
    kind: MenuKind,
}
#[derive(Clone)]
struct DragFiles {
    paths: Vec<PathBuf>,
}
impl Render for DragFiles {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_4()
            .py_2()
            .rounded_lg()
            .bg(rgb(0x0078d4))
            .text_color(rgb(0xffffff))
            .shadow_lg()
            .child(format!(
                "Copy {} item{}",
                self.paths.len(),
                if self.paths.len() == 1 { "" } else { "s" }
            ))
    }
}

pub struct Explorer {
    workspace_child: bool,
    secondary: bool,
    pane_mode: bool,
    other: Option<WeakEntity<Explorer>>,
    columns: [f32; 4],
    presentation: Presentation,
    display_rows: Vec<views::Row>,
    grouped_scroll: ListState,
    collapsed: HashSet<String>,
    resizing: Option<(usize, Pixels, f32)>,
    queue: VecDeque<Queued>,
    queue_visible: bool,
    retry: Option<Job>,
    conflict: Option<Conflict>,
    batch_pattern: Entity<Input>,
    batch_find: Entity<Input>,
    batch_replace: Entity<Input>,
    batch_start: Entity<Input>,
    batch_scope: explorer::batch::MatchScope,
    folder_sizes: HashMap<PathBuf, SizeValue>,
    size_queue: VecDeque<PathBuf>,
    size_worker: Option<SizeWorker>,
    size_generation: u64,
    size_sort_dirty: bool,
    tabs: Vec<Tab>,
    active: usize,
    next_tab: usize,
    visible: Vec<usize>,
    sort: Sort,
    descending: bool,
    settings: Session,
    focus: FocusHandle,
    address: Entity<Input>,
    search: Entity<Input>,
    field: Entity<Input>,
    palette_query: Entity<Input>,
    palette_index: usize,
    editing_address: bool,
    scroll: UniformListScrollHandle,
    files_horizontal_scroll: ScrollHandle,
    files_scroll_gesture: Option<(FileScrollAxis, Instant)>,
    files_scroll_touch: bool,
    files_scroll_pending: Point<Pixels>,
    type_ahead: TypeAhead,
    clicks: RowClicks,
    deferred_listing: Option<Message>,
    modal: Option<Modal>,
    modal_error: Option<String>,
    menu: Option<MenuState>,
    notice: Option<(String, bool)>,
    tx: Sender<Message>,
    rx: Receiver<Message>,
    running: Option<Running>,
    undo: Vec<Vec<Change>>,
    clipboard: Vec<PathBuf>,
    cut: bool,
    clipboard_version: i64,
    preview_path: Option<PathBuf>,
    preview_body: String,
    tree: HashMap<PathBuf, Vec<PathBuf>>,
    expanded: HashSet<PathBuf>,
    last_refresh: Instant,
    subscriptions: Vec<Subscription>,
}
impl Explorer {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::with_path(None, window, cx)
    }
    fn with_path(path: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let settings = Session::load(&Session::location());
        let address = cx.new(|cx| Input::new("Go to a folder…", cx));
        let search = cx.new(|cx| Input::new("Search this folder", cx));
        let field = cx.new(|cx| Input::new("Name", cx));
        let palette_query = cx.new(|cx| Input::new("Type a command, folder, or file name…", cx));
        let batch_pattern = cx.new(|cx| Input::new("{name}{ext}", cx));
        let batch_find = cx.new(|cx| Input::new("Find in name (literal)", cx));
        let batch_replace = cx.new(|cx| Input::new("Replace with", cx));
        let batch_start = cx.new(|cx| Input::new("First number", cx));
        let (tx, rx) = mpsc::channel();
        let initial = path.or_else(|| std::env::args_os().nth(1).map(PathBuf::from));
        let paths = if let Some(p) = initial {
            vec![std::fs::canonicalize(p).unwrap_or_else(|_| session::home())]
        } else if settings.tabs.is_empty() {
            vec![session::home()]
        } else {
            settings.tabs.clone()
        };
        let tabs: Vec<_> = paths
            .into_iter()
            .enumerate()
            .map(|(i, p)| Tab::new(i, p))
            .collect();
        let active = settings.active.min(tabs.len() - 1);
        let mut this = Self {
            workspace_child: false,
            secondary: false,
            pane_mode: false,
            other: None,
            columns: [260., 160., 110., 90.],
            presentation: Presentation::default(),
            display_rows: Vec::new(),
            grouped_scroll: ListState::new(0, ListAlignment::Top, px(300.)),
            collapsed: HashSet::new(),
            resizing: None,
            queue: VecDeque::new(),
            queue_visible: false,
            retry: None,
            conflict: None,
            batch_pattern: batch_pattern.clone(),
            batch_find: batch_find.clone(),
            batch_replace: batch_replace.clone(),
            batch_start: batch_start.clone(),
            batch_scope: explorer::batch::MatchScope::default(),
            folder_sizes: HashMap::new(),
            size_queue: VecDeque::new(),
            size_worker: None,
            size_generation: 0,
            size_sort_dirty: false,
            next_tab: tabs.len(),
            tabs,
            active,
            visible: vec![],
            sort: Sort::Name,
            descending: false,
            settings,
            focus: cx.focus_handle(),
            address: address.clone(),
            search: search.clone(),
            field: field.clone(),
            palette_query: palette_query.clone(),
            palette_index: 0,
            editing_address: false,
            scroll: UniformListScrollHandle::new(),
            files_horizontal_scroll: ScrollHandle::new(),
            files_scroll_gesture: None,
            files_scroll_touch: false,
            files_scroll_pending: Point::default(),
            type_ahead: TypeAhead::default(),
            clicks: RowClicks::for_system(native::double_click_interval()),
            deferred_listing: None,
            modal: None,
            modal_error: None,
            menu: None,
            notice: None,
            tx,
            rx,
            running: None,
            undo: vec![],
            clipboard: vec![],
            cut: false,
            clipboard_version: -1,
            preview_path: None,
            preview_body: String::new(),
            tree: HashMap::new(),
            expanded: HashSet::new(),
            last_refresh: Instant::now(),
            subscriptions: vec![],
        };
        this.subscriptions.push(cx.subscribe_in(
            &address,
            window,
            |this, entity, event, window, cx| match event {
                InputEvent::Submit => {
                    let p = session::expand_path(entity.read(cx).value(), &this.tab().path);
                    this.navigate(p, cx);
                    this.editing_address = false;
                    this.focus.focus(window);
                }
                InputEvent::Cancel => {
                    this.editing_address = false;
                    this.focus.focus(window);
                    cx.notify();
                }
                _ => {}
            },
        ));
        this.subscriptions.push(cx.subscribe_in(
            &search,
            window,
            |this, entity, event, window, cx| match event {
                InputEvent::Changed => {
                    let value = entity.read(cx).value().to_owned();
                    let was_recursive = this.tab().recursive;
                    this.tab_mut().query = value;
                    if was_recursive {
                        this.tab_mut().recursive = false;
                        this.load(this.active, false, cx);
                    }
                    this.rebuild(cx);
                }
                InputEvent::Submit => {
                    if !this.tab().query.trim().is_empty() && !this.in_trash() {
                        this.tab_mut().recursive = true;
                        this.load(this.active, true, cx);
                    }
                    this.focus.focus(window);
                }
                InputEvent::Cancel => {
                    this.clear_search(cx);
                    this.focus.focus(window);
                }
            },
        ));
        this.subscriptions.push(
            cx.subscribe_in(&field, window, |this, _, event, window, cx| match event {
                InputEvent::Submit => this.submit_modal(window, cx),
                InputEvent::Cancel => this.close_modal(window, cx),
                _ => {}
            }),
        );
        this.subscriptions.push(cx.subscribe_in(
            &palette_query,
            window,
            |this, _, event, window, cx| match event {
                InputEvent::Changed => {
                    this.palette_index = 0;
                    cx.notify();
                }
                InputEvent::Submit => this.execute_palette_item(window, cx),
                InputEvent::Cancel => this.close_modal(window, cx),
            },
        ));
        this.focus.focus(window);
        for input in [&batch_pattern, &batch_find, &batch_replace, &batch_start] {
            this.subscriptions.push(cx.subscribe_in(
                input,
                window,
                |this, _, event, window, cx| match event {
                    InputEvent::Submit => this.submit_modal(window, cx),
                    InputEvent::Cancel => this.close_modal(window, cx),
                    _ => cx.notify(),
                },
            ));
        }
        this.restore_layout();
        this.trace(&format!(
            "started executable={:?} system_double_click_ms={} activation_double_click_ms={}",
            std::env::current_exe().ok(),
            native::double_click_interval().as_millis(),
            this.clicks.interval().as_millis()
        ));
        this.load(this.active, false, cx);
        cx.spawn(async move |this, cx| {
            loop {
                Timer::after(Duration::from_millis(80)).await;
                if this.update(cx, |this, cx| this.poll(cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        this
    }
    fn tab(&self) -> &Tab {
        &self.tabs[self.active]
    }
    fn tab_mut(&mut self) -> &mut Tab {
        &mut self.tabs[self.active]
    }
    fn palette(&self) -> Palette {
        Palette::new(self.settings.dark)
    }
    fn save(&mut self) {
        self.remember_layout();
        #[cfg(not(test))]
        {
            let mut stored = Session::load(&Session::location());
            if let Some(layout) = self
                .settings
                .layouts
                .iter()
                .find(|layout| layout.path == self.tab().path)
                .cloned()
            {
                stored.layouts.retain(|old| old.path != layout.path);
                stored.layouts.push(layout);
                if stored.layouts.len() > 128 {
                    stored.layouts.remove(0);
                }
            }
            self.settings.layouts = stored.layouts.clone();
            if self.secondary {
                if let Err(error) = stored.save(&Session::location()) {
                    self.notice = Some((format!("Could not save layout: {error}"), true));
                }
                return;
            }
        }
        if self.secondary {
            return;
        }
        self.settings.tabs = self
            .tabs
            .iter()
            .filter(|t| !t.is_tool())
            .map(|t| t.path.clone())
            .collect();
        self.settings.active = self.tabs[..self.active]
            .iter()
            .filter(|t| !t.is_tool())
            .count()
            .min(self.settings.tabs.len().saturating_sub(1));
        #[cfg(not(test))]
        if let Err(e) = self.settings.save(&Session::location()) {
            self.notice = Some((format!("Could not save preferences: {e}"), true));
        }
    }
    fn remember_layout(&mut self) -> bool {
        if self.tab().is_tool() {
            return false;
        }
        let layout = session::FolderLayout {
            path: self.tab().path.clone(),
            sort: match self.sort {
                Sort::Name => 0,
                Sort::Modified => 1,
                Sort::Kind => 2,
                Sort::Size => 3,
                Sort::Created => 4,
                Sort::Extension => 5,
                Sort::Permissions => 6,
                Sort::Location => 7,
            },
            descending: self.descending,
            grid: self.settings.grid,
            columns: self.columns.map(|w| w as u16),
            presentation: self.presentation.clone(),
        };
        if self.settings.layouts.iter().find(|l| l.path == layout.path) == Some(&layout) {
            return false;
        }
        self.settings.layouts.retain(|l| l.path != layout.path);
        self.settings.layouts.push(layout);
        if self.settings.layouts.len() > 128 {
            self.settings.layouts.remove(0);
        }
        true
    }
    fn restore_layout(&mut self) {
        self.collapsed.clear();
        self.display_rows.clear();
        self.grouped_scroll = ListState::new(0, ListAlignment::Top, px(300.));
        #[cfg(not(test))]
        {
            self.settings.layouts = Session::load(&Session::location()).layouts;
        }
        if let Some(layout) = self
            .settings
            .layouts
            .iter()
            .find(|l| l.path == self.tab().path)
            .cloned()
        {
            self.sort = match layout.sort {
                1 => Sort::Modified,
                2 => Sort::Kind,
                3 => Sort::Size,
                4 => Sort::Created,
                5 => Sort::Extension,
                6 => Sort::Permissions,
                7 => Sort::Location,
                _ => Sort::Name,
            };
            self.descending = layout.descending;
            self.settings.grid = layout.grid;
            self.columns = layout.columns.map(|w| w as f32);
            self.presentation = layout.presentation;
        } else {
            self.sort = Sort::Name;
            self.descending = false;
            self.columns = [260., 160., 110., 90.];
            self.presentation = Presentation {
                view: if self.settings.grid {
                    View::LargeIcons
                } else {
                    View::Details
                },
                ..Default::default()
            };
        }
    }
    fn load(&mut self, index: usize, recursive: bool, cx: &mut Context<Self>) {
        if self.tabs[index].is_tool() {
            return;
        }
        let hidden = self.settings.hidden;
        let tx = self.tx.clone();
        let watches = self.tabs.iter().filter(|tab| tab.watch.is_some()).count();
        let may_watch = index == self.active || watches < 12;
        if index == self.active && watches >= 12 && self.tabs[index].watch.is_none() {
            if let Some(other) = self
                .tabs
                .iter_mut()
                .enumerate()
                .find(|(i, tab)| *i != index && tab.watch.is_some())
            {
                other.1.watch = None;
            }
        }
        let tab = &mut self.tabs[index];
        tab.refreshed = Instant::now();
        tab.watch_dirty = false;
        if may_watch
            && tab.path != trash::home_root()
            && tab.watch.as_ref().is_none_or(|(path, _)| *path != tab.path)
        {
            tab.watch = explorer::watch::Watch::new(&tab.path)
                .ok()
                .map(|watch| (tab.path.clone(), watch));
        }
        tab.cancel.store(true, Ordering::Relaxed);
        tab.cancel = Arc::new(AtomicBool::new(false));
        tab.revision += 1;
        tab.loading = true;
        let (id, revision, path, query, cancel) = (
            tab.id,
            tab.revision,
            tab.path.clone(),
            tab.query.clone(),
            tab.cancel.clone(),
        );
        std::thread::spawn(move || {
            let is_trash = path == trash::home_root();
            let result = if is_trash {
                trash::list(&cancel)
            } else if recursive {
                explorer::search::Query::parse(&query)
                    .and_then(|query| explorer::search::search(&path, &query, hidden, &cancel))
            } else {
                fs::list(&path, hidden, &cancel)
            };
            if !cancel.load(Ordering::Relaxed) {
                let _ = tx.send(Message::Loaded {
                    tab: id,
                    revision,
                    result,
                });
            }
            if !is_trash && !cancel.load(Ordering::Relaxed) {
                let status = explorer::git::status(&path);
                if !cancel.load(Ordering::Relaxed) {
                    let _ = tx.send(Message::GitStatus {
                        tab: id,
                        revision,
                        status,
                    });
                }
            }
        });
        self.last_refresh = Instant::now();
        cx.notify();
    }
    fn rebuild(&mut self, cx: &mut Context<Self>) {
        let (sort, descending) = (self.sort, self.descending);
        if sort == Sort::Size {
            let cache = &self.folder_sizes;
            let entries = &mut self.tabs[self.active].entries;
            fs::sort(entries, Sort::Name, false);
            entries.sort_by(|a, b| {
                let bytes = |e: &Entry| {
                    if e.directory {
                        match cache.get(&e.path) {
                            Some(SizeValue::Ready(size)) => Some(size.bytes),
                            _ => None,
                        }
                    } else {
                        Some(e.bytes)
                    }
                };
                b.directory
                    .cmp(&a.directory)
                    .then_with(|| match (bytes(a), bytes(b)) {
                        (Some(a), Some(b)) => {
                            if descending {
                                b.cmp(&a)
                            } else {
                                a.cmp(&b)
                            }
                        }
                        (Some(_), None) => std::cmp::Ordering::Less,
                        (None, Some(_)) => std::cmp::Ordering::Greater,
                        _ => std::cmp::Ordering::Equal,
                    })
            });
        } else {
            fs::sort(&mut self.tab_mut().entries, sort, descending);
        }
        let tab = self.tab();
        let query = explorer::search::Query::parse(&tab.query).ok();
        self.visible = tab
            .entries
            .iter()
            .enumerate()
            .filter(|(_, e)| tab.recursive || query.as_ref().is_none_or(|q| q.metadata_matches(e)))
            .map(|(i, _)| i)
            .collect();
        if self.presentation.group != Group::None {
            let now = std::time::SystemTime::now();
            let group = self.presentation.group;
            let descending = self.presentation.group_descending;
            let entries = &self.tabs[self.active].entries;
            let cache = &self.folder_sizes;
            self.visible.sort_by_cached_key(|&i| {
                let e = &entries[i];
                let bytes = if e.directory {
                    match cache.get(&e.path) {
                        Some(SizeValue::Ready(s)) => Some(s.bytes),
                        _ => None,
                    }
                } else {
                    Some(e.bytes)
                };
                group.key(e, bytes, now).0
            });
            if descending {
                // Reverse group order while retaining the user's sort within each group.
                let mut groups: Vec<Vec<usize>> = Vec::new();
                let mut previous = None;
                for &i in &self.visible {
                    let key = group.key(&entries[i], self.entry_bytes(&entries[i]), now).0;
                    if previous.as_ref() != Some(&key) {
                        groups.push(Vec::new());
                        previous = Some(key);
                    }
                    groups.last_mut().unwrap().push(i);
                }
                self.visible = groups.into_iter().rev().flatten().collect();
            }
        }
        self.rebuild_rows();
        let existing: HashSet<_> = self
            .visible
            .iter()
            .map(|i| self.tab().entries[*i].path.clone())
            .collect();
        self.tab_mut().selected.retain(|p| existing.contains(p));
        if self
            .tab()
            .anchor
            .as_ref()
            .is_some_and(|path| !existing.contains(path))
        {
            self.tab_mut().anchor = None;
        }
        if self
            .tab()
            .cursor
            .as_ref()
            .is_some_and(|path| !existing.contains(path))
        {
            self.tab_mut().cursor = None;
        }
        self.update_preview(cx);
        if self.remember_layout() {
            self.save();
        }
        cx.notify();
    }
    fn navigate(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.collapsed.clear();
        self.type_ahead.clear();
        self.files_horizontal_scroll = ScrollHandle::new();
        self.files_scroll_gesture = None;
        self.files_scroll_touch = false;
        self.files_scroll_pending = Point::default();
        self.remember_layout();
        self.trace(&format!("navigate {:?}", path));
        self.cancel_sizes();
        self.folder_sizes.clear();
        self.clicks.clear();
        self.deferred_listing = None;
        self.menu = None;
        self.editing_address = false;
        self.search.update(cx, |input, cx| input.set("", cx));
        let tab = self.tab_mut();
        if tab.path != path {
            tab.history.truncate(tab.position + 1);
            tab.history.push(path.clone());
            tab.position = tab.history.len() - 1;
        }
        tab.path = path;
        tab.entries.clear();
        tab.selected.clear();
        tab.anchor = None;
        tab.cursor = None;
        tab.query.clear();
        tab.recursive = false;
        tab.issue = None;
        self.restore_layout();
        self.visible.clear();
        self.scroll = UniformListScrollHandle::new();
        self.preview_path = None;
        self.load(self.active, false, cx);
        self.save();
    }
    fn history(&mut self, forward: bool, cx: &mut Context<Self>) {
        let tab = self.tab_mut();
        if forward && tab.position + 1 < tab.history.len() {
            tab.position += 1;
        } else if !forward && tab.position > 0 {
            tab.position -= 1;
        } else {
            return;
        }
        let path = tab.history[tab.position].clone();
        // Traversing history must not create a new entry or truncate forward history.
        tab.path = path.clone();
        self.navigate(path, cx);
    }
    fn clear_search(&mut self, cx: &mut Context<Self>) {
        let recursive = self.tab().recursive;
        self.tab_mut().query.clear();
        self.tab_mut().recursive = false;
        self.search.update(cx, |input, cx| input.set("", cx));
        if recursive {
            self.load(self.active, false, cx);
        }
        self.rebuild(cx);
    }
    fn switch_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if index >= self.tabs.len() {
            return;
        }
        self.type_ahead.clear();
        self.files_horizontal_scroll = ScrollHandle::new();
        self.files_scroll_gesture = None;
        self.files_scroll_touch = false;
        self.files_scroll_pending = Point::default();
        self.clicks.clear();
        self.cancel_sizes();
        if !self.tab().is_tool() && !self.tabs[index].is_tool() {
            self.folder_sizes.clear();
        }
        self.preview_path = None;
        self.remember_layout();
        self.active = index;
        self.restore_layout();
        self.menu = None;
        self.editing_address = false;
        let query = self.tab().query.clone();
        self.search.update(cx, |input, cx| input.set(query, cx));
        self.scroll = UniformListScrollHandle::new();
        self.rebuild(cx);
        cx.emit(ExplorerEvent::TabChanged);
        if let Some(terminal) = &self.tab().terminal {
            terminal.read(cx).focus_handle().focus(window);
            self.save();
            return;
        }
        if let Some(duplicates) = &self.tab().duplicates {
            duplicates.read(cx).focus_handle(cx).focus(window);
            self.save();
            return;
        }
        if let Some(storage) = &self.tab().storage {
            storage.read(cx).focus_handle(cx).focus(window);
            self.save();
            return;
        }
        if let Some(archive) = &self.tab().archive {
            archive.read(cx).focus_handle().focus(window);
            self.save();
            return;
        }
        if let Some(screenshots) = &self.tab().screenshots {
            screenshots.read(cx).focus_handle().focus(window);
            self.save();
            return;
        }
        if self.tab().entries.is_empty() && !self.tab().loading {
            self.load(index, self.tab().recursive, cx);
        }
        self.focus.focus(window);
        self.save();
    }
    fn new_tab(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if self.tabs.len() >= 64 {
            self.notice = Some(("The maximum is 64 tabs.".into(), true));
            return;
        }
        let id = self.next_tab;
        self.next_tab += 1;
        self.tabs.push(Tab::new(id, path));
        self.switch_tab(self.tabs.len() - 1, window, cx);
    }
    fn duplicate_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.tabs.len() >= 64 {
            self.notice = Some(("The maximum is 64 tabs.".into(), true));
            cx.notify();
            return;
        }
        let root = self.tab().path.clone();
        let mut tab = Tab::new(self.next_tab, root.clone());
        self.next_tab += 1;
        tab.duplicates =
            Some(cx.new(|cx| crate::duplicates_window::Duplicates::new(root, window, cx)));
        self.tabs.push(tab);
        self.switch_tab(self.tabs.len() - 1, window, cx);
    }
    fn storage_tab(&mut self, root: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if self.tabs.len() >= 64 {
            self.notice = Some(("The maximum is 64 tabs.".into(), true));
            cx.notify();
            return;
        }
        let mut tab = Tab::new(self.next_tab, root.clone());
        self.next_tab += 1;
        let storage = cx.new(|cx| crate::storage_window::StorageAnalyzer::new(root, window, cx));
        tab.subscriptions.push(cx.subscribe_in(
            &storage,
            window,
            |this, _, event: &crate::storage_window::StorageEvent, window, cx| match event {
                crate::storage_window::StorageEvent::OpenFolder(path) => {
                    this.new_tab(path.clone(), window, cx);
                }
            },
        ));
        tab.storage = Some(storage);
        self.tabs.push(tab);
        self.switch_tab(self.tabs.len() - 1, window, cx);
    }
    fn archive_tab(&mut self, source: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(index) = self
            .tabs
            .iter()
            .position(|t| t.archive.is_some() && t.path == source)
        {
            self.switch_tab(index, window, cx);
            return;
        }
        if self.tabs.len() >= 64 {
            self.notice = Some(("The maximum is 64 tabs.".into(), true));
            return;
        }
        let mut tab = Tab::new(self.next_tab, source.clone());
        self.next_tab += 1;
        tab.archive =
            Some(cx.new(|cx| crate::archive_window::ArchiveBrowser::new(source, window, cx)));
        self.tabs.push(tab);
        self.switch_tab(self.tabs.len() - 1, window, cx);
    }
    fn screenshots_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(index) = self.tabs.iter().position(|t| t.screenshots.is_some()) {
            self.switch_tab(index, window, cx);
            return;
        }
        if self.tabs.len() >= 64 {
            self.notice = Some(("The maximum is 64 tabs.".into(), true));
            return;
        }
        let root = if self.tab().path.is_dir() {
            self.tab().path.clone()
        } else {
            self.tab()
                .path
                .parent()
                .filter(|p| p.is_dir())
                .map(Path::to_path_buf)
                .unwrap_or_else(session::home)
        };
        let mut tab = Tab::new(self.next_tab, root);
        self.next_tab += 1;
        let screenshots = cx.new(|cx| crate::screenshot_window::ScreenshotTool::new(window, cx));
        tab.subscriptions.push(cx.subscribe_in(
            &screenshots,
            window,
            |this, _, event: &crate::screenshot_window::ScreenshotEvent, window, cx| match event {
                crate::screenshot_window::ScreenshotEvent::OpenFolder(path) => {
                    this.new_tab(path.clone(), window, cx)
                }
            },
        ));
        tab.screenshots = Some(screenshots);
        self.tabs.push(tab);
        self.switch_tab(self.tabs.len() - 1, window, cx);
    }
    fn terminal_tab(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if self.tabs.len() >= 64 {
            self.notice = Some(("The maximum is 64 tabs.".into(), true));
            cx.notify();
            return;
        }
        match crate::terminal_window::create(&path, window, cx) {
            Ok(terminal) => {
                let id = self.next_tab;
                self.next_tab += 1;
                let mut tab = Tab::new(id, terminal.read(cx).directory().to_path_buf());
                tab.terminal = Some(terminal);
                Self::bind_tab(&mut tab, window, cx);
                self.tabs.push(tab);
                self.switch_tab(self.tabs.len() - 1, window, cx);
            }
            Err(e) => self.result(Err(e), cx),
        }
    }
    fn bind_tab(tab: &mut Tab, window: &mut Window, cx: &mut Context<Self>) {
        tab.terminal_subscription = None;
        tab.subscriptions.clear();
        let id = tab.id;
        if let Some(terminal) = tab.terminal.clone() {
            tab.terminal_subscription = Some(cx.subscribe_in(
                &terminal,
                window,
                move |this, _, event: &crate::terminal_window::TerminalEvent, window, cx| {
                    use crate::terminal_window::TerminalEvent;
                    match event {
                        TerminalEvent::New(path) => this.terminal_tab(path.clone(), window, cx),
                        TerminalEvent::EndAll => cx.emit(ExplorerEvent::EndAllTerminals),
                        TerminalEvent::DirectoryChanged(path) => {
                            if let Some(tab) = this.tabs.iter_mut().find(|t| t.id == id) {
                                tab.path = path.clone();
                                cx.notify();
                            }
                        }
                        TerminalEvent::Close => {
                            this.remove_tab(id, window, cx);
                            cx.emit(ExplorerEvent::TerminalsChanged);
                        }
                        TerminalEvent::Changed => cx.emit(ExplorerEvent::TerminalsChanged),
                        TerminalEvent::Cancelled => cx.emit(ExplorerEvent::CancelClose),
                    }
                },
            ));
        }
        if let Some(storage) = &tab.storage {
            tab.subscriptions.push(cx.subscribe_in(
                storage,
                window,
                |this, _, event, window, cx| {
                    let crate::storage_window::StorageEvent::OpenFolder(path) = event;
                    this.new_tab(path.clone(), window, cx);
                },
            ));
        }
        if let Some(screenshots) = &tab.screenshots {
            tab.subscriptions.push(cx.subscribe_in(
                screenshots,
                window,
                |this, _, event, window, cx| {
                    let crate::screenshot_window::ScreenshotEvent::OpenFolder(path) = event;
                    this.new_tab(path.clone(), window, cx);
                },
            ));
        }
    }
    fn tab_directory(&self, cx: &App) -> PathBuf {
        if let Some(terminal) = &self.tab().terminal {
            return terminal.read(cx).current_directory();
        }
        let path = &self.tab().path;
        if path.is_dir() {
            path.clone()
        } else {
            path.parent().unwrap_or(Path::new("/")).to_path_buf()
        }
    }
    fn can_move_tab(&self, id: usize, cx: &App) -> bool {
        self.modal.is_none()
            && self.tabs.iter().find(|t| t.id == id).is_some_and(|tab| {
                tab.terminal.as_ref().is_none_or(|t| t.read(cx).can_move())
                    && tab.archive.as_ref().is_none_or(|t| !t.read(cx).busy())
                    && tab.screenshots.as_ref().is_none_or(|t| !t.read(cx).busy())
            })
    }
    fn detach_tab(
        &mut self,
        id: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Tab> {
        if !self.can_move_tab(id, cx) {
            return None;
        }
        let index = self.tabs.iter().position(|t| t.id == id)?;
        self.remember_layout();
        let mut tab = self.tabs.remove(index);
        // Listing results and file watchers belong to this Explorer's worker channel.
        tab.cancel.store(true, Ordering::Relaxed);
        tab.loading = false;
        tab.watch = None;
        tab.terminal_subscription = None;
        tab.subscriptions.clear();
        if self.tabs.is_empty() {
            self.tabs.push(Tab::new(self.next_tab, session::home()));
            self.next_tab += 1;
        }
        self.active = self
            .active
            .saturating_sub(usize::from(index < self.active))
            .min(self.tabs.len() - 1);
        self.restore_layout();
        self.switch_tab(self.active, window, cx);
        cx.notify();
        Some(tab)
    }
    fn attach_tab(&mut self, mut tab: Tab, window: &mut Window, cx: &mut Context<Self>) {
        // IDs are local to a pane; never keep a source ID in destination subscriptions.
        tab.id = self.next_tab;
        self.next_tab += 1;
        tab.cancel = Arc::new(AtomicBool::new(false));
        if let Some(terminal) = &tab.terminal {
            terminal.update(cx, |t, cx| t.rebind(window, cx));
        }
        if let Some(archive) = &tab.archive {
            archive.update(cx, |t, cx| t.rebind(window, cx));
        }
        if let Some(duplicates) = &tab.duplicates {
            duplicates.update(cx, |t, cx| t.rebind(window, cx));
        }
        if let Some(storage) = &tab.storage {
            storage.update(cx, |t, cx| t.rebind(window, cx));
        }
        Self::bind_tab(&mut tab, window, cx);
        let folder = !tab.is_tool();
        self.tabs.push(tab);
        let index = self.tabs.len() - 1;
        self.switch_tab(index, window, cx);
        if folder && !self.tabs[index].loading {
            self.load(index, self.tabs[index].recursive, cx);
        }
        cx.notify();
    }
    fn reorder_tab(&mut self, id: usize, direction: isize, cx: &mut Context<Self>) {
        let Some(index) = self.tabs.iter().position(|t| t.id == id) else {
            return;
        };
        let next = index
            .saturating_add_signed(direction)
            .min(self.tabs.len() - 1);
        let active_id = self.tab().id;
        self.tabs.swap(index, next);
        self.active = self.tabs.iter().position(|t| t.id == active_id).unwrap();
        self.save();
        cx.notify();
    }
    fn close_tab(&mut self, id: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.tabs.iter().position(|t| t.id == id) else {
            return;
        };
        if let Some(terminal) = self.tabs[index].terminal.clone() {
            self.switch_tab(index, window, cx);
            terminal.update(cx, |t, cx| {
                t.request_close(crate::terminal_window::Pending::Close, cx)
            });
            return;
        }
        if self.tabs[index]
            .archive
            .as_ref()
            .is_some_and(|t| t.read(cx).busy())
            || self.tabs[index]
                .screenshots
                .as_ref()
                .is_some_and(|t| t.read(cx).busy())
        {
            self.notice = Some((
                "Finish or cancel the screenshot/archive operation before closing this tab.".into(),
                true,
            ));
            cx.notify();
            return;
        }
        if self.tabs.len() == 1 {
            if self.pane_mode {
                self.remove_tab(id, window, cx);
            } else if self.workspace_child {
                cx.emit(ExplorerEvent::CloseWindow);
            } else {
                self.perform(Action::Quit, window, cx);
            }
        } else {
            self.remove_tab(id, window, cx);
        }
    }
    fn remove_tab(&mut self, id: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.tabs.iter().position(|t| t.id == id) else {
            return;
        };
        self.remember_layout();
        self.tabs[index].cancel.store(true, Ordering::Relaxed);
        self.tabs.remove(index);
        if self.tabs.is_empty() {
            let id = self.next_tab;
            self.next_tab += 1;
            self.tabs.push(Tab::new(id, session::home()));
        }
        if index < self.active {
            self.active -= 1;
        }
        self.active = self.active.min(self.tabs.len() - 1);
        // switch_tab saves the outgoing presentation; restore the survivor first.
        self.restore_layout();
        self.switch_tab(self.active, window, cx);
        cx.notify();
    }
    fn review_terminal(
        &mut self,
        reason: crate::terminal_window::Pending,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let next = self.tabs.iter().enumerate().find_map(|(i, tab)| {
            tab.terminal
                .as_ref()
                .filter(|t| t.read(cx).running())
                .map(|t| (i, t.clone()))
        });
        if let Some((index, terminal)) = next {
            self.switch_tab(index, window, cx);
            terminal.update(cx, |t, cx| t.request_close(reason, cx));
            cx.notify();
            true
        } else {
            false
        }
    }
    fn selected(&self) -> Vec<PathBuf> {
        self.visible
            .iter()
            .filter_map(|i| {
                let e = &self.tab().entries[*i];
                self.tab()
                    .selected
                    .contains(&e.path)
                    .then(|| e.path.clone())
            })
            .collect()
    }
    fn selected_entries(&self) -> Vec<Entry> {
        self.visible
            .iter()
            .filter_map(|i| {
                let e = &self.tab().entries[*i];
                self.tab().selected.contains(&e.path).then(|| e.clone())
            })
            .collect()
    }
    fn select(&mut self, index: usize, modifiers: Modifiers, cx: &mut Context<Self>) {
        if index >= self.visible.len() {
            return;
        }
        let path = self.tab().entries[self.visible[index]].path.clone();
        self.tab_mut().cursor = Some(path.clone());
        if self.tab().anchor.is_none() {
            self.tab_mut().anchor = Some(path.clone());
        }
        if modifiers.shift {
            let anchor = self
                .tab()
                .anchor
                .as_ref()
                .and_then(|anchor| self.row_index(self.tab().id, anchor))
                .unwrap_or(index);
            let paths: Vec<_> = (anchor.min(index)..=anchor.max(index))
                .map(|i| self.tab().entries[self.visible[i]].path.clone())
                .collect();
            if !modifiers.platform {
                self.tab_mut().selected.clear();
            }
            self.tab_mut().selected.extend(paths);
        } else if modifiers.platform {
            if !self.tab_mut().selected.remove(&path) {
                self.tab_mut().selected.insert(path.clone());
            }
            self.tab_mut().anchor = Some(path);
        } else {
            self.tab_mut().selected.clear();
            self.tab_mut().selected.insert(path.clone());
            self.tab_mut().anchor = Some(path);
        }
        self.update_preview(cx);
        cx.notify();
    }
    fn row_index(&self, tab: usize, path: &Path) -> Option<usize> {
        if self.tab().id != tab {
            return None;
        }
        self.visible
            .iter()
            .position(|index| self.tab().entries[*index].path == path)
    }
    fn trace(&self, event: &str) {
        #[cfg(not(test))]
        {
            use std::io::Write;
            let _ = (|| -> std::io::Result<()> {
                let location = Session::location();
                let directory = location.parent().unwrap();
                std::fs::create_dir_all(directory)?;
                let path = directory.join("input.log");
                if std::fs::metadata(&path).is_ok_and(|m| m.len() > 128 * 1024) {
                    std::fs::rename(&path, directory.join("input.previous.log"))?;
                }
                let mut file = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(path)?;
                writeln!(
                    file,
                    "{:?} v{} pid={} {}",
                    std::time::SystemTime::now(),
                    env!("CARGO_PKG_VERSION"),
                    std::process::id(),
                    event
                )
            })();
        }
        #[cfg(test)]
        let _ = event;
    }
    fn press_entry(
        &mut self,
        tab: usize,
        entry: &Entry,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.modal.is_some() || self.menu.is_some() {
            return;
        }
        if !self.type_ahead.prefix().is_empty() {
            self.type_ahead.clear();
            cx.notify();
        }
        let Some(index) = self.row_index(tab, &entry.path) else {
            return;
        };
        self.focus.focus(window);
        self.clicks
            .begin_press((f32::from(event.position.x), f32::from(event.position.y)));
        let activate = self
            .clicks
            .press(tab, &entry.path, Instant::now(), event.click_count);
        self.trace(&format!(
            "row-down count={} activate={} selected={} path={:?}",
            event.click_count,
            activate,
            self.tab().selected.contains(&entry.path),
            entry.path
        ));
        if activate {
            self.select(index, Modifiers::none(), cx);
            self.open_entry(entry, window, cx);
            cx.stop_propagation();
        }
    }
    fn open_entry(&mut self, entry: &Entry, window: &mut Window, cx: &mut Context<Self>) {
        if self.in_trash() {
            self.result(native::quick_look(&[entry.path.clone()]), cx);
            return;
        }
        self.trace(&format!("open {:?}", entry.path));
        let content_needle = explorer::search::Query::parse(&self.tab().query)
            .ok()
            .and_then(|q| q.content);
        match Entry::read_for_open(entry.path.clone()) {
            Ok(current) if current.navigable() => self.navigate(current.path, cx),
            Ok(current) if explorer::archive::supports(&current.path) => {
                self.archive_tab(current.path, window, cx)
            }
            Ok(current) => {
                let result =
                    if entry.content_match.is_some() || explorer::editor::supports(&current.path) {
                        crate::editor_window::open_at(
                            &current.path,
                            entry.content_match,
                            content_needle.as_deref(),
                            cx,
                        )
                    } else if let Some(kind) = explorer::media::kind(&current.path) {
                        native::open_media(&current.path, kind)
                    } else {
                        native::open(&current.path)
                    };
                self.result(result, cx);
            }
            Err(error) => self.result(
                Err(std::io::Error::new(
                    error.kind(),
                    format!("Cannot open {}: {error}", entry.path.display()),
                )),
                cx,
            ),
        }
    }
    fn cancel_sizes(&mut self) {
        if let Some(worker) = self.size_worker.take() {
            worker.cancel.store(true, Ordering::Relaxed);
        }
        self.size_queue.clear();
        self.size_generation += 1;
        self.folder_sizes
            .retain(|_, value| !matches!(value, SizeValue::Calculating));
        self.size_sort_dirty = false;
    }
    fn request_sizes(&mut self, paths: Vec<PathBuf>, force: bool) {
        if force {
            self.cancel_sizes();
        }
        for path in paths {
            if force || !self.folder_sizes.contains_key(&path) {
                self.folder_sizes
                    .insert(path.clone(), SizeValue::Calculating);
                self.size_queue.push_back(path);
            }
        }
        self.start_size_worker();
    }
    fn invalidate_sizes(&mut self, paths: &[PathBuf]) {
        if paths.is_empty() {
            return;
        }
        let affected = |folder: &Path| {
            paths
                .iter()
                .any(|path| folder.starts_with(path) || path.starts_with(folder))
        };
        let pending: Vec<_> = self
            .folder_sizes
            .iter()
            .filter(|(path, value)| matches!(value, SizeValue::Calculating) && !affected(path))
            .map(|(path, _)| path.clone())
            .collect();
        // Reject late results, then resume unaffected calculations with the new generation.
        self.cancel_sizes();
        self.folder_sizes.retain(|path, _| !affected(path));
        self.request_sizes(pending, false);
        self.size_sort_dirty = self.sort == Sort::Size || self.presentation.group == Group::Size;
    }
    fn start_size_worker(&mut self) {
        if self.size_worker.is_some() {
            return;
        }
        let Some(path) = self.size_queue.pop_front() else {
            return;
        };
        let cancel = Arc::new(AtomicBool::new(false));
        self.size_worker = Some(SizeWorker {
            cancel: cancel.clone(),
        });
        let tx = self.tx.clone();
        let generation = self.size_generation;
        std::thread::spawn(move || {
            let result = fs::folder_size(&path, &cancel);
            let _ = tx.send(Message::FolderSize {
                generation,
                path,
                result,
            });
        });
    }
    fn entry_bytes(&self, entry: &Entry) -> Option<u64> {
        if !entry.directory {
            return Some(entry.bytes);
        }
        match self.folder_sizes.get(&entry.path) {
            Some(SizeValue::Ready(size)) => Some(size.bytes),
            _ => None,
        }
    }
    fn size_label(&self, entry: &Entry, detailed: bool) -> String {
        if !entry.directory {
            return if detailed {
                format!("{} ({} bytes)", fs::human_size(entry.bytes), entry.bytes)
            } else {
                fs::human_size(entry.bytes)
            };
        }
        match self.folder_sizes.get(&entry.path) {
            Some(SizeValue::Ready(size)) => {
                let bytes = if detailed {
                    format!(
                        "{} ({} bytes) · {} files, {} folders, {} links",
                        fs::human_size(size.bytes),
                        size.bytes,
                        size.files,
                        size.folders,
                        size.links
                    )
                } else {
                    fs::human_size(size.bytes)
                };
                if size.skipped > 0 {
                    if detailed {
                        format!("{bytes} · partial ({} unreadable)", size.skipped)
                    } else {
                        format!("≥ {bytes}")
                    }
                } else {
                    bytes
                }
            }
            Some(SizeValue::Calculating) => "Calculating…".into(),
            Some(SizeValue::Failed(error)) => {
                if detailed {
                    format!("Unavailable: {error}")
                } else {
                    "Unavailable".into()
                }
            }
            None => {
                if detailed {
                    "Not calculated".into()
                } else {
                    "—".into()
                }
            }
        }
    }
    fn update_preview(&mut self, _cx: &mut Context<Self>) {
        let paths = self.selected();
        let path = if paths.len() == 1 {
            Some(paths[0].clone())
        } else {
            None
        };
        if path == self.preview_path {
            return;
        }
        self.preview_path = path.clone();
        self.preview_body.clear();
        if let Some(path) = path {
            if path.is_dir() {
                self.request_sizes(vec![path.clone()], false);
            }
            let tx = self.tx.clone();
            std::thread::spawn(move || {
                let body = if path.is_dir() {
                    "Folder · double-click to browse\n\nPress Space to open Quick Look.".into()
                } else {
                    fs::preview_text(&path).unwrap_or_else(|e| e.to_string())
                };
                let _ = tx.send(Message::Preview { path, body });
            });
        }
    }
    fn poll(&mut self, cx: &mut Context<Self>) {
        if self.type_ahead.expire(Instant::now()) {
            cx.notify();
        }
        let interacting = self.clicks.is_interacting(Instant::now());
        let mut messages = Vec::new();
        if !interacting {
            messages.extend(self.deferred_listing.take());
        }
        messages.extend(self.rx.try_iter());
        for message in messages {
            if interacting
                && matches!(&message, Message::Loaded {tab,revision,..} if *tab == self.tab().id && *revision == self.tab().revision)
            {
                self.deferred_listing = Some(message);
                continue;
            }
            match message {
                Message::FolderSize {
                    generation,
                    path,
                    result,
                } => {
                    if generation == self.size_generation {
                        self.size_worker = None;
                        self.folder_sizes.insert(
                            path,
                            match result {
                                Ok(size) => SizeValue::Ready(size),
                                Err(error) => SizeValue::Failed(error.to_string()),
                            },
                        );
                        self.size_sort_dirty =
                            self.sort == Sort::Size || self.presentation.group == Group::Size;
                        self.start_size_worker();
                        cx.notify();
                    }
                }
                Message::TerminalOpened(result) => {
                    match result {
                        Ok(path) => {
                            self.notice =
                                Some((format!("Opened Terminal in {}", path.display()), false))
                        }
                        Err(error) => self.result(Err(error), cx),
                    }
                    cx.notify();
                }
                Message::Loaded {
                    tab,
                    revision,
                    result,
                } => {
                    if let Some(index) = self
                        .tabs
                        .iter()
                        .position(|t| t.id == tab && t.revision == revision)
                    {
                        let t = &mut self.tabs[index];
                        t.loading = false;
                        match result {
                            Ok(listing) => {
                                t.entries = listing.entries;
                                t.issue = if listing.truncated {
                                    Some(
                                        "Showing the first 10,000 results. Refine your search."
                                            .into(),
                                    )
                                } else if listing.skipped > 0 {
                                    Some(format!("{} inaccessible items skipped", listing.skipped))
                                } else {
                                    None
                                };
                            }
                            Err(e) => {
                                t.entries.clear();
                                t.issue = Some(
                                    if t.path == trash::home_root()
                                        && e.kind() == std::io::ErrorKind::PermissionDenied
                                    {
                                        "macOS denied access to Trash. Enable Explorer in System Settings → Privacy & Security → Full Disk Access, then Refresh.".into()
                                    } else {
                                        format!("Unable to read {}: {e}", t.path.display())
                                    },
                                );
                            }
                        }
                        if index == self.active {
                            self.rebuild(cx);
                        }
                    }
                }
                Message::ApplicationOpened(result) => self.result(result, cx),
                Message::Preview { path, body } => {
                    if self.preview_path.as_ref() == Some(&path) {
                        self.preview_body = body;
                        cx.notify();
                    }
                }
                Message::Tree { path, children } => {
                    self.tree.insert(path, children);
                    cx.notify();
                }
                Message::GitStatus {
                    tab,
                    revision,
                    status,
                } => {
                    if let Some(index) = self
                        .tabs
                        .iter()
                        .position(|t| t.id == tab && t.revision == revision)
                    {
                        self.tabs[index].git = status;
                        if index == self.active {
                            cx.notify();
                        }
                    }
                }
            }
        }
        if self.size_sort_dirty && !self.clicks.is_interacting(Instant::now()) {
            self.size_sort_dirty = false;
            self.rebuild(cx);
        }
        let events: Vec<_> = self
            .running
            .as_ref()
            .map(|r| r.rx.try_iter().collect())
            .unwrap_or_default();
        for event in events {
            match event {
                JobEvent::Progress { label, bytes } => {
                    let _ = label;
                    if let Some(r) = &mut self.running {
                        r.bytes = bytes;
                    }
                    cx.notify();
                }
                JobEvent::Done {
                    changes,
                    errors,
                    summary,
                    remaining_undo,
                    remaining_cut,
                    retry,
                } => {
                    if retry.is_some() {
                        self.retry = retry;
                    }
                    self.conflict = None;
                    let running = self.running.take();
                    let cut_version = running
                        .as_ref()
                        .and_then(|running| running.cut_clipboard_version);
                    if let (Some(version), Some(pending)) = (cut_version, remaining_cut) {
                        self.finish_cut(version, native::clipboard_version(), pending);
                    }
                    let mut size_paths = running
                        .map(|running| running.size_paths)
                        .unwrap_or_default();
                    for change in &changes {
                        size_paths.push(change.current.clone());
                        size_paths.extend(change.original.clone());
                    }
                    self.invalidate_sizes(&size_paths);
                    if let Some(peer) = self.other.as_ref().and_then(|peer| peer.upgrade()) {
                        peer.update(cx, |peer, cx| {
                            peer.invalidate_sizes(&size_paths);
                            cx.notify();
                        });
                    }
                    if let Some(records) = remaining_undo {
                        if !records.is_empty() {
                            self.undo.push(records);
                        }
                    } else if !changes.is_empty() {
                        self.undo.push(changes);
                        if self.undo.len() > 30 {
                            self.undo.remove(0);
                        }
                    }
                    self.notice = Some((
                        if errors.is_empty() {
                            summary
                        } else {
                            format!("{summary} · {}", errors.join("\n"))
                        },
                        !errors.is_empty(),
                    ));
                    self.tree.clear();
                    self.preview_path = None;
                    self.load(self.active, self.tab().recursive, cx);
                    cx.notify();
                }
                JobEvent::Conflict {
                    source,
                    target,
                    reply,
                } => {
                    self.conflict = Some(Conflict {
                        source,
                        target,
                        reply,
                        all: false,
                    });
                    cx.notify();
                }
            }
        }
        for tab in &mut self.tabs {
            if tab.watch.as_ref().is_some_and(|(_, watch)| watch.changed()) {
                tab.watch_dirty = true;
                tab.watch = None;
            }
        }
        if !self.clicks.is_interacting(Instant::now()) && self.modal.is_none() {
            let refresh: Vec<_> = self
                .tabs
                .iter()
                .enumerate()
                .filter(|(_, tab)| {
                    !tab.is_tool()
                        && !tab.loading
                        && !tab.recursive
                        && (tab.watch_dirty && tab.refreshed.elapsed() > Duration::from_millis(250)
                            || tab.refreshed.elapsed() > Duration::from_secs(4))
                })
                .map(|(i, _)| i)
                .collect();
            for index in refresh {
                self.load(index, false, cx);
            }
        }
        if self.running.is_none() {
            if let Some(queued) = self.queue.pop_front() {
                self.launch(queued, cx);
            }
        }
    }
    fn start(&mut self, job: Job, label: &str, cx: &mut Context<Self>) {
        let label = if let Job::Transfer {
            paths, destination, ..
        } = &job
        {
            format!("{label}: {} items → {}", paths.len(), destination.display())
        } else {
            label.into()
        };
        let cut_version =
            matches!(&job, Job::Transfer { paths,cut: true, .. } if self.cut && *paths==self.clipboard).then_some(self.clipboard_version);
        let queued = Queued {
            job,
            label,
            cut_version,
        };
        if self.running.is_some() {
            self.queue.push_back(queued);
            self.queue_visible = true;
            cx.notify();
            return;
        }
        self.launch(queued, cx);
    }
    fn launch(&mut self, queued: Queued, cx: &mut Context<Self>) {
        let size_paths = queued.job.affected_paths();
        let (tx, rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let control = Arc::new(jobs::Control::new(cancel.clone(), true));
        let worker_control = control.clone();
        let worker =
            std::thread::spawn(move || jobs::run_controlled(queued.job, worker_control, tx));
        self.running = Some(Running {
            size_paths,
            cut_clipboard_version: queued.cut_version,
            cancel,
            rx,
            label: queued.label,
            bytes: 0,
            worker: Some(worker),
            control,
        });
        cx.notify();
    }
    fn batch_plan(&self, cx: &App) -> std::io::Result<Vec<explorer::batch::Rename>> {
        let Some(Modal::BatchRename(paths)) = &self.modal else {
            return Ok(vec![]);
        };
        explorer::batch::plan(
            paths,
            &explorer::batch::Rules {
                pattern: self.batch_pattern.read(cx).value().to_owned(),
                find: self.batch_find.read(cx).value().to_owned(),
                replacement: self.batch_replace.read(cx).value().to_owned(),
                scope: self.batch_scope,
                start: self.batch_start.read(cx).value().parse().map_err(|_| {
                    std::io::Error::other("First number must be a nonnegative integer.")
                })?,
            },
        )
    }
    fn result(&mut self, result: std::io::Result<()>, cx: &mut Context<Self>) {
        if let Err(e) = result {
            self.trace(&format!("error {e}"));
            self.notice = Some((e.to_string(), true));
            cx.notify();
        }
    }
    fn launch_with(&self, application: PathBuf, paths: Vec<PathBuf>) {
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(Message::ApplicationOpened(native::open_with(
                &application,
                &paths,
            )));
        });
    }
    fn finish_cut(&mut self, started_version: i64, system_version: i64, pending: Vec<PathBuf>) {
        if self.clipboard_version != started_version || !self.cut {
            return;
        }
        self.clipboard = if system_version == started_version {
            pending
        } else {
            vec![]
        };
        self.cut = !self.clipboard.is_empty();
    }
    fn show_modal(
        &mut self,
        modal: Modal,
        value: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.menu = None;
        self.modal_error = None;
        let needs_input = matches!(modal, Modal::Create { .. } | Modal::Rename(_));
        let is_palette = matches!(modal, Modal::CommandPalette);
        self.modal = Some(modal);
        if is_palette {
            self.palette_index = 0;
            self.palette_query.update(cx, |input, cx| {
                input.set("", cx);
                input.activate(window, cx);
            });
            cx.notify();
            return;
        }
        if !needs_input {
            self.focus.focus(window);
        }
        self.field.update(cx, |field, cx| {
            field.set(value, cx);
            if needs_input {
                field.activate(window, cx);
            }
        });
        cx.notify();
    }
    fn close_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.modal = None;
        self.modal_error = None;
        self.focus.focus(window);
        cx.notify();
    }
    fn submit_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(modal) = self.modal.clone() else {
            return;
        };
        let name = self.field.read(cx).value().to_owned();
        let job = match modal {
            Modal::Create { parent, directory } => {
                if let Err(e) = fs::validate_name(&name) {
                    self.modal_error = Some(e.to_string());
                    cx.notify();
                    return;
                }
                Job::Create {
                    parent,
                    name,
                    directory,
                }
            }
            Modal::Rename(path) => {
                if let Err(e) = fs::validate_name(&name) {
                    self.modal_error = Some(e.to_string());
                    cx.notify();
                    return;
                }
                Job::Rename { path, name }
            }
            Modal::Trash(paths) => Job::Trash(paths),
            Modal::DeleteTrash { items, .. } => Job::DeleteTrash(items),
            Modal::BatchRename(_) => match self.batch_plan(cx) {
                Ok(plan) if !plan.is_empty() => Job::BatchRename(plan),
                Ok(_) => {
                    self.modal_error = Some("The preview contains no changes.".into());
                    cx.notify();
                    return;
                }
                Err(error) => {
                    self.modal_error = Some(error.to_string());
                    cx.notify();
                    return;
                }
            },
            _ => {
                self.close_modal(window, cx);
                return;
            }
        };
        if self.running.is_some() {
            self.modal_error = Some("An operation is already running.".into());
            cx.notify();
            return;
        }
        self.close_modal(window, cx);
        self.start(job, "Working…", cx);
    }
    fn terminal_path(&self, cx: &App) -> PathBuf {
        if let Some(terminal) = &self.tab().terminal {
            return terminal.read(cx).current_directory();
        }
        if !self
            .menu
            .as_ref()
            .is_some_and(|menu| menu.kind == MenuKind::Background)
        {
            let paths = self.selected();
            if paths.len() == 1 {
                return paths[0].clone();
            }
        }
        self.tab().path.clone()
    }
    fn in_trash(&self) -> bool {
        self.tab().path == trash::home_root()
    }
    fn drop_files(
        &mut self,
        paths: Vec<PathBuf>,
        destination: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if destination == trash::home_root() {
            self.show_modal(Modal::Trash(paths), "", window, cx);
        } else {
            self.start(
                Job::Transfer {
                    paths,
                    destination,
                    cut: false,
                },
                "Copying files",
                cx,
            );
        }
    }
    fn trash_items(&self, all: bool) -> std::io::Result<Vec<TrashItem>> {
        if !self.in_trash() {
            return Err(std::io::Error::other("Open Trash to manage deleted items"));
        }
        let history = TrashHistory::load(&TrashHistory::location());
        let roots = trash::roots();
        let entries = if all {
            self.tab().entries.clone()
        } else {
            self.selected_entries()
        };
        entries
            .into_iter()
            .map(|entry| TrashItem::read(&entry.path, &roots, &history))
            .collect()
    }
    fn palette_items(&self, cx: &App) -> Vec<PaletteItem> {
        let query = self.palette_query.read(cx).value().trim().to_lowercase();
        let command_only = query.starts_with('>');
        let needle = query.trim_start_matches('>').trim();
        let mut items = Vec::new();
        let commands: &[(&str, &str, &'static str, &'static str, Action)] = &[
            (
                "Screenshots…",
                "Capture an area, a window, or the main screen into a dedicated folder",
                "⌥⌘S",
                "camera",
                Action::Screenshots,
            ),
            (
                "Find large folders (Storage Analyzer)…",
                "Scan subfolders up to 10 levels deep by size",
                "",
                "drive",
                Action::StorageAnalyzer,
            ),
            (
                "Find duplicates…",
                "Find duplicate files and folders by name or SHA-256",
                "",
                "search",
                Action::Duplicates,
            ),
            (
                "Compare folders…",
                "Compare two folders byte-for-byte",
                "",
                "folder",
                Action::Compare,
            ),
            (
                "Toggle dual panes",
                "Split or unsplit the Explorer workspace",
                "",
                "preview",
                Action::Split,
            ),
            (
                "Calculate all folder sizes",
                "Measure recursive sizes for folders in this listing",
                "",
                "drive",
                Action::FolderSizes,
            ),
            (
                "Batch rename selected…",
                "Pattern rename with preview and undo",
                "",
                "rename",
                Action::BatchRename,
            ),
            (
                "New folder",
                "Create a folder in the current directory",
                "⇧⌘N",
                "folder",
                Action::NewFolder,
            ),
            (
                "New text file",
                "Create an empty file in the current directory",
                "",
                "file",
                Action::NewFile,
            ),
            (
                "New tab",
                "Open a new folder tab",
                "⌘T",
                "plus",
                Action::NewTab,
            ),
            (
                "Toggle hidden files",
                "Show or hide dotfiles and hidden items",
                "⇧⌘.",
                "eye",
                Action::Hidden,
            ),
            (
                "Toggle preview pane",
                "Show or hide the Details & Preview sidebar",
                "⇧⌘P",
                "preview",
                Action::Preview,
            ),
            (
                "Details view",
                "Switch to multi-column table view",
                "⌘1",
                "list",
                Action::List,
            ),
            (
                "Large icons view",
                "Switch to four-column grid view",
                "⌘2",
                "grid",
                Action::Grid,
            ),
            (
                "Toggle dark / light theme",
                "Switch appearance theme",
                "",
                "sun",
                Action::Dark,
            ),
            (
                "Open in Terminal",
                "Open Terminal at the selected or current folder",
                "",
                "terminal",
                Action::Terminal,
            ),
            (
                "Open built-in terminal tab",
                "Start an independent shell in the selected or current folder",
                "",
                "terminal",
                Action::BuiltinTerminal,
            ),
            (
                "Show in Finder",
                "Reveal in macOS Finder",
                "",
                "folder",
                Action::Reveal,
            ),
            (
                "Transfer queue",
                "Show or hide queued file operations",
                "",
                "copy",
                Action::Queue,
            ),
            (
                "Search filters help…",
                "Syntax guide for name:, content:, ext:, min:, max:, after:, before:",
                "",
                "help",
                Action::SearchHelp,
            ),
            (
                "Refresh folder",
                "Reload current listing",
                "⌘R",
                "refresh",
                Action::Refresh,
            ),
            (
                "Go Home",
                "Navigate to your Home folder",
                "⇧⌘H",
                "home",
                Action::Home,
            ),
            ("Go Up", "Navigate to parent folder", "⌘↑", "up", Action::Up),
        ];
        for (title, subtitle, shortcut, glyph, action) in commands {
            items.push(PaletteItem {
                title: (*title).into(),
                subtitle: (*subtitle).into(),
                shortcut,
                glyph,
                target: PaletteTarget::Action(*action),
            });
        }
        for (view, action) in [
            (View::ExtraLargeIcons, Action::ExtraLargeIcons),
            (View::MediumIcons, Action::MediumIcons),
            (View::SmallIcons, Action::SmallIcons),
            (View::List, Action::SimpleList),
            (View::Tiles, Action::Tiles),
            (View::Content, Action::Content),
            (View::Compact, Action::Compact),
        ] {
            items.push(PaletteItem {
                title: format!("{} view", view.label()),
                subtitle: "Change this folder's layout".into(),
                shortcut: "",
                glyph: "grid",
                target: PaletteTarget::Action(action),
            });
        }
        for (title, action) in [
            ("Group by type", Action::GroupKind),
            ("Group by extension", Action::GroupExtension),
            ("Group by date modified", Action::GroupModified),
            ("Group by size", Action::GroupSize),
            ("Remove grouping", Action::GroupNone),
            ("Choose columns…", Action::Columns),
            ("Open With…", Action::OpenWith),
        ] {
            items.push(PaletteItem {
                title: title.into(),
                subtitle: "Folder views and file actions".into(),
                shortcut: "",
                glyph: "list",
                target: PaletteTarget::Action(action),
            });
        }
        if !command_only {
            for (idx, tab) in self.tabs.iter().enumerate() {
                if idx == self.active {
                    continue;
                }
                let name = tab.title(cx);
                items.push(PaletteItem {
                    title: format!("Switch to tab: {name}"),
                    subtitle: tab.path.to_string_lossy().into_owned(),
                    shortcut: "Tab",
                    glyph: tab.glyph(),
                    target: PaletteTarget::SwitchTab(idx),
                });
            }
            for fav in &self.settings.favorites {
                items.push(PaletteItem {
                    title: format!("Pinned: {}", display_name(fav)),
                    subtitle: fav.to_string_lossy().into_owned(),
                    shortcut: "Pin",
                    glyph: "pin",
                    target: PaletteTarget::Navigate(fav.clone()),
                });
            }
            let home = session::home();
            for (label, glyph, path) in [
                ("Home", "home", home.clone()),
                ("Desktop", "desktop", home.join("Desktop")),
                ("Downloads", "download", home.join("Downloads")),
                ("Documents", "file", home.join("Documents")),
                ("Applications", "grid", PathBuf::from("/Applications")),
                ("Trash", "trash", trash::home_root()),
            ] {
                items.push(PaletteItem {
                    title: format!("Go to {label}"),
                    subtitle: path.to_string_lossy().into_owned(),
                    shortcut: "Go",
                    glyph,
                    target: PaletteTarget::Navigate(path),
                });
            }
            if !self.tab().is_tool() {
                for entry in self.tab().entries.iter().take(250) {
                    items.push(PaletteItem {
                        title: entry.name.clone(),
                        subtitle: if entry.navigable() {
                            format!("Folder in {}", display_name(&self.tab().path))
                        } else {
                            format!("{} · {}", entry.kind, fs::human_size(entry.bytes))
                        },
                        shortcut: if entry.navigable() { "Browse" } else { "Open" },
                        glyph: entry.icon(),
                        target: if entry.navigable() {
                            PaletteTarget::Navigate(entry.path.clone())
                        } else {
                            PaletteTarget::OpenEntry(entry.clone())
                        },
                    });
                }
            }
        }
        if needle.is_empty() {
            items.truncate(40);
            return items;
        }
        let mut scored: Vec<(i32, usize, PaletteItem)> = items
            .into_iter()
            .enumerate()
            .filter_map(|(idx, item)| {
                let title_lower = item.title.to_lowercase();
                let sub_lower = item.subtitle.to_lowercase();
                let score = if title_lower == needle {
                    1000
                } else if title_lower.starts_with(needle) {
                    800
                } else if let Some(pos) = title_lower.find(needle) {
                    600 - (pos as i32).min(200)
                } else if sub_lower.contains(needle) {
                    350
                } else if fuzzy_subsequence(&title_lower, needle) {
                    200
                } else {
                    return None;
                };
                Some((score, idx, item))
            })
            .collect();
        scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        scored
            .into_iter()
            .take(40)
            .map(|(_, _, item)| item)
            .collect()
    }
    fn execute_palette_item(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let items = self.palette_items(cx);
        let Some(item) = items.get(self.palette_index).cloned() else {
            self.close_modal(window, cx);
            return;
        };
        self.close_modal(window, cx);
        self.run_palette_target(item.target, window, cx);
    }
    fn run_palette_target(
        &mut self,
        target: PaletteTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match target {
            PaletteTarget::Action(action) => self.perform(action, window, cx),
            PaletteTarget::Navigate(path) => {
                if self.tab().is_tool() {
                    self.new_tab(path, window, cx);
                } else {
                    self.navigate(path, cx);
                }
            }
            PaletteTarget::SwitchTab(index) => self.switch_tab(index, window, cx),
            PaletteTarget::OpenEntry(entry) => {
                if let Some(index) = self.row_index(self.tab().id, &entry.path) {
                    self.select(index, Modifiers::none(), cx);
                }
                self.open_entry(&entry, window, cx);
            }
        }
    }
    pub fn perform(&mut self, action: Action, window: &mut Window, cx: &mut Context<Self>) {
        if self.tab().is_tool()
            && !matches!(
                action,
                Action::NewTab
                    | Action::FolderTab
                    | Action::TerminalTab
                    | Action::NewWindow
                    | Action::FolderWindow
                    | Action::TerminalWindow
                    | Action::CloseTab
                    | Action::Quit
                    | Action::Dark
                    | Action::Help
                    | Action::Split
                    | Action::Queue
                    | Action::CommandPalette
                    | Action::Duplicates
                    | Action::StorageAnalyzer
                    | Action::Screenshots
                    | Action::BuiltinTerminal
            )
        {
            return;
        }
        let background_menu = self
            .menu
            .as_ref()
            .is_some_and(|menu| menu.kind == MenuKind::Background);
        let terminal_path = matches!(action, Action::Terminal | Action::BuiltinTerminal)
            .then(|| self.terminal_path(cx));
        let menu_position = self
            .menu
            .as_ref()
            .map(|menu| menu.position)
            .unwrap_or(point(px(400.), px(180.)));
        let all_sizes = self
            .menu
            .as_ref()
            .is_some_and(|menu| matches!(menu.kind, MenuKind::Background | MenuKind::View));
        self.menu = None;
        if self.running.is_some()
            && matches!(
                action,
                Action::RestoreTrash
                    | Action::RestoreTrashTo
                    | Action::DeleteForever
                    | Action::EmptyTrash
                    | Action::NewFolder
                    | Action::NewFile
                    | Action::Rename
                    | Action::Trash
                    | Action::Undo
                    | Action::Compress
            )
        {
            self.notice = Some((
                "Wait for the current operation to finish, or cancel it.".into(),
                true,
            ));
            cx.notify();
            return;
        }
        if self.in_trash()
            && matches!(
                action,
                Action::NewFolder
                    | Action::NewFile
                    | Action::Rename
                    | Action::Duplicate
                    | Action::Paste
                    | Action::Compress
                    | Action::Extract
                    | Action::BatchRename
                    | Action::MoveOther
            )
        {
            self.notice = Some(("Restore or delete items from Trash.".into(), true));
            cx.notify();
            return;
        }
        let paths = self.selected();
        match action {
            Action::Screenshots => self.screenshots_tab(window, cx),
            Action::Duplicates => self.duplicate_tab(window, cx),
            Action::StorageAnalyzer => {
                let selected = self.selected_entries();
                let root = if selected.len() == 1 && selected[0].navigable() {
                    selected[0].path.clone()
                } else {
                    self.tab().path.clone()
                };
                self.storage_tab(root, window, cx);
            }
            Action::CommandPalette => {
                self.show_modal(Modal::CommandPalette, "", window, cx);
            }
            Action::Split => cx.emit(ExplorerEvent::Split),
            Action::CopyOther | Action::MoveOther => {
                if let Some(peer) = self.other.as_ref().and_then(|p| p.upgrade()) {
                    let target = peer.read(cx).tab().path.clone();
                    if target == trash::home_root() {
                        self.notice = Some((
                            "Choose a normal destination folder in the other pane.".into(),
                            true,
                        ));
                    } else if !paths.is_empty() {
                        self.start(
                            Job::Transfer {
                                paths,
                                destination: target,
                                cut: action == Action::MoveOther,
                            },
                            if action == Action::MoveOther {
                                "Moving to other pane"
                            } else {
                                "Copying to other pane"
                            },
                            cx,
                        );
                    }
                } else {
                    self.notice = Some(("Enable dual panes first.".into(), true));
                }
            }
            Action::Compare => {
                if let Some(peer) = self.other.as_ref().and_then(|p| p.upgrade()) {
                    let target = peer.read(cx).tab().path.clone();
                    crate::tools_window::compare(self.tab().path.clone(), target, cx);
                } else {
                    let root = self.tab().path.clone();
                    let picker = cx.prompt_for_paths(PathPromptOptions {
                        files: false,
                        directories: true,
                        multiple: false,
                        prompt: Some("Compare with this folder".into()),
                    });
                    cx.spawn(async move |_, cx| {
                        if let Ok(Ok(Some(paths))) = picker.await {
                            if let Some(other) = paths.into_iter().next() {
                                let _ =
                                    cx.update(|cx| crate::tools_window::compare(root, other, cx));
                            }
                        }
                    })
                    .detach();
                }
            }
            Action::BatchRename => {
                if !paths.is_empty() {
                    self.batch_pattern
                        .update(cx, |input, cx| input.set("{name}{ext}", cx));
                    self.batch_find.update(cx, |input, cx| input.set("", cx));
                    self.batch_replace.update(cx, |input, cx| input.set("", cx));
                    self.batch_scope = explorer::batch::MatchScope::default();
                    self.batch_start.update(cx, |input, cx| input.set("1", cx));
                    self.show_modal(Modal::BatchRename(paths), "", window, cx);
                    self.batch_pattern
                        .update(cx, |input, cx| input.activate(window, cx));
                }
            }
            Action::SearchHelp => self.show_modal(Modal::SearchHelp, "", window, cx),
            Action::Queue => self.queue_visible = !self.queue_visible,
            Action::Retry => {
                if let Some(job) = self.retry.take() {
                    self.start(job, "Retrying failed items", cx);
                }
            }
            Action::RestoreTrash | Action::RestoreTrashTo => match self.trash_items(false) {
                Ok(items) if !items.is_empty() => {
                    if action == Action::RestoreTrash
                        && items.iter().all(|item| item.original.is_some())
                    {
                        self.start(
                            Job::RestoreTrash {
                                items,
                                destination: None,
                            },
                            "Restoring from Trash",
                            cx,
                        );
                    } else {
                        let picker = cx.prompt_for_paths(PathPromptOptions {
                            files: false,
                            directories: true,
                            multiple: false,
                            prompt: Some("Restore selected items here".into()),
                        });
                        cx.spawn(async move |this, cx| match picker.await {
                            Ok(Ok(Some(paths))) => {
                                if let Some(directory) = paths.into_iter().next() {
                                    let _ = this.update(cx, |this, cx| {
                                        this.start(
                                            Job::RestoreTrash {
                                                items,
                                                destination: Some(directory),
                                            },
                                            "Restoring from Trash",
                                            cx,
                                        )
                                    });
                                }
                            }
                            Ok(Err(error)) => {
                                let _ = this.update(cx, |this, cx| {
                                    this.result(Err(std::io::Error::other(error.to_string())), cx)
                                });
                            }
                            _ => {}
                        })
                        .detach();
                    }
                }
                Ok(_) => {}
                Err(error) => self.result(Err(error), cx),
            },
            Action::DeleteForever | Action::EmptyTrash => {
                match self.trash_items(action == Action::EmptyTrash) {
                    Ok(items) if !items.is_empty() => self.show_modal(
                        Modal::DeleteTrash {
                            items,
                            empty: action == Action::EmptyTrash,
                        },
                        "",
                        window,
                        cx,
                    ),
                    Ok(_) => self.notice = Some(("Trash is empty.".into(), false)),
                    Err(error) => self.result(Err(error), cx),
                }
            }
            Action::FolderSizes => {
                let entries = if let Some(Modal::Properties(entries)) = &self.modal {
                    entries.clone()
                } else if all_sizes {
                    vec![]
                } else {
                    self.selected_entries()
                };
                let entries = if entries.is_empty() {
                    self.visible
                        .iter()
                        .map(|&i| self.tab().entries[i].clone())
                        .collect()
                } else {
                    entries
                };
                self.request_sizes(
                    entries
                        .into_iter()
                        .filter(|e| e.directory)
                        .map(|e| e.path)
                        .collect(),
                    true,
                );
            }
            Action::CancelSizes => self.cancel_sizes(),
            Action::SortName | Action::SortModified | Action::SortKind | Action::SortSize => {
                self.sort = match action {
                    Action::SortModified => Sort::Modified,
                    Action::SortKind => Sort::Kind,
                    Action::SortSize => Sort::Size,
                    _ => Sort::Name,
                };
                if self.sort == Sort::Size {
                    self.request_sizes(
                        self.visible
                            .iter()
                            .map(|&i| &self.tab().entries[i])
                            .filter(|e| e.directory)
                            .map(|e| e.path.clone())
                            .collect(),
                        false,
                    );
                }
                self.rebuild(cx);
            }
            Action::SortDirection => {
                self.descending = !self.descending;
                self.rebuild(cx);
            }
            Action::Back => self.history(false, cx),
            Action::Forward => self.history(true, cx),
            Action::Up => {
                if let Some(p) = self.tab().path.parent() {
                    self.navigate(p.to_path_buf(), cx);
                }
            }
            Action::Home => self.navigate(session::home(), cx),
            Action::Refresh => {
                self.cancel_sizes();
                self.folder_sizes.clear();
                self.tree.clear();
                self.preview_path = None;
                self.load(self.active, self.tab().recursive, cx);
            }
            Action::FolderTab => self.new_tab(self.tab_directory(cx), window, cx),
            Action::TerminalTab => self.terminal_tab(self.tab_directory(cx), window, cx),
            Action::NewWindow | Action::FolderWindow | Action::TerminalWindow => {
                let terminal = action == Action::TerminalWindow
                    || (action == Action::NewWindow && self.tab().terminal.is_some());
                if let Err(error) = open_workspace(Some((self.tab_directory(cx), terminal)), cx) {
                    self.notice = Some((format!("Could not open window: {error}"), true));
                }
            }
            Action::NewTab => {
                if let Some(terminal) = &self.tab().terminal {
                    let path = terminal.read(cx).current_directory();
                    self.terminal_tab(path, window, cx);
                    return;
                }
                let path = if self.tab().archive.is_some() {
                    self.tab()
                        .path
                        .parent()
                        .unwrap_or(Path::new("/"))
                        .to_path_buf()
                } else {
                    self.tab().path.clone()
                };
                self.new_tab(path, window, cx);
            }
            Action::CloseTab => self.close_tab(self.tab().id, window, cx),
            Action::NewFolder | Action::NewFile => self.show_modal(
                Modal::Create {
                    parent: self.tab().path.clone(),
                    directory: action == Action::NewFolder,
                },
                if action == Action::NewFolder {
                    "New folder"
                } else {
                    "Untitled.txt"
                },
                window,
                cx,
            ),
            Action::CopyPath => {
                let paths = if background_menu || paths.is_empty() {
                    vec![self.tab().path.clone()]
                } else {
                    paths
                };
                if let Some(text) = paths
                    .iter()
                    .map(|path| path.to_str())
                    .collect::<Option<Vec<_>>>()
                {
                    cx.write_to_clipboard(ClipboardItem::new_string(text.join("\n")));
                    self.clipboard.clear();
                    self.cut = false;
                    self.clipboard_version = -1;
                    self.notice = Some((
                        format!(
                            "Copied {} path{}",
                            paths.len(),
                            if paths.len() == 1 { "" } else { "s" }
                        ),
                        false,
                    ));
                } else {
                    self.notice = Some((
                        "This path cannot be represented as UTF-8 text.".into(),
                        true,
                    ));
                }
            }
            Action::Copy | Action::Cut => {
                if !paths.is_empty() {
                    match native::clipboard_write(&paths) {
                        Ok(version) => {
                            self.clipboard_version = version;
                            self.clipboard = paths;
                            self.cut = action == Action::Cut;
                            self.notice = Some((
                                format!(
                                    "{} item{} ready to {}",
                                    self.clipboard.len(),
                                    if self.clipboard.len() == 1 { "" } else { "s" },
                                    if self.cut { "move" } else { "copy" }
                                ),
                                false,
                            ));
                        }
                        Err(e) => self.notice = Some((e.to_string(), true)),
                    }
                }
            }
            Action::Paste => {
                let local = native::clipboard_version() == self.clipboard_version;
                let source = if local {
                    self.clipboard.clone()
                } else {
                    native::clipboard_read()
                };
                if !source.is_empty() {
                    let cut = local && self.cut;
                    self.start(
                        Job::Transfer {
                            paths: source,
                            destination: self.tab().path.clone(),
                            cut,
                        },
                        if cut { "Moving files" } else { "Copying files" },
                        cx,
                    );
                } else {
                    self.notice = Some((
                        "Copy files in Explorer or Finder, then paste them here.".into(),
                        false,
                    ));
                }
            }
            Action::Duplicate => {
                if !paths.is_empty() {
                    self.start(
                        Job::Transfer {
                            paths,
                            destination: self.tab().path.clone(),
                            cut: false,
                        },
                        "Duplicating files",
                        cx,
                    );
                }
            }
            Action::Rename => {
                if paths.len() == 1 {
                    let name = paths[0]
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned();
                    self.show_modal(Modal::Rename(paths[0].clone()), &name, window, cx);
                }
            }
            Action::Trash => {
                if self.in_trash() {
                    self.perform(Action::DeleteForever, window, cx);
                } else if !paths.is_empty() {
                    self.show_modal(Modal::Trash(paths), "", window, cx);
                }
            }
            Action::Undo => {
                if self.running.is_none() {
                    if let Some(records) = self.undo.pop() {
                        self.start(Job::Undo(records), "Undoing last operation", cx);
                    }
                }
            }
            Action::Compress => {
                if !paths.is_empty() {
                    self.start(Job::Compress(paths), "Creating ZIP archives", cx);
                }
            }
            Action::Extract => {
                for path in paths {
                    if path
                        .extension()
                        .is_some_and(|e| e.eq_ignore_ascii_case("zip"))
                    {
                        self.result(native::extract(&path), cx);
                    }
                }
            }
            Action::Open => {
                let entries = self.selected_entries();
                if entries.len() == 1 {
                    self.open_entry(&entries[0], window, cx);
                } else {
                    for entry in entries.into_iter().filter(|entry| !entry.directory) {
                        self.open_entry(&entry, window, cx);
                    }
                }
            }
            Action::QuickLook => {
                if !paths.is_empty() {
                    self.result(native::quick_look(&paths), cx);
                }
            }
            Action::OpenExternal => {
                for path in paths {
                    self.result(native::open(&path), cx);
                }
            }
            Action::EditText => {
                if !self.in_trash() && paths.len() == 1 {
                    let result = crate::editor_window::open(&paths[0], cx);
                    self.result(result, cx);
                }
            }
            Action::Reveal => {
                let p = paths.first().unwrap_or(&self.tab().path).clone();
                self.result(native::reveal(&p), cx);
            }
            Action::Terminal => {
                let p = terminal_path.unwrap();
                let tx = self.tx.clone();
                std::thread::spawn(move || {
                    let result = native::terminal(&p);
                    let _ = tx.send(Message::TerminalOpened(result));
                });
            }
            Action::BuiltinTerminal => {
                self.terminal_tab(terminal_path.unwrap(), window, cx);
            }
            Action::Pin => {
                let p = if paths.len() == 1 && paths[0].is_dir() {
                    paths[0].clone()
                } else {
                    self.tab().path.clone()
                };
                if self.settings.favorites.contains(&p) {
                    self.settings.favorites.retain(|x| x != &p);
                } else {
                    self.settings.favorites.push(p);
                }
                self.save();
            }
            Action::Hidden => {
                self.settings.hidden = !self.settings.hidden;
                self.tree.clear();
                self.load(self.active, self.tab().recursive, cx);
                self.save();
            }
            Action::Grid
            | Action::List
            | Action::ExtraLargeIcons
            | Action::MediumIcons
            | Action::SmallIcons
            | Action::SimpleList
            | Action::Tiles
            | Action::Content
            | Action::Compact => {
                self.presentation.view = match action {
                    Action::Grid => View::LargeIcons,
                    Action::ExtraLargeIcons => View::ExtraLargeIcons,
                    Action::MediumIcons => View::MediumIcons,
                    Action::SmallIcons => View::SmallIcons,
                    Action::SimpleList => View::List,
                    Action::Tiles => View::Tiles,
                    Action::Content => View::Content,
                    Action::Compact => View::Compact,
                    _ => View::Details,
                };
                self.settings.grid = !self.presentation.view.details();
                self.scroll = UniformListScrollHandle::new();
                self.display_rows.clear();
                self.grouped_scroll = ListState::new(0, ListAlignment::Top, px(300.));
                self.rebuild_rows();
                self.save();
            }
            Action::GroupMenu => {
                self.menu = Some(MenuState {
                    position: menu_position,
                    kind: MenuKind::Group,
                });
            }
            Action::GroupNone
            | Action::GroupKind
            | Action::GroupExtension
            | Action::GroupModified
            | Action::GroupSize
            | Action::GroupDirection => {
                if action == Action::GroupDirection {
                    self.presentation.group_descending = !self.presentation.group_descending;
                } else {
                    self.presentation.group = match action {
                        Action::GroupKind => Group::Kind,
                        Action::GroupExtension => Group::Extension,
                        Action::GroupModified => Group::Modified,
                        Action::GroupSize => Group::Size,
                        _ => Group::None,
                    };
                }
                self.collapsed.clear();
                if self.presentation.group == Group::Size {
                    self.request_sizes(
                        self.visible
                            .iter()
                            .map(|&i| &self.tab().entries[i])
                            .filter(|e| e.directory)
                            .map(|e| e.path.clone())
                            .collect(),
                        false,
                    );
                }
                self.rebuild(cx);
            }
            Action::Columns => self.show_modal(Modal::Columns, "", window, cx),
            Action::OpenWith => {
                if let Some(path) = paths.first() {
                    match native::applications_for(path) {
                        Ok(applications) => self.show_modal(
                            Modal::OpenWith {
                                paths,
                                applications,
                            },
                            "",
                            window,
                            cx,
                        ),
                        Err(error) => self.result(Err(error), cx),
                    }
                }
            }
            Action::Preview => {
                self.settings.preview = !self.settings.preview;
                self.save();
            }
            Action::Dark => {
                self.settings.dark = !self.settings.dark;
                self.save();
            }
            Action::Properties => {
                let mut entries = self.selected_entries();
                if entries.is_empty() {
                    if let Ok(e) = Entry::read(self.tab().path.clone()) {
                        entries.push(e);
                    }
                }
                self.request_sizes(
                    entries
                        .iter()
                        .filter(|e| e.directory)
                        .map(|e| e.path.clone())
                        .collect(),
                    false,
                );
                self.show_modal(Modal::Properties(entries), "", window, cx);
            }
            Action::Help => self.show_modal(Modal::Help, "", window, cx),
            Action::Quit => {
                self.save();
                cx.quit();
            }
        }
        cx.notify();
    }
    fn tab_shortcut(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = &event.keystroke;
        let m = key.modifiers;
        let index = if m.control && !m.platform && !m.alt && key.key == "tab" {
            Some(if m.shift {
                (self.active + self.tabs.len() - 1) % self.tabs.len()
            } else {
                (self.active + 1) % self.tabs.len()
            })
        } else if m.platform && m.shift && !m.control && !m.alt {
            match key.key.as_str() {
                "[" | "{" => Some((self.active + self.tabs.len() - 1) % self.tabs.len()),
                "]" | "}" => Some((self.active + 1) % self.tabs.len()),
                _ => None,
            }
        } else if m.platform && m.alt && !m.control && !m.shift {
            match key.key.as_str() {
                "9" => Some(self.tabs.len() - 1),
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" => {
                    key.key.parse::<usize>().ok().map(|n| n - 1)
                }
                _ => None,
            }
        } else {
            None
        };
        if let Some(index) = index {
            // Capture before terminal/input handlers consume Tab. Modals keep focus.
            if self.modal.is_none() {
                self.switch_tab(index, window, cx);
            }
            cx.stop_propagation();
            cx.notify();
        }
    }
    fn key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let k = &e.keystroke;
        let m = k.modifiers;
        if self.modal.is_some() {
            if matches!(self.modal, Some(Modal::CommandPalette)) {
                match k.key.as_str() {
                    "escape" => self.close_modal(window, cx),
                    "enter" => self.execute_palette_item(window, cx),
                    "up" => {
                        self.palette_index = self.palette_index.saturating_sub(1);
                        cx.notify();
                    }
                    "down" => {
                        let len = self.palette_items(cx).len();
                        if len > 0 {
                            self.palette_index = (self.palette_index + 1).min(len - 1);
                        }
                        cx.notify();
                    }
                    _ => {}
                }
                return;
            }
            if k.key == "escape" {
                self.close_modal(window, cx);
            } else if k.key == "enter" {
                self.submit_modal(window, cx);
            }
            return;
        }
        if self.tab().is_tool()
            && !(m.platform
                && (matches!(k.key.as_str(), "q" | "w" | "t" | "k" | "p")
                    || (m.alt && k.key == "s")))
        {
            return;
        }
        let typing = self.address.read(cx).focus.is_focused(window)
            || self.search.read(cx).focus.is_focused(window);
        if typing
            && !(m.platform
                && matches!(
                    k.key.as_str(),
                    "q" | "t" | "w" | "f" | "l" | "g" | "r" | "k" | "p"
                ))
        {
            return;
        }
        if !typing && self.menu.is_none() && !m.platform && !m.control && !m.alt {
            let text = k.key_char.as_deref().unwrap_or(&k.key);
            if text.chars().count() == 1
                && text.chars().all(|c| !c.is_control() && !c.is_whitespace())
            {
                let current = self
                    .tab()
                    .cursor
                    .as_ref()
                    .and_then(|path| self.row_index(self.tab().id, path));
                let names: Vec<_> = self
                    .visible
                    .iter()
                    .map(|&index| self.tabs[self.active].entries[index].name.as_str())
                    .collect();
                if let Some(index) = self
                    .type_ahead
                    .search(text, &names, current, Instant::now())
                {
                    self.select(index, Modifiers::none(), cx);
                    self.reveal_index(index);
                }
                self.clicks.clear();
                cx.stop_propagation();
                cx.notify();
                return;
            }
            if k.key == "escape" && !self.type_ahead.prefix().is_empty() {
                self.type_ahead.clear();
                cx.stop_propagation();
                cx.notify();
                return;
            }
        }
        if !self.type_ahead.prefix().is_empty() {
            self.type_ahead.clear();
            cx.notify();
        }
        let action = if m.platform {
            match k.key.as_str() {
                "s" if m.alt => Some(Action::Screenshots),
                "k" => Some(Action::CommandPalette),
                "p" if !m.shift => Some(Action::CommandPalette),
                "q" => Some(Action::Quit),
                "t" => Some(Action::NewTab),
                "h" if m.shift => Some(Action::Home),
                "w" => Some(Action::CloseTab),
                "r" => Some(Action::Refresh),
                "n" if m.shift => Some(Action::NewFolder),
                "c" if m.alt => Some(Action::CopyPath),
                "c" => Some(Action::Copy),
                "x" => Some(Action::Cut),
                "v" => Some(Action::Paste),
                "d" => Some(Action::Duplicate),
                "z" => Some(Action::Undo),
                "backspace" => Some(Action::Trash),
                "i" => Some(Action::Properties),
                "1" => Some(Action::List),
                "2" => Some(Action::Grid),
                "p" if m.shift => Some(Action::Preview),
                "." if m.shift => Some(Action::Hidden),
                "up" => Some(Action::Up),
                "down" | "o" => Some(Action::Open),
                "[" => Some(Action::Back),
                "]" => Some(Action::Forward),
                "l" | "g" => {
                    self.editing_address = true;
                    let path = self.tab().path.to_string_lossy().into_owned();
                    self.address.update(cx, |input, cx| {
                        input.set(path, cx);
                        input.activate(window, cx);
                    });
                    cx.notify();
                    None
                }
                "f" => {
                    self.search
                        .update(cx, |input, cx| input.activate(window, cx));
                    None
                }
                "a" => {
                    let paths = self
                        .visible
                        .iter()
                        .map(|i| self.tab().entries[*i].path.clone())
                        .collect();
                    self.tab_mut().selected = paths;
                    self.update_preview(cx);
                    cx.notify();
                    None
                }
                _ => None,
            }
        } else if m.alt {
            match k.key.as_str() {
                "left" => Some(Action::Back),
                "right" => Some(Action::Forward),
                "up" => Some(Action::Up),
                _ => None,
            }
        } else {
            if self.address.read(cx).focus.is_focused(window)
                || self.search.read(cx).focus.is_focused(window)
            {
                return;
            }
            match k.key.as_str() {
                "f2" => Some(Action::Rename),
                "f5" => Some(Action::Refresh),
                "space" => Some(Action::QuickLook),
                "enter" => Some(Action::Open),
                "backspace" => Some(Action::Up),
                "escape" => {
                    self.menu = None;
                    if !self.tab().query.is_empty() {
                        self.clear_search(cx);
                    } else {
                        self.tab_mut().selected.clear();
                        self.update_preview(cx);
                        cx.notify();
                    }
                    None
                }
                "up" | "down" | "left" | "right" => {
                    if !self.visible.is_empty() {
                        let step = if !self.view().details() && (k.key == "up" || k.key == "down") {
                            self.view().columns()
                        } else {
                            1
                        };
                        let cursor = self
                            .tab()
                            .cursor
                            .as_ref()
                            .and_then(|path| self.row_index(self.tab().id, path));
                        let index = cursor.unwrap_or(0);
                        let next = if cursor.is_none() {
                            0
                        } else if k.key == "up" || k.key == "left" {
                            index.saturating_sub(step)
                        } else {
                            (index + step).min(self.visible.len() - 1)
                        };
                        self.select(next, m, cx);
                        self.reveal_index(next);
                    }
                    None
                }
                _ => None,
            }
        };
        if let Some(action) = action {
            self.perform(action, window, cx);
            cx.stop_propagation();
        }
    }
    fn toggle_tree(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if !self.expanded.remove(&path) {
            self.expanded.insert(path.clone());
            if !self.tree.contains_key(&path) {
                let tx = self.tx.clone();
                let hidden = self.settings.hidden;
                std::thread::spawn(move || {
                    let mut entries = fs::list(&path, hidden, &AtomicBool::new(false))
                        .map(|l| l.entries)
                        .unwrap_or_default();
                    entries.retain(Entry::navigable);
                    fs::sort(&mut entries, Sort::Name, false);
                    let _ = tx.send(Message::Tree {
                        path,
                        children: entries.into_iter().map(|e| e.path).collect(),
                    });
                });
            }
        }
        cx.notify();
    }
    fn button(
        &self,
        action: Action,
        label: &str,
        glyph: &str,
        active: bool,
        enabled: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let p = self.palette();
        let title: SharedString = label.to_owned().into();
        div()
            .id(("action", action as usize))
            .when(action == Action::EmptyTrash, |d| {
                d.debug_selector(|| "command-empty-trash".to_owned())
            })
            .when(action == Action::Terminal, |d| {
                d.debug_selector(|| "command-terminal".to_owned())
            })
            .flex()
            .items_center()
            .justify_center()
            .gap_2()
            .px_3()
            .h(px(32.))
            .rounded_md()
            .text_size(px(12.))
            .cursor_pointer()
            .bg(rgb(if active { p.selected } else { p.bg }))
            .text_color(rgb(if active { p.accent } else { p.text }))
            .when(!enabled, |d| d.opacity(0.35).cursor_default())
            .when(enabled, |d| {
                d.hover(move |s| s.bg(rgb(p.hover))).on_click(
                    cx.listener(move |this, _, window, cx| this.perform(action, window, cx)),
                )
            })
            .child(item_icon(
                glyph,
                if active { p.accent } else { p.muted },
                16.,
            ))
            .when(!label.is_empty(), |d| d.child(title))
    }
    fn titlebar(&self, cx: &mut Context<Self>) -> Div {
        let p = self.palette();
        div()
            .flex()
            .items_center()
            .h(px(36.))
            .flex_shrink_0()
            .bg(rgb(p.surface))
            .child(div().w(px(84.)).flex_shrink_0())
            .child(item_icon("folder", 0xf4c249, 17.))
            .child(
                div()
                    .ml_2()
                    .text_size(px(12.))
                    .child(format!("File Explorer · {}", env!("CARGO_PKG_VERSION"))),
            )
            .child(
                div()
                    .flex_1()
                    .h_full()
                    .on_mouse_down(MouseButton::Left, |_, window, _| window.start_window_move()),
            )
            .child(self.button(Action::Dark, "", "sun", self.settings.dark, true, cx))
            .child(self.button(Action::Help, "", "help", false, true, cx))
            .child(div().w(px(10.)))
    }
    fn tabstrip(&self, cx: &mut Context<Self>) -> Div {
        let p = self.palette();
        div()
            .flex()
            .items_center()
            .h(px(38.))
            .gap_1()
            .px_3()
            .flex_shrink_0()
            .bg(rgb(p.sidebar))
            .border_b_1()
            .border_color(rgb(p.border))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .gap_1()
                    .children(self.tabs.iter().enumerate().map(|(i, t)| {
                        let active = i == self.active;
                        let name = t.title(cx);
                        let id = t.id;
                        div()
                            .id(("tab", id))
                            .debug_selector(move || format!("folder-tab-{id}"))
                            .flex()
                            .items_center()
                            .gap_2()
                            .px_3()
                            .w(px(220.))
                            .min_w(px(95.))
                            .h(px(34.))
                            .rounded_t_md()
                            .bg(rgb(if active { p.bg } else { p.surface }))
                            .border_1()
                            .border_color(rgb(if active { p.border } else { p.sidebar }))
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, window, cx| {
                                if let Some(index) = this.tabs.iter().position(|t| t.id == id) {
                                    this.switch_tab(index, window, cx);
                                }
                            }))
                            .on_mouse_down(
                                MouseButton::Right,
                                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                                    if this.modal.is_none() {
                                        cx.emit(ExplorerEvent::TabMenu(Some(id), event.position));
                                    }
                                    cx.stop_propagation();
                                }),
                            )
                            .child(item_icon(
                                t.glyph(),
                                if t.glyph() == "folder" {
                                    0xf4c249
                                } else {
                                    p.text
                                },
                                17.,
                            ))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .whitespace_nowrap()
                                    .text_size(px(12.))
                                    .child(name),
                            )
                            .child(
                                div()
                                    .id(("close-tab", id))
                                    .size(px(20.))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded_sm()
                                    .hover(move |s| s.bg(rgb(p.hover)))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        cx.stop_propagation();
                                        this.close_tab(id, window, cx);
                                    }))
                                    .child(icon("close", p.muted, 12.)),
                            )
                    })),
            )
            .child(self.button(Action::NewTab, "", "plus", false, true, cx))
            .child(
                div()
                    .id("new-tab-options")
                    .debug_selector(|| "new-tab-options".into())
                    .size(px(24.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .child(icon("chevron-down", p.text, 12.))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, event: &MouseDownEvent, _, cx| {
                            if this.modal.is_none() {
                                cx.emit(ExplorerEvent::TabMenu(None, event.position));
                            }
                            cx.stop_propagation();
                        }),
                    ),
            )
    }
    fn navigation(&self, cx: &mut Context<Self>) -> Div {
        let p = self.palette();
        let path = self.tab().path.clone();
        let mut ancestors: Vec<_> = path.ancestors().map(Path::to_path_buf).collect();
        ancestors.reverse();
        if ancestors.len() > 5 {
            ancestors = ancestors[ancestors.len() - 5..].to_vec();
        }
        div()
            .flex()
            .items_center()
            .gap_2()
            .px_4()
            .h(px(48.))
            .flex_shrink_0()
            .border_b_1()
            .border_color(rgb(p.border))
            .bg(rgb(p.bg))
            .child(self.button(Action::Back, "", "back", false, self.tab().position > 0, cx))
            .child(self.button(
                Action::Forward,
                "",
                "forward",
                false,
                self.tab().position + 1 < self.tab().history.len(),
                cx,
            ))
            .child(self.button(Action::Up, "", "up", false, path.parent().is_some(), cx))
            .child(self.button(Action::Refresh, "", "refresh", false, true, cx))
            .child(
                div()
                    .id("address-box")
                    .flex()
                    .items_center()
                    .flex_1()
                    .min_w_0()
                    .h(px(35.))
                    .rounded_md()
                    .border_1()
                    .border_color(rgb(if self.editing_address {
                        p.accent
                    } else {
                        p.border
                    }))
                    .bg(rgb(p.surface))
                    .when(self.editing_address, |d| d.child(self.address.clone()))
                    .when(!self.editing_address, |d| {
                        d.child(
                            div()
                                .id("breadcrumbs")
                                .flex()
                                .items_center()
                                .px_3()
                                .gap_2()
                                .flex_1()
                                .overflow_hidden()
                                .children(ancestors.into_iter().enumerate().map(|(i, path)| {
                                    let name = display_name(&path);
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_2()
                                        .when(i > 0, |d| d.child(icon("forward", p.muted, 11.)))
                                        .child(
                                            div()
                                                .id(("crumb", i))
                                                .text_size(px(12.))
                                                .whitespace_nowrap()
                                                .cursor_pointer()
                                                .hover(move |s| s.text_color(rgb(p.accent)))
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.navigate(path.clone(), cx)
                                                }))
                                                .child(name),
                                        )
                                }))
                                .child(
                                    div()
                                        .id("edit-path")
                                        .flex_1()
                                        .min_w(px(16.))
                                        .h(px(30.))
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.editing_address = true;
                                            let p = this.tab().path.to_string_lossy().into_owned();
                                            this.address.update(cx, |input, cx| {
                                                input.set(p, cx);
                                                input.activate(window, cx);
                                            });
                                            cx.notify();
                                        })),
                                ),
                        )
                    }),
            )
            .when_some(self.tab().git.clone(), |d, git| {
                d.child(
                    div()
                        .id("git-branch-badge")
                        .debug_selector(|| "git-branch-badge".into())
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .h(px(30.))
                        .px_2p5()
                        .rounded_md()
                        .bg(rgb(p.surface))
                        .border_1()
                        .border_color(rgb(p.border))
                        .text_size(px(11.))
                        .child(icon("code", p.accent, 13.))
                        .child(
                            div()
                                .font_weight(FontWeight::MEDIUM)
                                .child(git.branch.clone()),
                        )
                        .when(git.dirty_count > 0, |d| {
                            d.child(
                                div()
                                    .px_1p5()
                                    .rounded_sm()
                                    .bg(rgb(p.selected))
                                    .text_color(rgb(0xe2a03f))
                                    .text_size(px(10.))
                                    .child(format!("{} Δ", git.dirty_count)),
                            )
                        }),
                )
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .w(px(236.))
                    .h(px(35.))
                    .rounded_md()
                    .border_1()
                    .border_color(rgb(p.border))
                    .bg(rgb(p.surface))
                    .pl_3()
                    .child(icon("search", p.muted, 15.))
                    .child(self.search.clone()),
            )
    }
    fn menu_button(
        &self,
        label: &str,
        glyph: &str,
        kind: MenuKind,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let p = self.palette();
        div()
            .id(SharedString::from(format!("menu-button-{label}")))
            .debug_selector({
                let label = label.to_owned();
                move || format!("command-{label}")
            })
            .flex()
            .items_center()
            .gap_2()
            .h(px(32.))
            .px_3()
            .rounded_sm()
            .cursor_pointer()
            .hover(move |d| d.bg(rgb(p.hover)))
            .on_click(cx.listener(move |this, e: &ClickEvent, _, cx| {
                this.menu = Some(MenuState {
                    position: e.position() + point(px(0.), px(12.)),
                    kind,
                });
                cx.notify();
            }))
            .child(icon(glyph, p.text, 17.))
            .child(label.to_owned())
            .child(icon("down", p.muted, 10.))
    }
    fn toolbar(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let p = self.palette();
        let n = self.tab().selected.len();
        let idle = self.running.is_none();
        if self.in_trash() {
            return div()
                .id("pane-commands")
                .overflow_x_scroll()
                .flex()
                .items_center()
                .gap_2()
                .px_4()
                .h(px(48.))
                .flex_shrink_0()
                .bg(rgb(p.bg))
                .border_b_1()
                .border_color(rgb(p.border))
                .child(self.button(
                    Action::RestoreTrash,
                    "Restore",
                    "undo",
                    false,
                    n > 0 && idle,
                    cx,
                ))
                .child(self.button(
                    Action::RestoreTrashTo,
                    "Restore to…",
                    "folder",
                    false,
                    n > 0 && idle,
                    cx,
                ))
                .child(self.button(
                    Action::DeleteForever,
                    "Delete permanently",
                    "trash",
                    false,
                    n > 0 && idle,
                    cx,
                ))
                .child(self.button(
                    Action::EmptyTrash,
                    "Empty Trash",
                    "trash",
                    false,
                    !self.tab().entries.is_empty() && idle,
                    cx,
                ))
                .child(self.menu_button("Sort", "sort", MenuKind::Sort, cx))
                .child(div().flex_1())
                .child(self.button(
                    Action::Preview,
                    "Preview",
                    "preview",
                    self.settings.preview,
                    true,
                    cx,
                ));
        }
        let separator = || div().h(px(22.)).w(px(1.)).bg(rgb(p.border)).mx_2();
        div()
            .id("pane-commands")
            .overflow_x_scroll()
            .flex()
            .items_center()
            .gap_1()
            .px_4()
            .h(px(48.))
            .flex_shrink_0()
            .bg(rgb(p.bg))
            .border_b_1()
            .border_color(rgb(p.border))
            .child(self.menu_button("New", "plus", MenuKind::New, cx))
            .child(separator())
            .child(self.button(Action::Cut, "", "cut", false, n > 0, cx))
            .child(self.button(Action::Copy, "", "copy", false, n > 0, cx))
            .child(self.button(Action::Paste, "", "paste", false, true, cx))
            .child(self.button(Action::Rename, "", "rename", false, n == 1 && idle, cx))
            .child(self.button(Action::Trash, "", "trash", false, n > 0 && idle, cx))
            .child(separator())
            .child(self.menu_button("Sort", "sort", MenuKind::Sort, cx))
            .child(self.menu_button("View", "list", MenuKind::View, cx))
            .child(self.button(Action::Terminal, "Terminal", "terminal", false, true, cx))
            .child(self.button(
                Action::Undo,
                "",
                "undo",
                false,
                !self.undo.is_empty() && idle,
                cx,
            ))
            .child(
                div()
                    .id("more-menu")
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(32.))
                    .rounded_sm()
                    .cursor_pointer()
                    .hover(move |d| d.bg(rgb(p.hover)))
                    .on_click(cx.listener(|this, e: &ClickEvent, _, cx| {
                        this.menu = Some(MenuState {
                            position: e.position(),
                            kind: if this.tab().selected.is_empty() {
                                MenuKind::Background
                            } else {
                                MenuKind::Selection
                            },
                        });
                        cx.notify();
                    }))
                    .child(icon("more", p.text, 18.)),
            )
            .child(div().flex_1())
            .child(self.button(
                Action::Preview,
                "Preview",
                "preview",
                self.settings.preview,
                true,
                cx,
            ))
    }
    fn sidebar_link(
        &self,
        label: String,
        glyph: &str,
        path: PathBuf,
        depth: usize,
        tree: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let p = self.palette();
        let active = self.tab().path == path;
        let expanded = self.expanded.contains(&path);
        let nav = path.clone();
        let toggle = path.clone();
        let drop_to = path.clone();
        let external_to = path.clone();
        div()
            .id(SharedString::from(format!(
                "sidebar-{depth}-{glyph}-{}",
                path.display()
            )))
            .flex()
            .items_center()
            .gap_2()
            .h(px(34.))
            .pl(px(12. + depth as f32 * 13.))
            .pr_2()
            .mx_2()
            .rounded_md()
            .bg(rgb(if active { p.selected } else { p.sidebar }))
            .text_color(rgb(if active { p.accent } else { p.text }))
            .text_size(px(12.))
            .cursor_pointer()
            .hover(move |s| s.bg(rgb(if active { p.selected } else { p.hover })))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.navigate(nav.clone(), cx);
                this.focus.focus(window);
            }))
            .on_drop(cx.listener(move |this, info: &DragFiles, window, cx| {
                cx.stop_propagation();
                this.drop_files(info.paths.clone(), drop_to.clone(), window, cx);
            }))
            .on_drop(cx.listener(move |this, info: &ExternalPaths, window, cx| {
                cx.stop_propagation();
                this.drop_files(info.paths().to_vec(), external_to.clone(), window, cx);
            }))
            .when(tree, |d| {
                d.child(
                    div()
                        .id(SharedString::from(format!("toggle-{}", path.display())))
                        .size(px(14.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.toggle_tree(toggle.clone(), cx);
                        }))
                        .child(icon(
                            if expanded { "down" } else { "forward" },
                            p.muted,
                            10.,
                        )),
                )
            })
            .child(item_icon(
                glyph,
                if active { p.accent } else { p.muted },
                16.,
            ))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .child(label),
            )
            .when(active, |d| {
                d.child(div().size(px(5.)).rounded_full().bg(rgb(p.accent)))
            })
    }
    fn tree_rows(&self, path: &Path, depth: usize, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut rows = vec![];
        if depth > 8 {
            return rows;
        }
        if self.expanded.contains(path) {
            if let Some(children) = self.tree.get(path) {
                for child in children {
                    rows.push(
                        self.sidebar_link(
                            display_name(child),
                            "folder",
                            child.clone(),
                            depth,
                            true,
                            cx,
                        )
                        .into_any_element(),
                    );
                    rows.extend(self.tree_rows(child, depth + 1, cx));
                }
            }
        }
        rows
    }
    fn sidebar(&self, cx: &mut Context<Self>) -> Div {
        let p = self.palette();
        let home = session::home();
        let mut rows = vec![];
        for (label, glyph, path) in [
            ("Home", "home", home.clone()),
            ("Desktop", "desktop", home.join("Desktop")),
            ("Downloads", "download", home.join("Downloads")),
            ("Documents", "file", home.join("Documents")),
            ("Pictures", "image", home.join("Pictures")),
            ("Music", "music", home.join("Music")),
            ("Videos", "video", home.join("Movies")),
        ] {
            rows.push(
                self.sidebar_link(label.into(), glyph, path.clone(), 0, true, cx)
                    .into_any_element(),
            );
            rows.extend(self.tree_rows(&path, 1, cx));
        }
        let mut locations = vec![
            ("This PC".into(), "desktop", PathBuf::from("/")),
            (
                "Applications".into(),
                "grid",
                PathBuf::from("/Applications"),
            ),
            (
                "Network & volumes".into(),
                "drive",
                PathBuf::from("/Volumes"),
            ),
        ];
        let cloud = home.join("Library/Mobile Documents/com~apple~CloudDocs");
        if cloud.is_dir() {
            locations.push(("iCloud Drive".into(), "cloud", cloud));
        }
        div()
            .flex()
            .flex_col()
            .w(px(210.))
            .min_w(px(180.))
            .h_full()
            .flex_shrink_0()
            .bg(rgb(p.sidebar))
            .border_r_1()
            .border_color(rgb(p.border))
            .child(
                div()
                    .id("sidebar-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .pt_3()
                    .pb_4()
                    .children(rows)
                    .when(!self.settings.favorites.is_empty(), |d| {
                        d.child(div().mx_4().my_3().h(px(1.)).bg(rgb(p.border)))
                            .children(self.settings.favorites.iter().map(|path| {
                                self.sidebar_link(
                                    display_name(path),
                                    "pin",
                                    path.clone(),
                                    0,
                                    false,
                                    cx,
                                )
                            }))
                    })
                    .child(div().mx_4().my_3().h(px(1.)).bg(rgb(p.border)))
                    .children(locations.into_iter().map(|(label, glyph, path)| {
                        self.sidebar_link(label, glyph, path, 0, true, cx)
                    }))
                    .child(self.sidebar_link(
                        "Trash".into(),
                        "trash",
                        home.join(".Trash"),
                        0,
                        false,
                        cx,
                    )),
            )
    }
    fn folder_header(&self, cx: &mut Context<Self>) -> Div {
        let p = self.palette();
        div()
            .flex()
            .items_center()
            .justify_between()
            .px_5()
            .h(px(38.))
            .flex_shrink_0()
            .border_b_1()
            .border_color(rgb(p.border))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .items_center()
                    .child(icon("search", p.muted, 16.))
                    .child(format!("Search results for “{}”", self.tab().query)),
            )
            .child(self.button(
                Action::Refresh,
                if self.tab().loading {
                    "Searching…"
                } else {
                    "Search again"
                },
                "refresh",
                false,
                true,
                cx,
            ))
    }
    fn view(&self) -> View {
        // Keep compatibility with old session files and the original shortcuts.
        if self.settings.grid == !self.presentation.view.details() {
            self.presentation.view
        } else if self.settings.grid {
            View::LargeIcons
        } else {
            View::Details
        }
    }
    fn rebuild_rows(&mut self) {
        let now = std::time::SystemTime::now();
        let keys: Vec<_> = self
            .visible
            .iter()
            .map(|&i| {
                let e = &self.tab().entries[i];
                self.presentation.group.key(e, self.entry_bytes(e), now)
            })
            .collect();
        let rows = views::rows(
            &keys,
            self.view().columns(),
            &self.collapsed,
            self.presentation.group != Group::None,
        );
        if rows != self.display_rows {
            let top = self.grouped_scroll.logical_scroll_top();
            self.display_rows = rows;
            self.grouped_scroll.reset(self.display_rows.len());
            if !self.display_rows.is_empty() {
                self.grouped_scroll.scroll_to(ListOffset {
                    item_ix: top.item_ix.min(self.display_rows.len() - 1),
                    ..top
                });
            }
        }
    }
    fn reveal_index(&mut self, index: usize) {
        if self.presentation.group != Group::None {
            // A keyboard jump also reveals a collapsed group.
            let e = &self.tab().entries[self.visible[index]];
            let key = self
                .presentation
                .group
                .key(e, self.entry_bytes(e), std::time::SystemTime::now())
                .0;
            if self.collapsed.remove(&key) {
                self.rebuild_rows();
            }
            if let Some(row) = self
                .display_rows
                .iter()
                .position(|r| matches!(r,views::Row::Items(range) if range.contains(&index)))
            {
                if self.grouped_scroll.bounds_for_item(row).is_none() {
                    // GPUI's variable-height list has no height estimate for rows
                    // it has never measured. Jump by index before asking it to reveal.
                    self.grouped_scroll.scroll_to(ListOffset {
                        item_ix: row,
                        offset_in_item: px(0.),
                    });
                } else {
                    self.grouped_scroll.scroll_to_reveal_item(row);
                }
            }
        } else {
            self.scroll
                .scroll_to_item(index / self.view().columns(), ScrollStrategy::Center);
        }
    }
    fn column_width(&self, column: Column) -> f32 {
        let i = column as usize;
        if i < 4 {
            self.columns[i]
        } else {
            self.presentation.widths[i - 4] as f32
        }
    }
    fn details_width(&self) -> f32 {
        self.presentation
            .order
            .iter()
            .map(|&c| self.column_width(c) + 16.)
            .sum::<f32>()
            + 64.
    }
    fn column_sort(column: Column) -> Sort {
        match column {
            Column::Name => Sort::Name,
            Column::Modified => Sort::Modified,
            Column::Kind => Sort::Kind,
            Column::Size => Sort::Size,
            Column::Created => Sort::Created,
            Column::Extension => Sort::Extension,
            Column::Permissions => Sort::Permissions,
            Column::Location => Sort::Location,
        }
    }
    fn column_header(&self, cx: &mut Context<Self>) -> Div {
        let p = self.palette();
        let column = |column: Column| {
            let label = column.label();
            let sort = Self::column_sort(column);
            let index = column as usize;
            div()
                .relative()
                .id(label)
                .debug_selector(move || format!("column-header-{}", column as usize))
                .flex()
                .items_center()
                .gap_2()
                .h_full()
                .text_size(px(10.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(p.muted))
                .cursor_pointer()
                .w(px(self.column_width(column)))
                .flex_shrink_0()
                .on_click(cx.listener(move |this, _, _, cx| {
                    if this.sort == sort {
                        this.descending = !this.descending;
                    } else {
                        this.sort = sort;
                        this.descending = sort == Sort::Modified;
                    }
                    if sort == Sort::Size {
                        this.request_sizes(
                            this.visible
                                .iter()
                                .map(|&i| &this.tab().entries[i])
                                .filter(|e| e.directory)
                                .map(|e| e.path.clone())
                                .collect(),
                            false,
                        );
                    }
                    this.rebuild(cx);
                }))
                .child(label)
                .child(
                    div()
                        .id(("column-resize", index))
                        .debug_selector(move || format!("column-resize-{index}"))
                        .absolute()
                        .right_0()
                        .top_0()
                        .h_full()
                        .w(px(7.))
                        .cursor(CursorStyle::ResizeLeftRight)
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                                this.resizing =
                                    Some((index, e.position.x, this.column_width(column)));
                                cx.stop_propagation();
                                cx.notify();
                            }),
                        )
                        .on_click(|_, _, cx| cx.stop_propagation()),
                )
                .when(self.sort == sort, |d| {
                    d.child(icon(
                        if self.descending { "down" } else { "up" },
                        p.accent,
                        10.,
                    ))
                })
        };
        div()
            .flex()
            .items_center()
            .h(px(32.))
            .px_6()
            .min_w(px(self.details_width()))
            .gap_4()
            .flex_shrink_0()
            .bg(rgb(p.surface))
            .border_y_1()
            .border_color(rgb(p.border))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, _, window, cx| {
                    cx.stop_propagation();
                    this.show_modal(Modal::Columns, "", window, cx);
                }),
            )
            .children(self.presentation.order.iter().copied().map(column))
    }
    fn file_row(&self, index: usize, grid: bool, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette();
        let e = self.tab().entries[self.visible[index]].clone();
        let selected = self.tab().selected.contains(&e.path);
        let path = e.path.clone();
        let name = e.name.clone();
        let cut = self.cut && self.clipboard.contains(&path);
        let drop_to = path.clone();
        let external_to = path.clone();
        let navigable = e.navigable();
        let tab = self.tab().id;
        let pressed_entry = e.clone();
        let press_view = cx.entity().downgrade();
        let select_path = path.clone();
        let drag = DragFiles {
            paths: if selected {
                self.selected()
            } else {
                vec![path.clone()]
            },
        };
        let color = match e.icon() {
            "folder" => 0xd6a03c,
            "image" => 0x9775d8,
            "code" => 0x5a98bc,
            "archive" => 0xa27d64,
            "video" => 0xc481ad,
            _ => 0x7c99b7,
        };
        let mut row = div()
            .id(SharedString::from(format!(
                "entry-{tab}-{:?}",
                path.as_os_str()
            )))
            .when(index == 0, |row| {
                row.debug_selector(|| "first-file-row".to_owned())
            })
            .relative()
            .flex()
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, _| {
                        let bounds = bounds.intersect(&window.content_mask().bounds);
                        let press_view = press_view.clone();
                        let entry = pressed_entry.clone();
                        window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
                            if phase == DispatchPhase::Capture
                                && event.button == MouseButton::Left
                                && bounds.contains(&event.position)
                            {
                                let _ = press_view.update(cx, |this, cx| {
                                    this.press_entry(tab, &entry, event, window, cx)
                                });
                            }
                        });
                    },
                )
                .absolute()
                .inset_0(),
            )
            .rounded_md()
            .cursor_pointer()
            .overflow_hidden()
            .bg(rgb(if selected { p.selected } else { p.bg }))
            .text_color(rgb(p.text))
            .when(cut, |d| d.opacity(0.45))
            .hover(move |s| s.bg(rgb(if selected { p.selected } else { p.hover })))
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                let Some(index) = this.row_index(tab, &select_path) else {
                    return;
                };
                let entry = this.tab().entries[this.visible[index]].clone();
                if this.clicks.consume_native_release(tab, &entry.path) {
                    cx.stop_propagation();
                    return;
                }
                let modifiers = event.modifiers();
                this.menu = None;
                this.focus.focus(window);
                let native_count = match event {
                    ClickEvent::Mouse(mouse) => mouse.down.click_count.max(mouse.up.click_count),
                    ClickEvent::Keyboard(_) => 2,
                };
                this.trace(&format!(
                    "row-click count={native_count} path={:?}",
                    entry.path
                ));
                // Opening takes precedence over selection toggles, including
                // when the clicked folder is already selected or part of a group.
                let activate = event.is_keyboard()
                    || this
                        .clicks
                        .complete(tab, &entry.path, Instant::now(), native_count);
                if activate {
                    this.clicks.clear();
                    this.select(index, Modifiers::none(), cx);
                    this.open_entry(&entry, window, cx);
                } else {
                    this.select(index, modifiers, cx);
                }
                cx.stop_propagation();
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    let Some(index) = this.row_index(tab, &path) else {
                        return;
                    };
                    this.clicks.clear();
                    this.focus.focus(window);
                    if !this.tab().selected.contains(&path) {
                        this.select(index, Modifiers::default(), cx);
                    }
                    this.menu = Some(MenuState {
                        position: event.position,
                        kind: MenuKind::Selection,
                    });
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
            .when(!self.in_trash(), |row| {
                row.on_drag(drag, |info: &DragFiles, _, window, cx| {
                    #[cfg(not(test))]
                    {
                        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
                        if let Ok(handle) = window.window_handle() {
                            if let RawWindowHandle::AppKit(handle) = handle.as_raw() {
                                // Native URL dragging supports Finder, other apps, and our
                                // existing ExternalPaths drop targets, including other panes.
                                if unsafe {
                                    native::begin_file_drag(handle.ns_view.as_ptr(), &info.paths)
                                }
                                .unwrap_or(false)
                                {
                                    window.defer(cx, |window, cx| {
                                        cx.stop_active_drag(window);
                                    });
                                }
                            }
                        }
                    }
                    #[cfg(test)]
                    let _ = window;
                    cx.new(|_| info.clone())
                })
            });
        if navigable && !self.in_trash() {
            row = row
                .on_drop(cx.listener(move |this, info: &DragFiles, _, cx| {
                    cx.stop_propagation();
                    this.start(
                        Job::Transfer {
                            paths: info.paths.clone(),
                            destination: drop_to.clone(),
                            cut: false,
                        },
                        "Copying files",
                        cx,
                    );
                }))
                .on_drop(cx.listener(move |this, info: &ExternalPaths, _, cx| {
                    cx.stop_propagation();
                    this.start(
                        Job::Transfer {
                            paths: info.paths().to_vec(),
                            destination: external_to.clone(),
                            cut: false,
                        },
                        "Copying files",
                        cx,
                    );
                }));
        }
        let git_badge = self.tab().git.as_ref().and_then(|g| g.badge(&e.path));
        let view = self.view();
        let name_cell = |with_icon: bool| {
            div()
                .flex()
                .items_center()
                .gap_2()
                .min_w_0()
                .when(with_icon, |d| {
                    d.child(item_icon(
                        e.icon(),
                        color,
                        if grid { view.icon() } else { 20. },
                    ))
                })
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        .text_size(px(12.))
                        .child(name.clone()),
                )
                .when_some(e.content_match, |d, (line, col)| {
                    d.child(
                        div()
                            .text_size(px(10.))
                            .text_color(rgb(p.accent))
                            .child(format!("Line {line}:{col}")),
                    )
                })
                .when_some(git_badge, |d, badge| {
                    d.child(
                        div()
                            .text_size(px(10.))
                            .font_weight(FontWeight::BOLD)
                            .text_color(rgb(badge.color()))
                            .child(badge.code()),
                    )
                })
        };
        if grid {
            row.w_full()
                .h(px(view.height() - if view.vertical() { 16. } else { 4. }))
                .p_2()
                .gap_2()
                .when(view.vertical(), |d| {
                    d.flex_col().items_center().justify_center()
                })
                .when(!view.vertical(), |d| d.items_center().py_1())
                .border_1()
                .border_color(rgb(if selected { p.accent } else { p.bg }))
                .child(item_icon(e.icon(), color, view.icon()))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .when(view.vertical(), |d| d.w_full().text_center())
                        .child(if view.vertical() {
                            div()
                                .text_size(px(12.))
                                .overflow_hidden()
                                .text_ellipsis()
                                .whitespace_nowrap()
                                .child(name.clone())
                                .into_any_element()
                        } else {
                            name_cell(false).into_any_element()
                        })
                        .when(!matches!(view, View::SmallIcons | View::List), |d| {
                            d.child(
                                div()
                                    .text_size(px(10.))
                                    .text_color(rgb(p.muted))
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .whitespace_nowrap()
                                    .child(format!("{} · {}", e.kind, self.size_label(&e, false))),
                            )
                        })
                        .when(view == View::Content, |d| {
                            d.child(
                                div()
                                    .text_size(px(10.))
                                    .text_color(rgb(p.muted))
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .whitespace_nowrap()
                                    .child(format!(
                                        "{} · {}",
                                        fs::date(e.modified),
                                        e.path.parent().unwrap_or(&e.path).display()
                                    )),
                            )
                        })
                        .when(view.vertical(), |d| {
                            d.when_some(git_badge, |d, badge| {
                                d.child(
                                    div()
                                        .text_size(px(10.))
                                        .text_color(rgb(badge.color()))
                                        .child(badge.code()),
                                )
                            })
                        }),
                )
                .into_any_element()
        } else {
            row.items_center()
                .w_full()
                .h(px(view.height()))
                .px_2()
                .gap_4()
                .children(self.presentation.order.iter().map(|&column| {
                    div()
                        .w(px(self.column_width(column)))
                        .flex_shrink_0()
                        .overflow_hidden()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        .text_size(px(11.))
                        .text_color(rgb(p.muted))
                        .child(if column == Column::Name {
                            name_cell(true).into_any_element()
                        } else {
                            div()
                                .child(if column == Column::Size {
                                    self.size_label(&e, false)
                                } else {
                                    column.text(&e)
                                })
                                .into_any_element()
                        })
                }))
                .into_any_element()
        }
    }
    fn display_row(&self, row: usize, cx: &mut Context<Self>) -> AnyElement {
        let view = self.view();
        let p = self.palette();
        match self.display_rows.get(row) {
            Some(views::Row::Header { key, label, count }) => {
                let key = key.clone();
                let collapsed = self.collapsed.contains(&key);
                div()
                    .id(("group", row))
                    .debug_selector(move || format!("group-header-{row}"))
                    .flex()
                    .items_center()
                    .gap_2()
                    .h(px(32.))
                    .px_4()
                    .w_full()
                    .bg(rgb(p.surface))
                    .text_size(px(12.))
                    .font_weight(FontWeight::MEDIUM)
                    .cursor_pointer()
                    .child(icon(
                        if collapsed { "forward" } else { "down" },
                        p.muted,
                        12.,
                    ))
                    .child(format!("{label} ({count})"))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !this.collapsed.remove(&key) {
                            this.collapsed.insert(key.clone());
                        }
                        this.rebuild_rows();
                        cx.notify();
                    }))
                    .into_any_element()
            }
            Some(views::Row::Items(range)) => div()
                .flex()
                .gap_3()
                .px_4()
                .w_full()
                .h(px(view.height()))
                .children(range.clone().map(|i| {
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(self.file_row(i, !view.details(), cx))
                }))
                .children((range.len()..view.columns()).map(|_| div().flex_1().min_w_0()))
                .into_any_element(),
            None => div().into_any_element(),
        }
    }
    fn pan_files(
        &mut self,
        event: &ScrollWheelEvent,
        delta: Point<Pixels>,
        cx: &mut Context<Self>,
    ) -> bool {
        let now = Instant::now();
        let lines = matches!(event.delta, ScrollDelta::Lines(_));
        if lines
            || matches!(event.touch_phase, TouchPhase::Started)
            || self
                .files_scroll_gesture
                .is_some_and(|(_, last)| now.duration_since(last) > Duration::from_millis(250))
        {
            self.files_scroll_gesture = None;
            self.files_scroll_pending = Point::default();
            self.files_scroll_touch = !lines && matches!(event.touch_phase, TouchPhase::Started);
        }
        if delta.x == px(0.) && delta.y == px(0.) {
            if matches!(event.touch_phase, TouchPhase::Ended) {
                self.files_scroll_touch = false;
                if let Some((axis, _)) = self.files_scroll_gesture {
                    self.files_scroll_gesture = Some((axis, now));
                }
            }
            return false;
        }
        // Wait for meaningful initial motion before locking a touch gesture.
        // The first tiny sample can point sideways even during a vertical swipe.
        let intent = if self.files_scroll_touch
            && self.files_scroll_gesture.is_none()
            && !event.modifiers.shift
        {
            self.files_scroll_pending += delta;
            if self
                .files_scroll_pending
                .x
                .abs()
                .max(self.files_scroll_pending.y.abs())
                < px(4.)
            {
                if matches!(event.touch_phase, TouchPhase::Ended) {
                    self.files_scroll_touch = false;
                }
                return false;
            }
            self.files_scroll_pending
        } else {
            delta
        };
        let preferred = if event.modifiers.shift || intent.x.abs() > intent.y.abs() {
            FileScrollAxis::Horizontal
        } else {
            FileScrollAxis::Vertical
        };
        let axis = if event.modifiers.shift {
            FileScrollAxis::Horizontal
        } else {
            self.files_scroll_gesture
                .map_or(preferred, |(axis, _)| axis)
        };
        if self.files_scroll_touch || self.files_scroll_gesture.is_some() {
            self.files_scroll_gesture = Some((axis, now));
        }
        if matches!(event.touch_phase, TouchPhase::Ended) {
            self.files_scroll_touch = false;
        }
        if matches!(axis, FileScrollAxis::Vertical) {
            return false;
        }
        let dx = if event.modifiers.shift && delta.y.abs() > delta.x.abs() {
            delta.y
        } else {
            delta.x
        };
        let old = self.files_horizontal_scroll.offset();
        let maximum = self.files_horizontal_scroll.max_offset().width;
        let x = (old.x + dx).clamp(-maximum, px(0.));
        if x != old.x || old.y != px(0.) {
            self.files_horizontal_scroll.set_offset(point(x, px(0.)));
            cx.notify();
        }
        true
    }
    fn files(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let p = self.palette();
        let view = self.view();
        let grid = !view.details();
        let count = self.visible.len();
        let rows = count.div_ceil(view.columns());
        let scroll_view = cx.entity().downgrade();
        let mut area = div()
            .id("files-area")
            .relative()
            .overflow_hidden()
            .track_scroll(&self.files_horizontal_scroll)
            .debug_selector(|| "files-area".to_owned())
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .bg(rgb(p.bg))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    this.focus.focus(window);
                    if !this.type_ahead.prefix().is_empty() {
                        this.type_ahead.clear();
                        cx.notify();
                    }
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    this.type_ahead.clear();
                    this.focus.focus(window);
                    this.menu = Some(MenuState {
                        position: event.position,
                        kind: MenuKind::Background,
                    });
                    cx.notify();
                }),
            )
            .on_drop(cx.listener(|this, info: &DragFiles, window, cx| {
                cx.stop_propagation();
                this.drop_files(info.paths.clone(), this.tab().path.clone(), window, cx);
            }))
            .on_drop(cx.listener(|this, info: &ExternalPaths, window, cx| {
                cx.stop_propagation();
                this.drop_files(info.paths().to_vec(), this.tab().path.clone(), window, cx);
            }))
            .when(!self.tab().query.is_empty(), |d| {
                d.child(self.folder_header(cx))
            })
            .when(!grid, |d| d.child(self.column_header(cx)))
            .when(count > 0, |d| {
                if self.presentation.group != Group::None {
                    let entity = cx.entity();
                    let mut items = list(self.grouped_scroll.clone(), move |row, _, cx| {
                        entity.update(cx, |this, cx| this.display_row(row, cx))
                    })
                    .flex_1()
                    .min_h_0()
                    .w_full();
                    if !grid {
                        items = items.min_w(px(self.details_width()));
                    }
                    items.style().restrict_scroll_to_axis = Some(true);
                    d.child(items)
                } else {
                    let mut items = uniform_list(
                        "file-list",
                        rows,
                        cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                            range
                                .map(|row| {
                                    let start = row * view.columns();
                                    let end = (start + view.columns()).min(this.visible.len());
                                    div()
                                        .flex()
                                        .gap_3()
                                        .px_4()
                                        .w_full()
                                        .h(px(view.height()))
                                        .children((start..end).map(|i| {
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .child(this.file_row(i, grid, cx))
                                        }))
                                        .children(
                                            (end - start..view.columns())
                                                .map(|_| div().flex_1().min_w_0()),
                                        )
                                        .into_any_element()
                                })
                                .collect::<Vec<_>>()
                        }),
                    )
                    .track_scroll(self.scroll.clone())
                    .flex_1()
                    .min_h_0()
                    .w_full();
                    if !grid {
                        items = items.min_w(px(self.details_width()));
                    }
                    items.style().restrict_scroll_to_axis = Some(true);
                    d.child(items)
                }
            })
            .when(count == 0, |d| {
                d.child(
                    div()
                        .flex_1()
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .gap_3()
                        .pb_12()
                        .child(icon(
                            if self.tab().loading {
                                "refresh"
                            } else if self.tab().query.is_empty() {
                                "folder"
                            } else {
                                "search"
                            },
                            p.muted,
                            40.,
                        ))
                        .child(
                            div()
                                .text_size(px(16.))
                                .font_weight(FontWeight::MEDIUM)
                                .child(if self.tab().loading {
                                    "Reading files…"
                                } else if self.tab().issue.is_some() {
                                    "This folder could not be read"
                                } else if self.tab().query.is_empty() {
                                    "A little room for something new"
                                } else {
                                    "No matching files"
                                }),
                        )
                        .child(div().text_size(px(12.)).text_color(rgb(p.muted)).child(
                            if self.tab().loading {
                                "Large folders may take a moment."
                            } else if self.tab().query.is_empty() {
                                "Create a folder or drop files here."
                            } else {
                                "Try a different name or press Enter to search subfolders."
                            },
                        ))
                        .when(self.tab().query.is_empty() && !self.tab().loading, |d| {
                            d.child(self.button(
                                Action::NewFolder,
                                "Create folder",
                                "plus",
                                false,
                                self.running.is_none(),
                                cx,
                            ))
                        }),
                )
            });
        // Keep the viewport clipped and stationary. GPUI's default nested axis
        // scrollers otherwise apply tiny X drift even during a vertical gesture.
        area = area.child(
            canvas(
                |_, window, _| {
                    window.insert_hitbox(window.content_mask().bounds, HitboxBehavior::Normal)
                },
                move |_, hitbox, window, _| {
                    let scroll_view = scroll_view.clone();
                    let line_height = window.line_height();
                    window.on_mouse_event(move |event: &ScrollWheelEvent, phase, window, cx| {
                        if phase == DispatchPhase::Capture && hitbox.should_handle_scroll(window) {
                            let delta = event.delta.pixel_delta(line_height);
                            let horizontal = scroll_view
                                .update(cx, |this, cx| this.pan_files(event, delta, cx))
                                .unwrap_or(false);
                            if horizontal {
                                cx.stop_propagation();
                            }
                        }
                    });
                },
            )
            .absolute()
            .inset_0(),
        );
        area.style().restrict_scroll_to_axis = Some(true);
        area
    }
    fn preview(&self, cx: &mut Context<Self>) -> Div {
        let p = self.palette();
        let entries = self.selected_entries();
        let entry = if entries.len() == 1 {
            entries.first().cloned()
        } else {
            None
        };
        div()
            .flex()
            .flex_col()
            .w(px(270.))
            .flex_shrink_0()
            .h_full()
            .bg(rgb(p.surface))
            .border_l_1()
            .border_color(rgb(p.border))
            .child(
                div()
                    .h(px(48.))
                    .flex_shrink_0()
                    .px_4()
                    .flex()
                    .items_center()
                    .justify_between()
                    .border_b_1()
                    .border_color(rgb(p.border))
                    .child(
                        div()
                            .text_size(px(11.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("DETAILS & PREVIEW"),
                    )
                    .child(self.button(Action::Preview, "", "close", false, true, cx)),
            )
            .child(
                div()
                    .id("preview-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p_5()
                    .when(entry.is_none(), |d| {
                        d.child(
                            div()
                                .flex()
                                .flex_col()
                                .items_center()
                                .justify_center()
                                .pt_12()
                                .gap_4()
                                .child(icon("preview", p.muted, 40.))
                                .child(
                                    div()
                                        .text_center()
                                        .text_size(px(12.))
                                        .text_color(rgb(p.muted))
                                        .child(if entries.is_empty() {
                                            "Select a file to see its details.".into()
                                        } else {
                                            format!("{} items selected", entries.len())
                                        }),
                                ),
                        )
                    })
                    .when_some(entry, |d, e| {
                        let image = e.kind == "Image"
                            && e.path.extension().is_some_and(|s| {
                                ["png", "jpg", "jpeg", "gif", "webp"]
                                    .iter()
                                    .any(|ext| s.eq_ignore_ascii_case(ext))
                            });
                        d.child(
                            div()
                                .flex()
                                .items_center()
                                .justify_center()
                                .w_full()
                                .h(px(156.))
                                .rounded_lg()
                                .bg(rgb(p.bg))
                                .border_1()
                                .border_color(rgb(p.border))
                                .when(image, |d| {
                                    d.child(
                                        img(e.path.clone())
                                            .object_fit(ObjectFit::Contain)
                                            .max_w(px(218.))
                                            .max_h(px(148.)),
                                    )
                                })
                                .when(!image, |d| {
                                    d.child(icon(
                                        e.icon(),
                                        if e.directory { 0xd6a03c } else { p.accent },
                                        64.,
                                    ))
                                }),
                        )
                        .child(
                            div()
                                .mt_4()
                                .text_size(px(16.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(e.name.clone()),
                        )
                        .child(
                            div()
                                .mt_1()
                                .mb_5()
                                .text_size(px(11.))
                                .text_color(rgb(p.muted))
                                .child(e.kind.clone()),
                        )
                        .child(detail("Size", self.size_label(&e, true), p))
                        .when_some(e.content_match, |d, (line, col)| {
                            d.child(detail(
                                "Content match",
                                format!("Line {line}, column {col}"),
                                p,
                            ))
                        })
                        .when_some(self.tab().git.as_ref(), |d, git| {
                            let status_label = git
                                .badge(&e.path)
                                .map(|b| format!("{} ({})", b.label(), b.code()))
                                .unwrap_or_else(|| "Clean".into());
                            d.child(detail(
                                "Git status",
                                format!("{} · {}", git.branch, status_label),
                                p,
                            ))
                        })
                        .child(detail("Modified", fs::date(e.modified), p))
                        .when_some(e.created, |d, date| {
                            d.child(detail("Created", fs::date(date), p))
                        })
                        .child(detail(
                            "Permissions",
                            format!(
                                "{:o}{}",
                                e.mode & 0o777,
                                if e.readonly { " · read only" } else { "" }
                            ),
                            p,
                        ))
                        .child(
                            div()
                                .mt_3()
                                .text_size(px(10.))
                                .text_color(rgb(p.muted))
                                .child("LOCATION"),
                        )
                        .child(
                            div().mt_1().text_size(px(11.)).child(
                                e.path
                                    .parent()
                                    .map(|p| p.to_string_lossy().into_owned())
                                    .unwrap_or_default(),
                            ),
                        )
                        .child(
                            div()
                                .mt_4()
                                .flex()
                                .gap_2()
                                .child(self.button(
                                    Action::QuickLook,
                                    "Quick Look",
                                    "eye",
                                    false,
                                    true,
                                    cx,
                                ))
                                .child(self.button(Action::Reveal, "", "folder", false, true, cx)),
                        )
                        .when(
                            !e.directory && explorer::media::kind(&e.path).is_some(),
                            |d| {
                                d.child(div().mt_3().child(self.button(
                                    Action::Open,
                                    "Open viewer",
                                    e.icon(),
                                    false,
                                    true,
                                    cx,
                                )))
                            },
                        )
                        .when(
                            !self.in_trash() && !e.directory && explorer::editor::supports(&e.path),
                            |d| {
                                d.child(div().mt_3().child(self.button(
                                    Action::EditText,
                                    "Open editor",
                                    "file",
                                    false,
                                    true,
                                    cx,
                                )))
                            },
                        )
                        .when(
                            !e.directory && !image && explorer::media::kind(&e.path).is_none(),
                            |d| {
                                d.child(
                                    div()
                                        .mt_5()
                                        .border_t_1()
                                        .border_color(rgb(p.border))
                                        .pt_4()
                                        .child(
                                            div()
                                                .mb_3()
                                                .text_size(px(10.))
                                                .text_color(rgb(p.muted))
                                                .child("TEXT PREVIEW"),
                                        )
                                        .child(
                                            div().text_size(px(11.)).font_family("Menlo").child(
                                                if self.preview_body.is_empty() {
                                                    "Loading preview…".into()
                                                } else {
                                                    self.preview_body.clone()
                                                },
                                            ),
                                        ),
                                )
                            },
                        )
                    }),
            )
    }
    fn activity(&self, cx: &mut Context<Self>) -> Div {
        let p = self.palette();
        div().flex().flex_col().flex_shrink_0()
            .when_some(self.running.as_ref(),|d,r|d.child(div().flex().items_center().gap_2().px_4().py_2().bg(rgb(p.selected))
                .child(format!("{} · {} transferred · {} queued{}",r.label,fs::human_size(r.bytes),self.queue.len(),if r.control.paused.load(Ordering::Relaxed){" · Paused"}else{""}))
                .child(div().flex_1())
                .child(div().id("pause-operation").cursor_pointer().px_3().py_1().rounded_md().bg(rgb(p.bg)).child(if r.control.paused.load(Ordering::Relaxed){"Resume"}else{"Pause"}).on_click(cx.listener(|this,_,_,cx|{if let Some(r)=&this.running{r.control.paused.fetch_xor(true,Ordering::Relaxed);}cx.notify();})))
                .child(div().id("cancel-operation").cursor_pointer().px_3().py_1().rounded_md().bg(rgb(p.bg)).child("Cancel").on_click(cx.listener(|this,_,_,cx|{if let Some(r)=&mut this.running{r.cancel.store(true,Ordering::Relaxed);r.label="Cancelling…".into();}cx.notify();})))
            ))
            .when(self.retry.is_some(),|d|d.child(self.button(Action::Retry,"Retry failed items","refresh",false,true,cx)))
            .when(self.queue_visible&&!self.queue.is_empty(),|d|d.child(div().id("transfer-queue").max_h(px(140.)).overflow_y_scroll().px_4().bg(rgb(p.surface)).children(self.queue.iter().enumerate().map(|(index,queued)|div().flex().items_center().gap_3().py_1().child(format!("{}. {}",index+1,queued.label)).child(div().flex_1()).child(div().id(("remove-job",index)).cursor_pointer().child("Remove").on_click(cx.listener(move|this,_,_,cx|{this.queue.remove(index);cx.notify();})))))))
            .when_some(self.conflict.as_ref(),|d,conflict|d.child(div().id("transfer-conflict").flex().flex_col().gap_2().p_3().bg(rgb(p.surface)).border_1().border_color(rgb(p.accent))
                .child("Destination already exists")
                .child(format!("Source: {}",conflict.source.display())).child(format!("Destination: {}",conflict.target.display()))
                .child("Replace moves the old destination to Trash. Folder replacement replaces the whole folder.")
                .child(div().id("conflict-all").debug_selector(||"conflict-all".into()).cursor_pointer().child(if conflict.all{"☑ Apply to all conflicts in this transfer"}else{"☐ Apply to all conflicts in this transfer"}).on_click(cx.listener(|this,_,_,cx|{if let Some(conflict)=&mut this.conflict{conflict.all=!conflict.all;}cx.notify();})))
                .child(div().flex().gap_3().children([(jobs::ConflictAction::Replace,"Replace"),(jobs::ConflictAction::Skip,"Skip"),(jobs::ConflictAction::KeepBoth,"Keep Both")].into_iter().map(|(action,label)|div().id(label).debug_selector(move||format!("conflict-{label}")).cursor_pointer().px_3().py_1().rounded_md().bg(rgb(p.selected)).child(label).on_click(cx.listener(move|this,_,_,cx|{if let Some(conflict)=this.conflict.take(){let _=conflict.reply.send(jobs::ConflictChoice{action,all:conflict.all});}cx.notify();}))))))
            )
    }
    fn status(&self) -> Div {
        let p = self.palette();
        let count = self.tab().selected.len();
        let bytes: u64 = self
            .selected_entries()
            .iter()
            .filter_map(|e| self.entry_bytes(e))
            .fold(0u64, u64::saturating_add);
        let unknown = self
            .selected_entries()
            .iter()
            .filter(|e| self.entry_bytes(e).is_none())
            .count();
        div()
            .flex()
            .items_center()
            .gap_3()
            .h(px(26.))
            .px_4()
            .flex_shrink_0()
            .border_t_1()
            .border_color(rgb(p.border))
            .bg(rgb(p.surface))
            .text_size(px(10.))
            .text_color(rgb(p.muted))
            .child(format!("{} items", self.visible.len()))
            .when(count > 0, |d| {
                d.child(div().w(px(1.)).h(px(12.)).bg(rgb(p.border)))
                    .child(format!(
                        "{count} selected · {}{}",
                        fs::human_size(bytes),
                        if unknown > 0 {
                            format!(" + {unknown} unmeasured")
                        } else {
                            String::new()
                        }
                    ))
            })
            .when(!self.type_ahead.prefix().is_empty(), |d| {
                d.child(
                    div()
                        .max_w(px(240.))
                        .overflow_hidden()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        .child(format!("Jump to: {}", self.type_ahead.prefix())),
                )
            })
            .child(div().flex_1())
            .when(self.tab().loading, |d| d.child("Searching…"))
            .when(self.size_worker.is_some(), |d| {
                d.child("Calculating folder sizes…")
            })
            .when(self.settings.hidden, |d| d.child("Hidden files visible"))
            .child(if self.settings.grid {
                "Large icons"
            } else {
                "Details"
            })
    }
    fn menu_checked(&self, action: Action) -> bool {
        match action {
            Action::ExtraLargeIcons => self.view() == View::ExtraLargeIcons,
            Action::Grid => self.view() == View::LargeIcons,
            Action::MediumIcons => self.view() == View::MediumIcons,
            Action::SmallIcons => self.view() == View::SmallIcons,
            Action::SimpleList => self.view() == View::List,
            Action::List => self.view() == View::Details,
            Action::Tiles => self.view() == View::Tiles,
            Action::Content => self.view() == View::Content,
            Action::Compact => self.view() == View::Compact,
            Action::GroupNone => self.presentation.group == Group::None,
            Action::GroupKind => self.presentation.group == Group::Kind,
            Action::GroupExtension => self.presentation.group == Group::Extension,
            Action::GroupModified => self.presentation.group == Group::Modified,
            Action::GroupSize => self.presentation.group == Group::Size,
            _ => false,
        }
    }
    fn tool_operations_busy(&self, cx: &App) -> bool {
        self.tabs.iter().any(|t| {
            t.archive.as_ref().is_some_and(|a| a.read(cx).busy())
                || t.screenshots.as_ref().is_some_and(|s| s.read(cx).busy())
        })
    }
    fn context_menu(&self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let menu = self.menu.as_ref()?;
        let p = self.palette();
        let n = self.tab().selected.len();
        let idle = self.running.is_none();
        let items: Vec<(Action, &str, &str, &str, bool)> = match menu.kind {
            MenuKind::New => vec![
                (Action::NewFolder, "Folder", "folder", "⇧⌘N", idle),
                (Action::NewFile, "Text document", "file", "", idle),
            ],
            MenuKind::Sort => vec![
                (Action::SortName, "Name", "file", "", true),
                (Action::SortModified, "Date modified", "refresh", "", true),
                (Action::SortKind, "Type", "grid", "", true),
                (Action::SortSize, "Size", "drive", "", true),
                (
                    Action::SortDirection,
                    if self.descending {
                        "Ascending"
                    } else {
                        "Descending"
                    },
                    "sort",
                    "",
                    true,
                ),
            ],
            MenuKind::View => vec![
                (
                    Action::ExtraLargeIcons,
                    "Extra large icons",
                    "grid",
                    "",
                    true,
                ),
                (Action::Grid, "Large icons", "grid", "⌘2", true),
                (Action::MediumIcons, "Medium icons", "grid", "", true),
                (Action::SmallIcons, "Small icons", "grid", "", true),
                (Action::SimpleList, "List", "list", "", true),
                (Action::List, "Details", "list", "⌘1", true),
                (Action::Tiles, "Tiles", "grid", "", true),
                (Action::Content, "Content", "list", "", true),
                (Action::Compact, "Compact details", "list", "", true),
                (Action::GroupMenu, "Group by…", "sort", "", true),
                (Action::Columns, "Choose columns…", "list", "", true),
                (
                    Action::FolderSizes,
                    "Calculate all folder sizes",
                    "drive",
                    "",
                    true,
                ),
                (
                    Action::CancelSizes,
                    "Cancel size calculation",
                    "close",
                    "",
                    self.size_worker.is_some(),
                ),
                (
                    Action::Hidden,
                    if self.settings.hidden {
                        "Hide hidden items"
                    } else {
                        "Show hidden items"
                    },
                    "eye",
                    "⇧⌘.",
                    true,
                ),
                (
                    Action::Preview,
                    if self.settings.preview {
                        "Hide preview pane"
                    } else {
                        "Show preview pane"
                    },
                    "preview",
                    "⇧⌘P",
                    true,
                ),
                (
                    Action::Dark,
                    if self.settings.dark {
                        "Light theme"
                    } else {
                        "Dark theme"
                    },
                    "sun",
                    "",
                    true,
                ),
            ],
            MenuKind::Group => vec![
                (Action::GroupNone, "None", "list", "", true),
                (Action::GroupKind, "Type", "grid", "", true),
                (Action::GroupExtension, "Extension", "file", "", true),
                (Action::GroupModified, "Date modified", "refresh", "", true),
                (Action::GroupSize, "Size", "drive", "", true),
                (
                    Action::GroupDirection,
                    if self.presentation.group_descending {
                        "Ascending groups"
                    } else {
                        "Descending groups"
                    },
                    "sort",
                    "",
                    self.presentation.group != Group::None,
                ),
            ],
            MenuKind::Background if self.in_trash() => vec![
                (
                    Action::EmptyTrash,
                    "Empty Trash",
                    "trash",
                    "",
                    idle && !self.tab().entries.is_empty(),
                ),
                (Action::Refresh, "Refresh", "refresh", "⌘R", true),
                (Action::CopyPath, "Copy as path", "copy", "⌥⌘C", true),
                (Action::Reveal, "Show in Finder", "folder", "", true),
            ],
            MenuKind::Selection if self.in_trash() => vec![
                (Action::RestoreTrash, "Restore", "undo", "", n > 0 && idle),
                (
                    Action::RestoreTrashTo,
                    "Restore to…",
                    "folder",
                    "",
                    n > 0 && idle,
                ),
                (Action::QuickLook, "Quick Look", "eye", "Space", n > 0),
                (Action::Copy, "Copy", "copy", "⌘C", n > 0),
                (Action::CopyPath, "Copy as path", "copy", "⌥⌘C", n > 0),
                (Action::Reveal, "Show in Finder", "folder", "", n > 0),
                (Action::Properties, "Properties", "info", "⌘I", true),
                (
                    Action::DeleteForever,
                    "Delete permanently",
                    "trash",
                    "⌘⌫",
                    n > 0 && idle,
                ),
            ],
            MenuKind::Background => vec![
                (Action::NewFolder, "New folder", "plus", "⇧⌘N", idle),
                (Action::NewFile, "New file", "file", "", idle),
                (Action::Paste, "Paste", "paste", "⌘V", true),
                (
                    Action::StorageAnalyzer,
                    "Find large folders…",
                    "drive",
                    "",
                    true,
                ),
                (Action::CopyPath, "Copy as path", "copy", "⌥⌘C", true),
                (
                    Action::Undo,
                    "Undo last operation",
                    "undo",
                    "⌘Z",
                    idle && !self.undo.is_empty(),
                ),
                (Action::Pin, "Pin / unpin folder", "pin", "", true),
                (Action::Terminal, "Open in Terminal", "terminal", "", true),
                (
                    Action::BuiltinTerminal,
                    "Open Built-in Terminal",
                    "terminal",
                    "",
                    true,
                ),
                (Action::Reveal, "Show in Finder", "folder", "", true),
                (Action::Properties, "Folder properties", "info", "⌘I", true),
            ],
            MenuKind::Selection => vec![
                (
                    Action::StorageAnalyzer,
                    "Find large folders…",
                    "drive",
                    "",
                    n == 1 && self.selected_entries()[0].navigable(),
                ),
                (Action::BatchRename, "Batch rename…", "rename", "", n > 0),
                (
                    Action::CopyOther,
                    "Copy to other pane",
                    "copy",
                    "",
                    n > 0 && self.other.is_some(),
                ),
                (
                    Action::MoveOther,
                    "Move to other pane",
                    "cut",
                    "",
                    n > 0 && self.other.is_some(),
                ),
                (Action::Open, "Open", "folder", "↵", n > 0),
                (Action::OpenWith, "Open With…", "forward", "", n > 0),
                (
                    Action::EditText,
                    "Edit as text",
                    "file",
                    "",
                    n == 1 && !self.selected_entries()[0].directory,
                ),
                (
                    Action::OpenExternal,
                    "Open externally",
                    "forward",
                    "",
                    n > 0,
                ),
                (Action::QuickLook, "Quick Look", "eye", "Space", n > 0),
                (Action::Terminal, "Open in Terminal", "terminal", "", true),
                (
                    Action::BuiltinTerminal,
                    "Open Built-in Terminal",
                    "terminal",
                    "",
                    true,
                ),
                (Action::Copy, "Copy", "copy", "⌘C", n > 0),
                (Action::Cut, "Cut", "cut", "⌘X", n > 0),
                (Action::CopyPath, "Copy as path", "copy", "⌥⌘C", n > 0),
                (Action::Paste, "Paste", "paste", "⌘V", true),
                (Action::Rename, "Rename", "rename", "F2", n == 1 && idle),
                (Action::Duplicate, "Duplicate", "copy", "⌘D", n > 0 && idle),
                (
                    Action::Compress,
                    "Compress to ZIP",
                    "archive",
                    "",
                    n > 0 && idle,
                ),
                (
                    Action::Extract,
                    "Extract ZIP",
                    "archive",
                    "",
                    self.selected_entries().iter().any(|e| {
                        e.path
                            .extension()
                            .is_some_and(|x| x.eq_ignore_ascii_case("zip"))
                    }),
                ),
                (Action::Pin, "Pin / unpin folder", "pin", "", true),
                (Action::Reveal, "Show in Finder", "folder", "", n > 0),
                (Action::Properties, "Properties", "info", "⌘I", true),
                (Action::Trash, "Move to Trash", "trash", "⌘⌫", n > 0 && idle),
            ],
        };
        let height = items.len() as f32 * 32. + 12.;
        let size = window.viewport_size();
        let x = menu.position.x.min(size.width - px(254.)).max(px(4.));
        let y = menu.position.y.min(size.height - px(height)).max(px(4.));
        Some(
            div()
                .id("context-menu")
                .absolute()
                .occlude()
                .left(x)
                .top(y)
                .w(px(250.))
                .max_h((size.height - px(8.)).max(px(32.)))
                .overflow_y_scroll()
                .py_1()
                .rounded_lg()
                .bg(rgb(p.bg))
                .shadow_lg()
                .border_1()
                .border_color(rgb(p.border))
                .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                    this.menu = None;
                    cx.notify();
                }))
                .children(
                    items
                        .into_iter()
                        .map(|(action, label, glyph, shortcut, enabled)| {
                            div()
                                .id(("menu", action as usize))
                                .debug_selector(move || format!("menu-action-{}", action as usize))
                                .when(action == Action::NewFolder, |d| {
                                    d.debug_selector(|| "menu-new-folder".to_owned())
                                })
                                .when(action == Action::Grid, |d| {
                                    d.debug_selector(|| "menu-large-icons".to_owned())
                                })
                                .when(action == Action::Dark, |d| {
                                    d.debug_selector(|| "menu-theme".into())
                                })
                                .when(action == Action::CopyPath, |d| {
                                    d.debug_selector(|| "menu-copy-path".into())
                                })
                                .when(action == Action::SortModified, |d| {
                                    d.debug_selector(|| "menu-sort-modified".to_owned())
                                })
                                .when(action == Action::SortSize, |d| {
                                    d.debug_selector(|| "menu-sort-size".to_owned())
                                })
                                .when(action == Action::Terminal, |d| {
                                    d.debug_selector(|| "menu-terminal".to_owned())
                                })
                                .when(action == Action::BuiltinTerminal, |d| {
                                    d.debug_selector(|| "menu-builtin-terminal".into())
                                })
                                .when(action == Action::FolderSizes, |d| {
                                    d.debug_selector(|| "menu-folder-sizes".to_owned())
                                })
                                .when(action == Action::RestoreTrash, |d| {
                                    d.debug_selector(|| "menu-restore-trash".to_owned())
                                })
                                .when(action == Action::DeleteForever, |d| {
                                    d.debug_selector(|| "menu-delete-forever".to_owned())
                                })
                                .flex()
                                .items_center()
                                .gap_3()
                                .h(px(32.))
                                .mx_1()
                                .px_3()
                                .rounded_md()
                                .text_size(px(12.))
                                .cursor_pointer()
                                .text_color(rgb(
                                    if matches!(
                                        action,
                                        Action::Trash | Action::DeleteForever | Action::EmptyTrash
                                    ) {
                                        0xd76868
                                    } else {
                                        p.text
                                    },
                                ))
                                .when(!enabled, |d| d.opacity(0.35).cursor_default())
                                .when(enabled, |d| {
                                    d.hover(move |s| s.bg(rgb(p.hover))).on_click(cx.listener(
                                        move |this, _, window, cx| this.perform(action, window, cx),
                                    ))
                                })
                                .child(icon(
                                    if self.menu_checked(action) {
                                        "check"
                                    } else {
                                        glyph
                                    },
                                    p.muted,
                                    15.,
                                ))
                                .child(label)
                                .child(div().flex_1())
                                .child(
                                    div()
                                        .text_size(px(10.))
                                        .text_color(rgb(p.muted))
                                        .child(shortcut),
                                )
                        }),
                )
                .into_any_element(),
        )
    }
    fn modal(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let modal = self.modal.as_ref()?;
        let p = self.palette();
        let (title, subtitle, confirm) = match modal {
            Modal::Create {
                directory: true, ..
            } => (
                "New folder",
                "Give your new folder a name.",
                "Create folder",
            ),
            Modal::Create {
                directory: false, ..
            } => (
                "New file",
                "Create an empty file in this folder.",
                "Create file",
            ),
            Modal::Rename(_) => (
                "Rename item",
                "Existing files will never be overwritten.",
                "Rename",
            ),
            Modal::Trash(_) => (
                "Move to Trash?",
                "You can undo this operation or restore the items from Trash.",
                "Move to Trash",
            ),
            Modal::DeleteTrash { empty: true, .. } => (
                "Empty Trash?",
                "Permanently delete the listed items. This cannot be undone.",
                "Empty Trash",
            ),
            Modal::DeleteTrash { .. } => (
                "Delete permanently?",
                "These items will be permanently deleted. This cannot be undone.",
                "Delete permanently",
            ),
            Modal::Properties(_) => ("Properties", "File information on this Mac.", "Done"),
            Modal::Help => (
                "Make yourself at home",
                concat!(
                    "Explorer for macOS · v",
                    env!("CARGO_PKG_VERSION"),
                    " · Rust + GPUI"
                ),
                "Done",
            ),
            Modal::BatchRename(_) => (
                "Batch rename",
                "Preview every change before applying. Existing names are never overwritten.",
                "Apply renames",
            ),
            Modal::SearchHelp => (
                "Search filters",
                "Type a query, then press Enter to search subfolders.",
                "Done",
            ),
            Modal::CommandPalette => (
                "Command palette & fuzzy jump",
                "Type a command, folder, or file name (prefix with > for commands only).",
                "Run",
            ),
            Modal::Columns => (
                "Choose columns",
                "Toggle columns and use the arrows to change their order. Name stays visible.",
                "Done",
            ),
            Modal::OpenWith { .. } => (
                "Open With",
                "Choose an application for the selected files.",
                "Done",
            ),
        };
        let input = matches!(modal, Modal::Create { .. } | Modal::Rename(_));
        let mut content = div().flex().flex_col().gap_3();
        match modal {
            Modal::Columns => {
                let mut columns = self.presentation.order.clone();
                columns.extend(
                    Column::ALL
                        .into_iter()
                        .filter(|c| !self.presentation.order.contains(c)),
                );
                content = content.children(columns.into_iter().map(|column| {
                    let checked = self.presentation.order.contains(&column);
                    let position = self.presentation.order.iter().position(|c| *c == column);
                    let move_button = |up: bool| {
                        div()
                            .id((
                                if up { "column-up" } else { "column-down" },
                                column as usize,
                            ))
                            .debug_selector(move || {
                                format!(
                                    "column-{}-{}",
                                    if up { "up" } else { "down" },
                                    column as usize
                                )
                            })
                            .px_2()
                            .py_1()
                            .cursor_pointer()
                            .text_color(rgb(p.muted))
                            .child(if up { "↑" } else { "↓" })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(index) =
                                    this.presentation.order.iter().position(|c| *c == column)
                                {
                                    let next = if up {
                                        index.saturating_sub(1)
                                    } else {
                                        (index + 1).min(this.presentation.order.len() - 1)
                                    };
                                    this.presentation.order.swap(index, next);
                                    this.save();
                                    cx.notify();
                                }
                                cx.stop_propagation();
                            }))
                    };
                    div()
                        .id(("choose-column", column as usize))
                        .flex()
                        .items_center()
                        .gap_2()
                        .px_3()
                        .py_1()
                        .rounded_md()
                        .bg(rgb(p.surface))
                        .child(
                            div()
                                .id(("toggle-column", column as usize))
                                .debug_selector(move || {
                                    format!("toggle-column-{}", column as usize)
                                })
                                .flex_1()
                                .cursor_pointer()
                                .text_size(px(12.))
                                .child(format!(
                                    "{}  {}",
                                    if checked { "☑" } else { "☐" },
                                    column.label()
                                ))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if column != Column::Name {
                                        if let Some(i) = this
                                            .presentation
                                            .order
                                            .iter()
                                            .position(|c| *c == column)
                                        {
                                            this.presentation.order.remove(i);
                                        } else {
                                            this.presentation.order.push(column);
                                        }
                                        this.save();
                                        cx.notify();
                                    }
                                })),
                        )
                        .when(position.is_some(), |d| {
                            d.child(move_button(true)).child(move_button(false))
                        })
                }));
            }
            Modal::OpenWith {
                paths,
                applications,
            } => {
                let paths = paths.clone();
                content = content
                    .children(applications.iter().enumerate().map(|(i, app)| {
                        let app = app.clone();
                        let paths = paths.clone();
                        div()
                            .id(("open-with-app", i))
                            .debug_selector(move || format!("open-with-app-{i}"))
                            .px_3()
                            .py_2()
                            .rounded_md()
                            .bg(rgb(p.surface))
                            .cursor_pointer()
                            .text_size(px(12.))
                            .child(app.name.clone())
                            .child(
                                div()
                                    .text_size(px(10.))
                                    .text_color(rgb(p.muted))
                                    .child(app.path.to_string_lossy().into_owned()),
                            )
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.close_modal(window, cx);
                                this.launch_with(app.path.clone(), paths.clone());
                            }))
                    }))
                    .child(
                        div()
                            .id("open-with-other")
                            .debug_selector(|| "open-with-other".into())
                            .px_3()
                            .py_2()
                            .rounded_md()
                            .bg(rgb(p.surface))
                            .cursor_pointer()
                            .child("Choose another application…")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                let paths = paths.clone();
                                this.close_modal(window, cx);
                                let picker = cx.prompt_for_paths(PathPromptOptions {
                                    files: true,
                                    directories: true,
                                    multiple: false,
                                    prompt: Some("Choose an application (.app)".into()),
                                });
                                cx.spawn(async move |this, cx| match picker.await {
                                    Ok(Ok(Some(apps))) => {
                                        if let Some(app) = apps.first() {
                                            let app = app.clone();
                                            let _ = this
                                                .update(cx, |this, _| this.launch_with(app, paths));
                                        }
                                    }
                                    Ok(Err(error)) => {
                                        let _ = this.update(cx, |this, cx| {
                                            this.result(
                                                Err(std::io::Error::other(error.to_string())),
                                                cx,
                                            )
                                        });
                                    }
                                    _ => {}
                                })
                                .detach();
                            })),
                    );
            }
            Modal::CommandPalette => {
                let items = self.palette_items(cx);
                let active_idx = self.palette_index.min(items.len().saturating_sub(1));
                content = content
                    .child(
                        div()
                            .id("command-palette-input")
                            .debug_selector(|| "command-palette-input".into())
                            .border_1()
                            .border_color(rgb(p.accent))
                            .rounded_md()
                            .bg(rgb(p.surface))
                            .child(self.palette_query.clone()),
                    )
                    .child(
                        div()
                            .id("command-palette-list")
                            .debug_selector(|| "command-palette-list".into())
                            .max_h(px(340.))
                            .overflow_y_scroll()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .children(items.into_iter().enumerate().map(|(idx, item)| {
                                let selected = idx == active_idx;
                                let target = item.target.clone();
                                div()
                                    .id(("palette-item", idx))
                                    .debug_selector(move || format!("palette-item-{idx}"))
                                    .flex()
                                    .items_center()
                                    .gap_3()
                                    .px_3()
                                    .py_2()
                                    .rounded_md()
                                    .cursor_pointer()
                                    .bg(rgb(if selected { p.selected } else { p.bg }))
                                    .hover(move |s| {
                                        s.bg(rgb(if selected { p.selected } else { p.hover }))
                                    })
                                    .child(item_icon(item.glyph, p.accent, 18.))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .flex()
                                            .flex_col()
                                            .child(
                                                div()
                                                    .text_size(px(12.))
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .overflow_hidden()
                                                    .text_ellipsis()
                                                    .whitespace_nowrap()
                                                    .child(item.title),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(10.))
                                                    .text_color(rgb(p.muted))
                                                    .overflow_hidden()
                                                    .text_ellipsis()
                                                    .whitespace_nowrap()
                                                    .child(item.subtitle),
                                            ),
                                    )
                                    .when(!item.shortcut.is_empty(), |d| {
                                        d.child(
                                            div()
                                                .px_2()
                                                .py_0p5()
                                                .rounded_sm()
                                                .bg(rgb(p.surface))
                                                .text_size(px(10.))
                                                .text_color(rgb(p.muted))
                                                .child(item.shortcut),
                                        )
                                    })
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.close_modal(window, cx);
                                        this.run_palette_target(target.clone(), window, cx);
                                    }))
                            })),
                    );
            }
            Modal::BatchRename(_) => {
                content = content
                    .child("Pattern: {name}, {ext}, {n}, {n:03}, {date} (local modified date)")
                    .child(self.batch_pattern.clone())
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(div().flex_1().child(self.batch_find.clone()))
                            .child(div().flex_1().child(self.batch_replace.clone()))
                            .child(div().w(px(90.)).child(self.batch_start.clone())),
                    )
                    .child(div().flex().flex_wrap().items_center().gap_2().child("Match:")
                        .children(explorer::batch::MatchScope::ALL.into_iter().map(|scope| {
                            let selected=self.batch_scope==scope;
                            div().id(("batch-match",scope as usize))
                                .debug_selector(move||format!("batch-match-{}",scope.label().to_lowercase()))
                                .px_2().py_1().rounded_md().border_1().border_color(rgb(if selected {p.accent}else{p.border}))
                                .bg(rgb(if selected {p.selected}else{p.surface})).text_size(px(11.)).cursor_pointer().child(scope.label())
                                .on_click(cx.listener(move|this,_,_,cx|{this.batch_scope=scope;this.modal_error=None;cx.notify();}))
                        })))
                    .child(div().text_size(px(11.)).text_color(rgb(p.muted)).child(self.batch_scope.hint()))
                    .child(div().text_size(px(11.)).text_color(rgb(p.muted)).child("Case-sensitive, literal matching in the base name. Leave replacement empty to remove matches. Include {ext} to keep the extension and {n} only for numbering."));
                content = match self.batch_plan(cx) {
                    Ok(plan) => content
                        .child(format!("{} items will change", plan.len()))
                        .child(
                            div()
                                .id("rename-preview")
                                .debug_selector(|| "rename-preview".into())
                                .max_h(px(280.))
                                .overflow_y_scroll()
                                .children(plan.iter().map(|item| {
                                    div().text_size(px(12.)).py_1().child(format!(
                                        "{}  →  {}",
                                        item.from.file_name().unwrap_or_default().to_string_lossy(),
                                        item.to.file_name().unwrap_or_default().to_string_lossy()
                                    ))
                                })),
                        ),
                    Err(error) => {
                        content.child(div().text_color(rgb(0xd76868)).child(error.to_string()))
                    }
                };
            }
            Modal::SearchHelp => {
                content=content.children([
                "report — filenames containing report",
                "name:report ext:pdf,txt min:10KB max:20MB",
                "content:\"invoice paid\" ext:txt,json,html",
                "after:2026-01-01 before:2026-12-31",
                "Filters combine. Names/content ignore case. Dates use UTC.",
                "Content search reads UTF-8/UTF-16 text up to 16 MB per file; links are not followed.",
                "Subfolder searches stop at 10,000 matches and can be cancelled by clearing search.",
            ].into_iter().map(|text|div().text_size(px(12.)).child(text)));
            }
            Modal::Create { parent, .. } => {
                content = content.child(
                    div()
                        .text_size(px(11.))
                        .text_color(rgb(p.muted))
                        .child(parent.to_string_lossy().into_owned()),
                );
            }
            Modal::Rename(path) => {
                content = content.child(
                    div()
                        .text_size(px(11.))
                        .text_color(rgb(p.muted))
                        .child(path.to_string_lossy().into_owned()),
                );
            }
            Modal::Trash(paths) => {
                content = content
                    .children(paths.iter().take(6).map(|path| {
                        div()
                            .flex()
                            .gap_2()
                            .items_center()
                            .child(icon("file", p.muted, 16.))
                            .child(
                                path.file_name()
                                    .unwrap_or_default()
                                    .to_string_lossy()
                                    .into_owned(),
                            )
                    }))
                    .when(paths.len() > 6, |d| {
                        d.child(format!("and {} more items", paths.len() - 6))
                    });
            }
            Modal::DeleteTrash { items, .. } => {
                content = content
                    .child(format!(
                        "{} item{}",
                        items.len(),
                        if items.len() == 1 { "" } else { "s" }
                    ))
                    .children(items.iter().take(6).map(|item| {
                        div().child(
                            item.path
                                .file_name()
                                .unwrap_or_default()
                                .to_string_lossy()
                                .into_owned(),
                        )
                    }))
                    .when(items.len() > 6, |d| {
                        d.child(format!("and {} more items", items.len() - 6))
                    });
            }
            Modal::Properties(entries) => {
                if entries.len() == 1 {
                    let e = &entries[0];
                    content = content
                        .child(detail("Name", e.name.clone(), p))
                        .child(detail("Kind", e.kind.clone(), p))
                        .child(detail("Location", e.path.to_string_lossy().into_owned(), p))
                        .child(detail("Size", self.size_label(e, true), p))
                        .child(detail("Modified", fs::date(e.modified), p))
                        .when_some(e.created, |d, t| d.child(detail("Created", fs::date(t), p)))
                        .child(detail("Permissions", format!("{:o}", e.mode & 0o777), p));
                    if e.symlink {
                        content = content.child(detail(
                            "Link target",
                            std::fs::read_link(&e.path)
                                .map(|p| p.to_string_lossy().into_owned())
                                .unwrap_or_else(|_| "Unavailable".into()),
                            p,
                        ));
                    }
                    if self.in_trash() {
                        content = content.child(detail(
                            "Original location",
                            TrashHistory::load(&TrashHistory::location())
                                .original(&e.path)
                                .map(|path| path.to_string_lossy().into_owned())
                                .unwrap_or_else(|| "Unknown · choose Restore to…".into()),
                            p,
                        ));
                    }
                } else {
                    content = content
                        .child(detail("Items", entries.len().to_string(), p))
                        .child(detail(
                            "Total size",
                            format!(
                                "{} · {} unmeasured",
                                fs::human_size(
                                    entries
                                        .iter()
                                        .filter_map(|e| self.entry_bytes(e))
                                        .fold(0u64, u64::saturating_add)
                                ),
                                entries
                                    .iter()
                                    .filter(|e| self.entry_bytes(e).is_none())
                                    .count()
                            ),
                            p,
                        ));
                }
                if entries.iter().any(|entry| entry.directory) {
                    content = content.child(
                        div()
                            .mt_3()
                            .flex()
                            .gap_2()
                            .child(self.button(
                                Action::FolderSizes,
                                "Recalculate size",
                                "drive",
                                false,
                                self.size_worker.is_none(),
                                cx,
                            ))
                            .when(self.size_worker.is_some(), |d| {
                                d.child(self.button(
                                    Action::CancelSizes,
                                    "Cancel",
                                    "close",
                                    false,
                                    true,
                                    cx,
                                ))
                            }),
                    );
                }
            }
            Modal::Help => {
                content=content.children([
                ("Command palette / jump","⌘K / ⌘P"),("New / close tab","⌘T / ⌘W"),("Next / previous tab","⌃Tab / ⌃⇧Tab or ⇧⌘] / ⇧⌘["),("Jump to tab / last tab","⌥⌘1–8 / ⌥⌘9"),("Go to path / search","⌘L / ⌘F"),("Search subfolders","Enter in search field"),
                ("Back / forward / up","⌘[ / ⌘] / ⌘↑"),("Open / Quick Look","Enter / Space"),("Copy / cut / paste","⌘C / ⌘X / ⌘V"),("Copy as path","⌥⌘C"),
                ("New folder / rename","⇧⌘N / F2"),("Duplicate / undo","⌘D / ⌘Z"),("Move to Trash","⌘Backspace"),
                ("Select multiple / range","⌘Click / ⇧Click"),("List / grid view","⌘1 / ⌘2"),("Hidden files / preview","⇧⌘. / ⇧⌘P"),
                ("Properties / refresh","⌘I / ⌘R"),
            ].into_iter().map(|(label,keys)|detail(label,keys.into(),p))).child(div().mt_2().text_size(px(11.)).text_color(rgb(p.muted)).child("Drag files onto folders to copy them. You can also drop files from Finder. Name conflicts receive a new name automatically."));
            }
        }
        Some(
            div()
                .absolute()
                .occlude()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .bg(rgba(0x0c142b65))
                .child(
                    div()
                        .id("modal")
                        .w(px(500.))
                        .max_h(px(640.))
                        .overflow_y_scroll()
                        .rounded_xl()
                        .shadow_lg()
                        .bg(rgb(p.bg))
                        .border_1()
                        .border_color(rgb(p.border))
                        .p_6()
                        .child(
                            div()
                                .text_size(px(21.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(title),
                        )
                        .child(
                            div()
                                .mt_2()
                                .mb_5()
                                .text_size(px(12.))
                                .text_color(rgb(p.muted))
                                .child(subtitle),
                        )
                        .child(content)
                        .when(input, |d| {
                            d.child(
                                div()
                                    .mt_4()
                                    .border_1()
                                    .border_color(rgb(p.accent))
                                    .rounded_md()
                                    .bg(rgb(p.surface))
                                    .child(self.field.clone()),
                            )
                        })
                        .when_some(self.modal_error.clone(), |d, error| {
                            d.child(
                                div()
                                    .mt_3()
                                    .text_size(px(12.))
                                    .text_color(rgb(0xd76868))
                                    .child(error),
                            )
                        })
                        .child(
                            div()
                                .mt_6()
                                .flex()
                                .justify_end()
                                .gap_3()
                                .when(
                                    !matches!(
                                        modal,
                                        Modal::Properties(_) | Modal::Help | Modal::Columns
                                    ),
                                    |d| {
                                        d.child(
                                            div()
                                                .id("modal-cancel")
                                                .debug_selector(|| "modal-cancel".to_owned())
                                                .px_4()
                                                .py_2()
                                                .rounded_md()
                                                .cursor_pointer()
                                                .bg(rgb(p.surface))
                                                .border_1()
                                                .border_color(rgb(p.border))
                                                .child("Cancel")
                                                .on_click(cx.listener(|this, _, window, cx| {
                                                    this.close_modal(window, cx)
                                                })),
                                        )
                                    },
                                )
                                .child(
                                    div()
                                        .id("modal-submit")
                                        .px_4()
                                        .py_2()
                                        .rounded_md()
                                        .cursor_pointer()
                                        .text_color(rgb(0xffffff))
                                        .bg(rgb(
                                            if matches!(
                                                modal,
                                                Modal::Trash(_) | Modal::DeleteTrash { .. }
                                            ) {
                                                0xc75959
                                            } else {
                                                p.accent
                                            },
                                        ))
                                        .child(confirm)
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.submit_modal(window, cx)
                                        })),
                                ),
                        ),
                )
                .into_any_element(),
        )
    }
}
impl Focusable for Explorer {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}
impl Render for Explorer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(duplicates) = &self.tab().duplicates {
            duplicates.update(cx, |duplicates, cx| {
                duplicates.set_dark(self.settings.dark, cx)
            });
        }
        if let Some(storage) = &self.tab().storage {
            storage.update(cx, |storage, cx| storage.set_dark(self.settings.dark, cx));
        }
        if let Some(archive) = &self.tab().archive {
            archive.update(cx, |archive, cx| archive.set_dark(self.settings.dark, cx));
        }
        if let Some(screenshots) = &self.tab().screenshots {
            screenshots.update(cx, |screenshots, cx| {
                screenshots.set_dark(self.settings.dark, cx)
            });
        }
        let p = self.palette();
        let pointer_view = cx.entity().downgrade();
        div()
            .id("explorer")
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .min_w(px(if self.pane_mode{420.}else{940.}))
            .bg(rgb(p.bg))
            .text_color(rgb(p.text))
            .text_size(px(13.))
            .font_family(".AppleSystemUIFont")
            .track_focus(&self.focus)
            .capture_key_down(cx.listener(Self::tab_shortcut))
            .on_key_down(cx.listener(Self::key))
            .on_action(cx.listener(|this, _: &crate::Quit, window, cx| {
                this.perform(Action::Quit, window, cx)
            }))
            .on_action(cx.listener(|this, _: &crate::NewTab, window, cx| {
                this.perform(Action::NewTab, window, cx)
            }))
            .on_action(cx.listener(|this, _: &crate::NewFolderTab, window, cx| {
                this.perform(Action::FolderTab, window, cx)
            }))
            .on_action(cx.listener(|this, _: &crate::NewTerminalTab, window, cx| {
                this.perform(Action::TerminalTab, window, cx)
            }))
            .on_action(cx.listener(|this, _: &crate::NewWindow, window, cx| {
                this.perform(Action::NewWindow, window, cx)
            }))
            .on_action(cx.listener(|this, _: &crate::NewFolderWindow, window, cx| {
                this.perform(Action::FolderWindow, window, cx)
            }))
            .on_action(cx.listener(|this, _: &crate::NewTerminalWindow, window, cx| {
                this.perform(Action::TerminalWindow, window, cx)
            }))
            .on_action(cx.listener(|this, _: &crate::NewFolder, window, cx| {
                this.perform(Action::NewFolder, window, cx)
            }))
            .on_action(cx.listener(|this, _: &crate::CopyFiles, window, cx| {
                this.perform(Action::Copy, window, cx)
            }))
            .on_action(cx.listener(|this, _: &crate::PasteFiles, window, cx| {
                this.perform(Action::Paste, window, cx)
            }))
            .on_action(cx.listener(|this, _: &crate::UndoFiles, window, cx| {
                this.perform(Action::Undo, window, cx)
            }))
            .on_action(cx.listener(|this, _: &crate::ShowHelp, window, cx| {
                this.perform(Action::Help, window, cx)
            }))
            .on_action(cx.listener(|this, _: &crate::RefreshFiles, window, cx| {
                this.perform(Action::Refresh, window, cx)
            }))
            // Capture movement before GPUI's drag handler (its default slop is
            // only two pixels). This canvas paints nothing and adds no hitbox.
            .child(
                canvas(
                    |_, _, _| (),
                    move |_, _, window, _| {
                        let down_view = pointer_view.clone();
                        window.on_mouse_event(move |event: &MouseDownEvent, phase, _, cx| {
                            if phase == DispatchPhase::Capture {
                                let _ = down_view.update(cx, |this, cx| this.trace(&format!("root-down button={:?} count={} pos={:?} modifiers={:?} drag={}", event.button, event.click_count, event.position, event.modifiers, cx.has_active_drag())));
                            }
                        });
                        let motion_view = pointer_view.clone();
                        window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                            if phase == DispatchPhase::Capture
                                && event.pressed_button == Some(MouseButton::Left)
                            {
                                let resized=motion_view.update(cx,|this,cx|{if let Some((index,start,width))=this.resizing{let width=(width+f32::from(event.position.x-start)).clamp(64.,1000.);if index<4{this.columns[index]=width;}else{this.presentation.widths[index-4]=width as u16;}cx.notify();true}else{false}}).unwrap_or(false);
                                if resized{cx.stop_propagation();return;}
                                let suppress = motion_view
                                    .update(cx, |this, _| {
                                        this.clicks.suppress_drag_motion((
                                            f32::from(event.position.x),
                                            f32::from(event.position.y),
                                        ))
                                    })
                                    .unwrap_or(false);
                                if suppress {
                                    cx.stop_propagation();
                                }
                            }
                        });
                        window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                            if phase == DispatchPhase::Capture && event.button == MouseButton::Left
                            {
                                let _ = pointer_view.update(cx, |this, _| {this.clicks.release();if this.resizing.take().is_some(){this.save();}});
                            }
                        });
                    },
                )
                .absolute()
                .inset_0(),
            )
            .when(!self.workspace_child,|d|d.child(self.titlebar(cx)))
            .child(self.tabstrip(cx))
            .when_some(self.tab().terminal.clone(), |d, terminal| d.child(div().flex_1().min_h_0().min_w_0().overflow_hidden().child(terminal)))
            .when_some(self.tab().duplicates.clone(), |d, duplicates| {
                d.child(div().flex_1().min_h_0().child(duplicates))
            })
            .when_some(self.tab().storage.clone(), |d, storage| {
                d.child(div().flex_1().min_h_0().child(storage))
            })
            .when_some(self.tab().archive.clone(),|d,archive|d.child(div().flex_1().min_h_0().child(archive)))
            .when_some(self.tab().screenshots.clone(),|d,screenshots|d.child(div().flex_1().min_h_0().child(screenshots)))
            .when(!self.tab().is_tool(), |d| {
                d.child(self.navigation(cx))
                    .child(self.toolbar(cx))
                    .child(
                        div()
                            .flex()
                            .flex_1()
                            .min_h_0()
                            .w_full()
                            .min_w_0()
                            .overflow_hidden()
                            .when(!self.pane_mode, |d| d.child(self.sidebar(cx)))
                            .child(self.files(cx))
                            .when(self.settings.preview, |d| d.child(self.preview(cx))),
                    )
            })
            .when_some(self.tab().issue.clone(), |d, issue| {
                d.child(
                    div()
                        .px_4()
                        .py_2()
                        .text_size(px(11.))
                        .text_color(rgb(0xb47c38))
                        .bg(rgb(p.surface))
                        .child(issue),
                )
            })
            .when_some(self.notice.clone(), |d, (text, error)| {
                d.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_3()
                        .px_4()
                        .py_2()
                        .border_t_1()
                        .border_color(rgb(p.border))
                        .bg(rgb(p.surface))
                        .child(icon(
                            if error { "info" } else { "check" },
                            if error { 0xd76868 } else { 0x58af8c },
                            15.,
                        ))
                        .child(
                            div()
                                .id("notice-text")
                                .flex_1()
                                .max_h(px(90.))
                                .overflow_y_scroll()
                                .text_size(px(11.))
                                .text_color(rgb(if error { 0xd76868 } else { p.muted }))
                                .child(text),
                        )
                        .child(
                            div()
                                .id("dismiss-notice")
                                .cursor_pointer()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.notice = None;
                                    cx.notify();
                                }))
                                .child(icon("close", p.muted, 14.)),
                        ),
                )
            })
            .child(self.activity(cx))
            .when(!self.tab().is_tool(), |d| d.child(self.status()))
            .when_some(self.context_menu(window, cx), |d, menu| d.child(menu))
            .when_some(self.modal(cx), |d, modal| d.child(modal))
    }
}
fn fuzzy_subsequence(haystack: &str, needle: &str) -> bool {
    let mut chars = needle.chars().peekable();
    for c in haystack.chars() {
        if chars.peek() == Some(&c) {
            chars.next();
        }
        if chars.peek().is_none() {
            return true;
        }
    }
    chars.peek().is_none()
}
impl Drop for Explorer {
    fn drop(&mut self) {
        self.cancel_sizes();
        for tab in &self.tabs {
            tab.cancel.store(true, Ordering::Relaxed);
        }
        if let Some(mut r) = self.running.take() {
            r.cancel.store(true, Ordering::Relaxed);
            if let Some(worker) = r.worker.take() {
                // Never block Cocoa's main thread on filesystem or subprocess
                // I/O. Normal close/quit is guarded while work is active; an
                // unexpected release still requests cancellation and lets the
                // independently owned worker finish its private cleanup.
                if worker.is_finished() {
                    let _ = worker.join();
                }
            }
        }
        self.save();
    }
}
fn display_name(path: &Path) -> String {
    if path == trash::home_root() {
        "Trash".into()
    } else if path == session::home() {
        "Home".into()
    } else if path == Path::new("/") {
        "Macintosh HD".into()
    } else {
        path.file_name()
            .unwrap_or(path.as_os_str())
            .to_string_lossy()
            .into_owned()
    }
}
fn detail(label: &str, value: String, p: Palette) -> Div {
    div()
        .flex()
        .justify_between()
        .gap_4()
        .py_2()
        .border_b_1()
        .border_color(rgb(p.border))
        .text_size(px(11.))
        .child(
            div()
                .w(px(108.))
                .flex_shrink_0()
                .text_color(rgb(p.muted))
                .child(label.to_owned()),
        )
        .child(div().flex_1().min_w_0().child(value))
}

pub fn open_workspace(
    initial: Option<(PathBuf, bool)>,
    cx: &mut App,
) -> anyhow::Result<WindowHandle<Workspace>> {
    let bounds = Bounds::centered(None, size(px(1320.), px(840.)), cx);
    let handle = cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_min_size: Some(size(px(1020.), px(640.))),
            titlebar: Some(TitlebarOptions {
                title: Some("File Explorer".into()),
                appears_transparent: true,
                traffic_light_position: Some(point(px(18.), px(12.))),
            }),
            ..Default::default()
        },
        |window, cx| {
            cx.new(|cx| {
                if initial.is_none() {
                    Workspace::new(window, cx)
                } else {
                    Workspace::with_initial(initial, window, cx)
                }
            })
        },
    )?;
    native::set_main_window_count(cx.windows().len());
    cx.activate(true);
    Ok(handle)
}
struct TabMenu {
    source: Entity<Explorer>,
    id: Option<usize>,
    position: Point<Pixels>,
}
#[derive(Clone, Copy)]
enum TabCommand {
    Create(Action),
    Reorder(isize),
    OtherPane,
    NewWindow,
    Window(WindowHandle<Workspace>, bool),
    Close,
}
pub struct Workspace {
    closing: bool,
    ending_all: bool,
    left: Entity<Explorer>,
    right: Option<Entity<Explorer>>,
    split: bool,
    notice: Option<String>,
    tab_menu: Option<TabMenu>,
    tools_open: bool,
    tools_bounds: Option<Bounds<Pixels>>,
    tabs_open: bool,
    tabs_bounds: Option<Bounds<Pixels>>,
    tabs_scroll: ScrollHandle,
}
impl Workspace {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::with_initial(None, window, cx)
    }
    fn with_initial(
        initial: Option<(PathBuf, bool)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let weak = cx.weak_entity();
        window.on_window_should_close(cx, move |window, cx| {
            weak.update(cx, |workspace, cx| workspace.request_close(window, cx))
                .unwrap_or(true)
        });
        let left = cx.new(|cx| {
            let mut view =
                Explorer::with_path(initial.as_ref().map(|(p, _)| p.clone()), window, cx);
            view.workspace_child = true;
            if let Some((path, terminal)) = &initial {
                view.settings.split = false;
                if *terminal {
                    let folder = view.tab().id;
                    view.terminal_tab(path.clone(), window, cx);
                    if view.tabs.len() > 1 {
                        view.remove_tab(folder, window, cx);
                    }
                }
            }
            view
        });
        cx.observe(&left, |_, _, cx| cx.notify()).detach();
        let split = initial.is_none() && left.read(cx).settings.split;
        cx.subscribe_in(
            &left,
            window,
            |this, source, event: &ExplorerEvent, window, cx| {
                this.pane_event(source, event, window, cx)
            },
        )
        .detach();
        let mut workspace = Self {
            closing: false,
            ending_all: false,
            left,
            right: None,
            split: false,
            notice: None,
            tab_menu: None,
            tools_open: false,
            tools_bounds: None,
            tabs_open: false,
            tabs_bounds: None,
            tabs_scroll: ScrollHandle::new(),
        };
        if split {
            workspace.toggle(window, cx);
        }
        workspace
    }
    fn pane_event(
        &mut self,
        source: &Entity<Explorer>,
        event: &ExplorerEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            ExplorerEvent::CloseWindow => {
                if self.request_close(window, cx) {
                    window.remove_window();
                }
            }
            ExplorerEvent::TabMenu(id, position) => {
                self.tools_open = false;
                self.tabs_open = false;
                self.tab_menu = Some(TabMenu {
                    source: source.clone(),
                    id: *id,
                    position: *position,
                });
                cx.notify();
            }
            ExplorerEvent::Split => self.toggle(window, cx),
            ExplorerEvent::TabChanged => {
                self.tab_menu = None;
                self.tabs_open = false;
                self.tools_open = false;
                cx.notify();
            }
            ExplorerEvent::CancelClose => {
                self.closing = false;
                self.ending_all = false;
            }
            ExplorerEvent::EndAllTerminals => {
                self.ending_all = true;
                if self.request_close(window, cx) {
                    window.remove_window();
                }
            }
            ExplorerEvent::TerminalsChanged if self.closing => {
                if self.request_close(window, cx) {
                    window.remove_window();
                }
            }
            _ => {}
        }
    }
    fn review_terminal(
        &mut self,
        reason: crate::terminal_window::Pending,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self
            .left
            .update(cx, |p, cx| p.review_terminal(reason, window, cx))
        {
            return true;
        }
        if let Some(right) = self.right.clone() {
            let live = right
                .read(cx)
                .tabs
                .iter()
                .any(|t| t.terminal.as_ref().is_some_and(|t| t.read(cx).running()));
            if live {
                if !self.split {
                    self.toggle(window, cx);
                }
                return right.update(cx, |p, cx| p.review_terminal(reason, window, cx));
            }
        }
        false
    }
    fn terminal_sessions(&self, cx: &App) -> Vec<Entity<crate::terminal_window::TerminalWindow>> {
        std::iter::once(&self.left)
            .chain(self.right.iter())
            .flat_map(|pane| {
                pane.read(cx)
                    .tabs
                    .iter()
                    .filter_map(|t| t.terminal.clone())
                    .collect::<Vec<_>>()
            })
            .collect()
    }
    fn request_close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.allow_close(cx) {
            self.closing = false;
            self.ending_all = false;
            return false;
        }
        if self.ending_all {
            let terminals = self.terminal_sessions(cx);
            let mut waiting = false;
            for terminal in terminals {
                if terminal.read(cx).running() {
                    waiting = true;
                    terminal.update(cx, |t, cx| {
                        t.end_for(crate::terminal_window::Pending::HostClose, cx)
                    });
                }
            }
            self.closing = waiting;
            if !waiting {
                self.ending_all = false;
            }
            cx.notify();
            return !waiting;
        }
        if self.review_terminal(crate::terminal_window::Pending::HostClose, window, cx) {
            self.closing = true;
            false
        } else {
            self.closing = false;
            true
        }
    }
    fn allow_close(&mut self, cx: &mut Context<Self>) -> bool {
        let panes = std::iter::once(self.left.clone()).chain(self.right.iter().cloned());
        let mut allowed = true;
        for pane in panes {
            let busy = {
                let pane = pane.read(cx);
                pane.running.is_some() || !pane.queue.is_empty() || pane.tool_operations_busy(cx)
            };
            if busy {
                allowed = false;
                pane.update(cx, |pane, cx| {
                    pane.queue_visible = true;
                    pane.notice = Some((
                        "Finish or cancel transfers, and stop screenshots/archive operations before closing this window.".into(),
                        true,
                    ));
                    cx.notify();
                });
            }
        }
        allowed
    }
    fn toggle(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.split
            && self.right.as_ref().is_some_and(|right| {
                let right = right.read(cx);
                right.running.is_some() || !right.queue.is_empty() || right.tool_operations_busy(cx)
            })
        {
            self.notice =
                Some("Finish or cancel the other pane's transfers, screenshots, and archive operations before hiding it.".into());
            cx.notify();
            return;
        }
        self.split = !self.split;
        if self.split && self.right.is_none() {
            let right = cx.new(|cx| {
                let mut view = Explorer::new(window, cx);
                view.secondary = true;
                view.workspace_child = true;
                view.pane_mode = true;
                view.tabs = vec![Tab::new(1_000_000, session::home())];
                view.active = 0;
                view.next_tab = 1_000_001;
                view.load(0, false, cx);
                view
            });
            cx.subscribe_in(
                &right,
                window,
                |this, source, event: &ExplorerEvent, window, cx| {
                    this.pane_event(source, event, window, cx)
                },
            )
            .detach();
            cx.observe(&right, |_, _, cx| cx.notify()).detach();
            self.right = Some(right);
        }
        let peer = if self.split {
            self.right.as_ref().map(|right| right.downgrade())
        } else {
            None
        };
        self.left.update(cx, |left, cx| {
            left.pane_mode = self.split;
            left.other = peer;
            left.settings.split = self.split;
            left.save();
            cx.notify();
        });
        if let Some(right) = &self.right {
            right.update(cx, |right, cx| {
                right.other = if self.split {
                    Some(self.left.downgrade())
                } else {
                    None
                };
                cx.notify();
            });
        }
        cx.notify();
    }
    fn active(&self, window: &Window, cx: &App) -> Entity<Explorer> {
        if self.split {
            if let Some(right) = &self.right {
                if right.read(cx).focus.contains_focused(window, cx) {
                    return right.clone();
                }
            }
        }
        self.left.clone()
    }
}
impl Workspace {
    fn run_tool(&mut self, action: Action, window: &mut Window, cx: &mut Context<Self>) {
        self.tab_menu = None;
        self.tools_open = false;
        self.tabs_open = false;
        if action == Action::Split {
            self.toggle(window, cx);
        } else {
            let active = self.active(window, cx);
            active.update(cx, |view, cx| view.perform(action, window, cx));
        }
        cx.notify();
    }
    fn run_tab_command(
        &mut self,
        command: TabCommand,
        source: Entity<Explorer>,
        id: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.tab_menu = None;
        self.tabs_open = false;
        self.tools_open = false;
        if self.closing || self.ending_all {
            return;
        }
        if !self.split
            && self.right.as_ref() == Some(&source)
            && matches!(command, TabCommand::Create(_) | TabCommand::Close)
        {
            self.toggle(window, cx);
        }
        if let TabCommand::Create(action) = command {
            source.update(cx, |pane, cx| {
                if pane.modal.is_some() {
                    return;
                }
                if let Some(id) = id {
                    let Some(index) = pane.tabs.iter().position(|t| t.id == id) else {
                        return;
                    };
                    pane.switch_tab(index, window, cx);
                }
                pane.perform(action, window, cx);
            });
        } else if let Some(id) = id {
            match command {
                TabCommand::Reorder(direction) => source.update(cx, |pane, cx| {
                    if pane.can_move_tab(id, cx) {
                        pane.reorder_tab(id, direction, cx);
                    }
                }),
                TabCommand::Close => source.update(cx, |pane, cx| pane.close_tab(id, window, cx)),
                TabCommand::OtherPane => {
                    if !source.read(cx).can_move_tab(id, cx) {
                        return;
                    }
                    if !self.split {
                        self.toggle(window, cx);
                    }
                    let target = if source == self.left {
                        self.right.clone().unwrap()
                    } else {
                        self.left.clone()
                    };
                    if target.read(cx).tabs.len() >= 64 || target.read(cx).modal.is_some() {
                        self.notice = Some("The destination pane is busy or has 64 tabs.".into());
                    } else if let Some(tab) =
                        source.update(cx, |pane, cx| pane.detach_tab(id, window, cx))
                    {
                        target.update(cx, |pane, cx| pane.attach_tab(tab, window, cx));
                    }
                }
                TabCommand::NewWindow => {
                    if !source.read(cx).can_move_tab(id, cx) {
                        return;
                    }
                    match open_workspace(Some((session::home(), false)), cx) {
                        Ok(target) => self.move_to_window(source, id, target, true, window, cx),
                        Err(error) => self.notice = Some(format!("Could not open window: {error}")),
                    }
                }
                TabCommand::Window(target, right) => {
                    self.move_to_window_pane(source, id, target, right, false, window, cx)
                }
                _ => {}
            }
        }
        cx.notify();
    }
    fn move_to_window(
        &mut self,
        source: Entity<Explorer>,
        id: usize,
        target: WindowHandle<Workspace>,
        replace: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_to_window_pane(source, id, target, false, replace, window, cx);
    }
    fn move_to_window_pane(
        &mut self,
        source: Entity<Explorer>,
        id: usize,
        target: WindowHandle<Workspace>,
        right: bool,
        replace: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let result = target.update(cx, |workspace, destination_window, cx| {
            if workspace.closing || workspace.ending_all {
                return false;
            }
            let destination = if right {
                workspace.right.clone()
            } else {
                Some(workspace.left.clone())
            };
            let Some(destination) = destination else {
                return false;
            };
            if destination.read(cx).tabs.len() >= 64 || destination.read(cx).modal.is_some() {
                return false;
            }
            let Some(tab) = source.update(cx, |pane, cx| pane.detach_tab(id, window, cx)) else {
                return false;
            };
            if right && !workspace.split {
                workspace.toggle(destination_window, cx);
            }
            destination.update(cx, |pane, cx| {
                let placeholder = replace.then(|| pane.tab().id);
                pane.attach_tab(tab, destination_window, cx);
                if let Some(id) = placeholder {
                    pane.remove_tab(id, destination_window, cx);
                }
            });
            workspace.tabs_open = false;
            workspace.tools_open = false;
            workspace.tab_menu = None;
            destination_window.activate_window();
            cx.notify();
            true
        });
        if !matches!(result, Ok(true)) {
            self.notice = Some("Could not move the tab. The destination may have closed, be busy, or have 64 tabs.".into());
        }
    }
    fn tab_actions_menu(&self, window: &Window, cx: &Context<Self>) -> Option<AnyElement> {
        let menu = self.tab_menu.as_ref()?;
        let p = self.left.read(cx).palette();
        let source = &menu.source;
        let id = menu.id;
        let pane = source.read(cx);
        let movable =
            !self.closing && !self.ending_all && id.is_some_and(|id| pane.can_move_tab(id, cx));
        let mut items: Vec<(String, &'static str, bool, &'static str, TabCommand)> = vec![
            (
                "New folder tab".into(),
                "folder",
                true,
                "create-folder-tab",
                TabCommand::Create(Action::FolderTab),
            ),
            (
                "New terminal tab".into(),
                "terminal",
                true,
                "create-terminal-tab",
                TabCommand::Create(Action::TerminalTab),
            ),
            (
                "New folder window".into(),
                "folder",
                true,
                "create-folder-window",
                TabCommand::Create(Action::FolderWindow),
            ),
            (
                "New terminal window".into(),
                "terminal",
                true,
                "create-terminal-window",
                TabCommand::Create(Action::TerminalWindow),
            ),
        ];
        if let Some(id) = id {
            let index = pane.tabs.iter().position(|t| t.id == id)?;
            items.extend([
                (
                    "Move tab left".into(),
                    "back",
                    movable && index > 0,
                    "tab-move-left",
                    TabCommand::Reorder(-1),
                ),
                (
                    "Move tab right".into(),
                    "forward",
                    movable && index + 1 < pane.tabs.len(),
                    "tab-move-right",
                    TabCommand::Reorder(1),
                ),
                (
                    "Move to other pane".into(),
                    "preview",
                    movable,
                    "tab-move-pane",
                    TabCommand::OtherPane,
                ),
                (
                    "Move to new window".into(),
                    "folder",
                    movable,
                    "tab-move-new-window",
                    TabCommand::NewWindow,
                ),
            ]);
            let mut number = 0;
            for handle in cx.windows() {
                if handle == window.window_handle() {
                    continue;
                }
                let Some(target) = handle.downcast::<Workspace>() else {
                    continue;
                };
                let Ok(workspace) = target.read(cx) else {
                    continue;
                };
                number += 1;
                for (right, target_pane) in std::iter::once((false, &workspace.left))
                    .chain(workspace.right.iter().map(|p| (true, p)))
                {
                    let view = target_pane.read(cx);
                    let label = format!(
                        "Move to window {number}{} · {}",
                        if workspace.right.is_some() {
                            if right { " (right)" } else { " (left)" }
                        } else {
                            ""
                        },
                        view.tab().title(cx)
                    );
                    items.push((
                        label,
                        "folder",
                        movable
                            && !workspace.closing
                            && !workspace.ending_all
                            && view.tabs.len() < 64
                            && view.modal.is_none(),
                        "tab-move-window",
                        TabCommand::Window(target, right),
                    ));
                }
            }
            items.push((
                "Close tab".into(),
                "close",
                true,
                "tab-menu-close",
                TabCommand::Close,
            ));
        }
        let width = px(360.).min(window.viewport_size().width - px(16.));
        let max_height = px(480.).min(window.viewport_size().height - px(16.));
        let position = point(
            menu.position
                .x
                .min(window.viewport_size().width - width - px(8.))
                .max(px(8.)),
            menu.position
                .y
                .min((window.viewport_size().height - max_height - px(8.)).max(px(8.))),
        );
        Some(
            div()
                .id("tab-actions-menu")
                .debug_selector(|| "tab-actions-menu".into())
                .absolute()
                .left(position.x)
                .top(position.y)
                .w(width)
                .max_h(max_height)
                .overflow_y_scroll()
                .py_1()
                .rounded_lg()
                .bg(rgb(p.bg))
                .border_1()
                .border_color(rgb(p.border))
                .shadow_lg()
                .occlude()
                .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                    this.tab_menu = None;
                    cx.notify();
                }))
                .children(items.into_iter().enumerate().map(
                    |(index, (label, glyph, enabled, selector, command))| {
                        let source = source.clone();
                        div()
                            .id(("tab-command", index))
                            .debug_selector(move || selector.into())
                            .flex()
                            .items_center()
                            .gap_2()
                            .h(px(32.))
                            .mx_1()
                            .px_3()
                            .rounded_md()
                            .text_size(px(12.))
                            .child(icon(glyph, p.muted, 15.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_ellipsis()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .child(label),
                            )
                            .when(!enabled, |d| d.opacity(0.35))
                            .when(enabled, |d| {
                                d.cursor_pointer()
                                    .hover(move |s| s.bg(rgb(p.hover)))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.run_tab_command(
                                            command,
                                            source.clone(),
                                            id,
                                            window,
                                            cx,
                                        );
                                    }))
                            })
                    },
                ))
                .into_any_element(),
        )
    }
    fn tabs_menu(&self, window: &Window, cx: &Context<Self>) -> Option<AnyElement> {
        if !self.tabs_open {
            return None;
        }
        let p = self.left.read(cx).palette();
        let mut rows = Vec::new();
        let mut panes = vec![(false, self.left.clone())];
        if let Some(right) = &self.right {
            panes.push((true, right.clone()));
        }
        for (right, pane) in panes {
            let view = pane.read(cx);
            if self.right.is_some() {
                rows.push(
                    div()
                        .px_3()
                        .py_1()
                        .text_size(px(11.))
                        .text_color(rgb(p.muted))
                        .child(if right {
                            if self.split {
                                "Right pane"
                            } else {
                                "Right pane (hidden)"
                            }
                        } else {
                            "Left pane"
                        })
                        .into_any_element(),
                );
            }
            for (index, tab) in view.tabs.iter().enumerate() {
                let id = tab.id;
                let target = pane.clone();
                let context_target = pane.clone();
                let selected = index == view.active;
                rows.push(
                    div()
                        .id((
                            if right {
                                "workspace-tab-right"
                            } else {
                                "workspace-tab-left"
                            },
                            id,
                        ))
                        .debug_selector(move || {
                            format!(
                                "workspace-tab-{}-{id}",
                                if right { "right" } else { "left" }
                            )
                        })
                        .flex()
                        .items_center()
                        .gap_2()
                        .mx_1()
                        .px_2()
                        .py_2()
                        .rounded_md()
                        .cursor_pointer()
                        .bg(rgb(if selected { p.selected } else { p.bg }))
                        .hover(move |style| style.bg(rgb(p.hover)))
                        .child(item_icon(
                            tab.glyph(),
                            if tab.glyph() == "folder" {
                                0xf4c249
                            } else {
                                p.text
                            },
                            17.,
                        ))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .child(
                                    div()
                                        .text_size(px(12.))
                                        .text_ellipsis()
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .child(format!("{}. {}", index + 1, tab.title(cx))),
                                )
                                .child(
                                    div()
                                        .text_size(px(10.))
                                        .text_color(rgb(p.muted))
                                        .text_ellipsis()
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .child(tab.path.to_string_lossy().into_owned()),
                                ),
                        )
                        .when(selected, |d| d.child(icon("check", p.accent, 14.)))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.tabs_open = false;
                            if right && !this.split {
                                this.toggle(window, cx);
                            }
                            target.update(cx, |view, cx| {
                                if view.modal.is_none() {
                                    if let Some(index) =
                                        view.tabs.iter().position(|tab| tab.id == id)
                                    {
                                        view.switch_tab(index, window, cx);
                                    }
                                }
                            });
                            cx.notify();
                        }))
                        .on_mouse_down(
                            MouseButton::Right,
                            cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                                this.tabs_open = false;
                                this.tab_menu = Some(TabMenu {
                                    source: context_target.clone(),
                                    id: Some(id),
                                    position: event.position,
                                });
                                cx.stop_propagation();
                                cx.notify();
                            }),
                        )
                        .into_any_element(),
                );
            }
        }
        Some(
            div()
                .id("workspace-tabs-menu")
                .debug_selector(|| "workspace-tabs-menu".into())
                .absolute()
                .top(px(36.))
                .right(px(10.))
                .w(px(380.).min(window.viewport_size().width - px(20.)))
                .max_h(px(480.).min((window.viewport_size().height - px(48.)).max(px(80.))))
                .overflow_y_scroll()
                .track_scroll(&self.tabs_scroll)
                .py_1()
                .rounded_lg()
                .bg(rgb(p.bg))
                .text_color(rgb(p.text))
                .border_1()
                .border_color(rgb(p.border))
                .shadow_lg()
                .occlude()
                .on_mouse_down_out(cx.listener(|this, event: &MouseDownEvent, _, cx| {
                    if this
                        .tabs_bounds
                        .is_none_or(|bounds| !bounds.contains(&event.position))
                    {
                        this.tabs_open = false;
                        cx.notify();
                    }
                }))
                .children(rows)
                .into_any_element(),
        )
    }
    fn tools_menu(&self, window: &Window, cx: &Context<Self>) -> Option<AnyElement> {
        if !self.tools_open {
            return None;
        }
        let active = self.active(window, cx);
        let view = active.read(cx);
        let p = view.palette();
        let selected = !view.tab().selected.is_empty();
        let normal = !view.in_trash() && !view.tab().is_tool();
        let items = [
            (
                Action::Screenshots,
                "Screenshots…",
                "camera",
                true,
                "tools-screenshots",
            ),
            (
                Action::CommandPalette,
                "Command palette…",
                "search",
                true,
                "command-palette",
            ),
            (
                Action::Split,
                if self.split {
                    "Single pane"
                } else {
                    "Dual panes"
                },
                "preview",
                true,
                "workspace-split",
            ),
            (
                Action::StorageAnalyzer,
                "Find large folders…",
                "drive",
                normal,
                "find-large-folders",
            ),
            (
                Action::Compare,
                "Compare folders…",
                "folder",
                normal,
                "compare-folders",
            ),
            (
                Action::Duplicates,
                "Find duplicates…",
                "search",
                normal,
                "find-duplicates",
            ),
            (
                Action::CopyOther,
                "Copy to other pane",
                "copy",
                self.split && selected && normal,
                "copy-other",
            ),
            (
                Action::MoveOther,
                "Move to other pane",
                "cut",
                self.split && selected && normal,
                "move-other",
            ),
            (
                Action::BatchRename,
                "Batch rename…",
                "rename",
                selected && normal,
                "tools-batch-rename",
            ),
            (
                Action::SearchHelp,
                "Search filters…",
                "search",
                true,
                "tools-search",
            ),
            (Action::Queue, "Transfer queue", "copy", true, "tools-queue"),
        ];
        Some(
            div()
                .id("workspace-tools-menu")
                .debug_selector(|| "workspace-tools-menu".into())
                .absolute()
                .top(px(36.))
                .right(px(10.))
                .w(px(250.))
                .py_1()
                .rounded_lg()
                .bg(rgb(p.bg))
                .border_1()
                .border_color(rgb(p.border))
                .shadow_lg()
                .occlude()
                .on_mouse_down_out(cx.listener(|this, event: &MouseDownEvent, _, cx| {
                    if this
                        .tools_bounds
                        .is_none_or(|bounds| !bounds.contains(&event.position))
                    {
                        this.tools_open = false;
                        cx.notify();
                    }
                }))
                .children(
                    items
                        .into_iter()
                        .map(|(action, label, glyph, enabled, selector)| {
                            div()
                                .id(("tool-item", action as usize))
                                .debug_selector(move || selector.into())
                                .flex()
                                .items_center()
                                .gap_3()
                                .h(px(32.))
                                .mx_1()
                                .px_3()
                                .rounded_md()
                                .text_size(px(12.))
                                .text_color(rgb(p.text))
                                .child(icon(glyph, p.muted, 15.))
                                .child(label)
                                .when(!enabled, |d| d.opacity(0.35).cursor_default())
                                .when(enabled, |d| {
                                    d.cursor_pointer()
                                        .hover(move |style| style.bg(rgb(p.hover)))
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.run_tool(action, window, cx)
                                        }))
                                })
                        }),
                )
                .into_any_element(),
        )
    }
}
impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let active = self.active(window, cx);
        let p = active.read(cx).palette();
        let dark = active.read(cx).settings.dark;
        let painter = cx.entity();
        let tabs_painter = painter.clone();
        let tab_count = self.left.read(cx).tabs.len()
            + self.right.as_ref().map_or(0, |r| r.read(cx).tabs.len());
        div()
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .bg(rgb(p.bg))
            .text_color(rgb(p.text))
            .font_family(".AppleSystemUIFont")
            .capture_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if (this.tools_open || this.tabs_open || this.tab_menu.is_some())
                    && event.keystroke.key == "escape"
                {
                    this.tools_open = false;
                    this.tabs_open = false;
                    this.tab_menu = None;
                    cx.stop_propagation();
                    cx.notify();
                }
            }))
            .child(
                div()
                    .debug_selector(|| "workspace-header".into())
                    .flex()
                    .items_center()
                    .h(px(36.))
                    .flex_shrink_0()
                    .bg(rgb(p.surface))
                    .child(div().w(px(84.)).flex_shrink_0())
                    .child(item_icon("folder", 0xf4c249, 17.))
                    .child(
                        div()
                            .ml_2()
                            .text_size(px(12.))
                            .child(format!("File Explorer · {}", env!("CARGO_PKG_VERSION"))),
                    )
                    .child(
                        div()
                            .flex_1()
                            .h_full()
                            .on_mouse_down(MouseButton::Left, |_, window, _| {
                                window.start_window_move()
                            }),
                    )
                    .child(
                        div()
                            .id("workspace-tools")
                            .debug_selector(|| "workspace-tools".into())
                            .relative()
                            .flex()
                            .items_center()
                            .gap_2()
                            .px_3()
                            .h(px(32.))
                            .rounded_md()
                            .cursor_pointer()
                            .text_size(px(12.))
                            .hover(move |style| style.bg(rgb(p.hover)))
                            .child(icon("more", p.text, 17.))
                            .child("Tools")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.tab_menu = None;
                                this.tools_open = !this.tools_open;
                                this.tabs_open = false;
                                cx.notify();
                            }))
                            .child(
                                canvas(
                                    |bounds, _, _| bounds,
                                    move |_, bounds, _, cx| {
                                        painter
                                            .update(cx, |this, _| this.tools_bounds = Some(bounds))
                                    },
                                )
                                .absolute()
                                .inset_0(),
                            ),
                    )
                    .child(
                        div()
                            .id("workspace-tabs")
                            .debug_selector(|| "workspace-tabs".into())
                            .relative()
                            .flex()
                            .items_center()
                            .gap_2()
                            .px_3()
                            .h(px(32.))
                            .rounded_md()
                            .cursor_pointer()
                            .text_size(px(12.))
                            .hover(move |style| style.bg(rgb(p.hover)))
                            .child(icon("list", p.text, 17.))
                            .child(format!("Tabs ({tab_count})"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.tab_menu = None;
                                this.tabs_open = !this.tabs_open;
                                this.tools_open = false;
                                cx.notify();
                            }))
                            .child(
                                canvas(
                                    |bounds, _, _| bounds,
                                    move |_, bounds, _, cx| {
                                        tabs_painter
                                            .update(cx, |this, _| this.tabs_bounds = Some(bounds))
                                    },
                                )
                                .absolute()
                                .inset_0(),
                            ),
                    )
                    .child(
                        div()
                            .id("workspace-theme")
                            .debug_selector(|| "workspace-theme".into())
                            .flex()
                            .items_center()
                            .justify_center()
                            .px_3()
                            .h(px(32.))
                            .rounded_md()
                            .cursor_pointer()
                            .hover(move |style| style.bg(rgb(p.hover)))
                            .child(icon("sun", if dark { p.accent } else { p.text }, 17.))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.tools_open = false;
                                this.tabs_open = false;
                                this.left.update(cx, |view, cx| {
                                    view.settings.dark = !dark;
                                    view.save();
                                    cx.notify();
                                });
                                if let Some(right) = &this.right {
                                    right.update(cx, |view, cx| {
                                        view.settings.dark = !dark;
                                        cx.notify();
                                    });
                                }
                                cx.notify();
                            })),
                    )
                    .child(
                        div()
                            .id("workspace-help")
                            .cursor_pointer()
                            .px_3()
                            .h(px(32.))
                            .flex()
                            .items_center()
                            .child(icon("help", p.text, 17.))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.run_tool(Action::Help, window, cx)
                            })),
                    )
                    .child(div().w(px(10.))),
            )
            .when_some(self.notice.clone(), |d, notice| {
                d.child(div().px_4().py_1().text_size(px(12.)).child(notice))
            })
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .child(div().flex_1().min_w_0().child(self.left.clone()))
                    .when(self.split, |d| {
                        d.child(div().w(px(2.)).h_full().bg(rgb(p.border)))
                            .when_some(self.right.clone(), |d, right| {
                                d.child(div().flex_1().min_w_0().child(right))
                            })
                    }),
            )
            .when_some(self.tools_menu(window, cx), |d, menu| d.child(menu))
            .when_some(self.tabs_menu(window, cx), |d, menu| d.child(menu))
            .when_some(self.tab_actions_menu(window, cx), |d, menu| d.child(menu))
    }
}

pub fn quit_blocker(cx: &mut App) -> Option<AnyWindowHandle> {
    for handle in cx.windows() {
        let mut panes = Vec::new();
        if let Some(workspace) = handle.downcast::<Workspace>() {
            if let Ok(workspace) = workspace.read(cx) {
                panes.push(workspace.left.clone());
                if let Some(right) = &workspace.right {
                    panes.push(right.clone());
                }
            }
        }
        if let Some(explorer) = handle.downcast::<Explorer>() {
            if let Ok(root) = explorer.update(cx, |_, _, cx| cx.entity()) {
                panes.push(root);
            }
        }
        let busy: Vec<_> = panes
            .into_iter()
            .filter(|pane| {
                let view = pane.read(cx);
                view.running.is_some() || !view.queue.is_empty() || view.tool_operations_busy(cx)
            })
            .collect();
        if !busy.is_empty() {
            for pane in busy {
                pane.update(cx, |pane, cx| {
                    pane.notice = Some((
                        "Finish or cancel transfers, and stop screenshots/archive operations before quitting."
                            .into(),
                        true,
                    ));
                    pane.queue_visible = true;
                    cx.notify();
                });
            }
            return Some(handle);
        }
    }
    None
}

// Terminal tabs belong to Explorer panes, so quit review must inspect their host windows.
pub fn review_terminal_quit(cx: &mut App) -> Option<AnyWindowHandle> {
    for host in cx.windows() {
        let found = if let Some(w) = host.downcast::<Workspace>() {
            w.update(cx, |w, window, cx| {
                w.closing = false;
                w.ending_all = false;
                w.review_terminal(crate::terminal_window::Pending::Quit, window, cx)
            })
            .unwrap_or(false)
        } else if let Some(w) = host.downcast::<Explorer>() {
            w.update(cx, |w, window, cx| {
                w.review_terminal(crate::terminal_window::Pending::Quit, window, cx)
            })
            .unwrap_or(false)
        } else {
            false
        };
        if found {
            return Some(host);
        }
    }
    None
}
pub fn clear_terminal_quit_prompts(cx: &mut App) {
    for host in cx.windows() {
        let mut panes = Vec::new();
        if let Some(w) = host.downcast::<Workspace>() {
            let _ = w.update(cx, |w, _, _| {
                w.closing = false;
                w.ending_all = false;
                panes.push(w.left.clone());
                panes.extend(w.right.iter().cloned());
            });
        } else if let Some(w) = host.downcast::<Explorer>() {
            let _ = w.update(cx, |_, _, cx| panes.push(cx.entity()));
        }
        for pane in panes {
            let terminals: Vec<_> = pane
                .read(cx)
                .tabs
                .iter()
                .filter_map(|t| t.terminal.clone())
                .collect();
            for terminal in terminals {
                terminal.update(cx, |t, cx| t.clear_quit(cx));
            }
        }
    }
}

// Application-quit bulk approval is reviewed outside window/event-handler borrows.
pub fn end_all_terminal_quit(cx: &mut App) -> Option<AnyWindowHandle> {
    let mut first = None;
    for host in cx.windows() {
        let mut terminals = Vec::new();
        if let Some(window) = host.downcast::<Workspace>() {
            let _ = window.update(cx, |w, _, cx| {
                w.closing = false;
                w.ending_all = false;
                terminals = w.terminal_sessions(cx);
            });
        } else if let Some(window) = host.downcast::<Explorer>() {
            let _ = window.update(cx, |w, _, _| {
                terminals = w.tabs.iter().filter_map(|t| t.terminal.clone()).collect()
            });
        }
        for terminal in terminals {
            if terminal.read(cx).running() {
                first.get_or_insert(host);
                terminal.update(cx, |t, cx| {
                    t.end_for(crate::terminal_window::Pending::Quit, cx)
                });
            }
        }
    }
    first
}
