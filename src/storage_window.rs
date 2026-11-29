use crate::{
    icons::item_icon,
    input::{Input, InputEvent},
};
use explorer::storage::{self, FolderItem, MAX_CHILD_DEPTH, Options, Progress, Report};
use gpui::{prelude::*, *};
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

enum Event {
    Progress(Progress),
    Done(std::io::Result<Report>),
}

pub(crate) enum StorageEvent {
    OpenFolder(PathBuf),
}
impl EventEmitter<StorageEvent> for StorageAnalyzer {}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SortBy {
    Largest,
    Depth,
    Name,
}

#[derive(Clone, Copy)]
struct Colors {
    bg: u32,
    surface: u32,
    text: u32,
    muted: u32,
    border: u32,
    selected: u32,
    hover: u32,
    button: u32,
    accent: u32,
}
impl Colors {
    fn new(dark: bool) -> Self {
        if dark {
            Self {
                bg: 0x191919,
                surface: 0x202020,
                text: 0xf1f1f1,
                muted: 0xb0b0b0,
                border: 0x363636,
                selected: 0x29415e,
                hover: 0x303a48,
                button: 0x303030,
                accent: 0x60cdff,
            }
        } else {
            Self {
                bg: 0xffffff,
                surface: 0xf4f6fa,
                text: 0x253047,
                muted: 0x657185,
                border: 0xe1e6ee,
                selected: 0xdcecff,
                hover: 0xeaf1fb,
                button: 0xe8ecf2,
                accent: 0x0078d4,
            }
        }
    }
}

pub(crate) struct StorageAnalyzer {
    dark: bool,
    root: PathBuf,
    options: Options,
    report: Report,
    visible: Vec<usize>,
    selected: Option<usize>,
    sort: SortBy,
    show_issues: bool,
    filter: Entity<Input>,
    scroll: UniformListScrollHandle,
    cancel: Arc<AtomicBool>,
    rx: Option<mpsc::Receiver<Event>>,
    stopping: bool,
    notice: String,
    focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl StorageAnalyzer {
    pub(crate) fn rebind(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self._subscriptions = vec![Self::subscribe_filter(&self.filter, window, cx)];
    }
    fn subscribe_filter(
        filter: &Entity<Input>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Subscription {
        cx.subscribe_in(filter, window, |this, _, event, window, cx| match event {
            InputEvent::Changed => this.apply_filter(cx),
            InputEvent::Cancel => {
                this.filter.update(cx, |input, cx| input.set("", cx));
                this.apply_filter(cx);
                this.focus.focus(window);
            }
            InputEvent::Submit => this.focus.focus(window),
        })
    }

    pub(crate) fn new(root: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let filter = cx.new(|cx| Input::new("Filter folders by name or relative path…", cx));
        let subscription = Self::subscribe_filter(&filter, window, cx);
        let mut view = Self {
            dark: false,
            root,
            options: Options::default(),
            report: Report::default(),
            visible: vec![],
            selected: None,
            sort: SortBy::Largest,
            show_issues: false,
            filter,
            scroll: UniformListScrollHandle::new(),
            cancel: Arc::new(AtomicBool::new(false)),
            rx: None,
            stopping: false,
            notice: "Ready to scan subfolders up to 10 levels deep.".into(),
            focus: cx.focus_handle(),
            _subscriptions: vec![subscription],
        };
        view.focus.focus(window);
        view.scan(cx);
        cx.spawn(async move |this, cx| {
            loop {
                Timer::after(Duration::from_millis(100)).await;
                if this.update(cx, |this, cx| this.poll(cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        view
    }

    pub(crate) fn set_dark(&mut self, dark: bool, cx: &mut Context<Self>) {
        if self.dark != dark {
            self.dark = dark;
            cx.notify();
        }
    }

    fn scan(&mut self, cx: &mut Context<Self>) {
        if self.rx.is_some() {
            return;
        }
        self.cancel = Arc::new(AtomicBool::new(false));
        self.stopping = false;
        let cancel = self.cancel.clone();
        let root = self.root.clone();
        let options = self.options;
        let (tx, rx) = mpsc::channel();
        self.rx = Some(rx);
        self.notice = format!(
            "Scanning subfolders up to {} level{} deep… Press Esc or Stop for partial results.",
            options.max_depth,
            if options.max_depth == 1 { "" } else { "s" }
        );
        std::thread::spawn(move || {
            let mut last = Instant::now();
            let result = storage::scan(&root, options, &cancel, |progress| {
                if last.elapsed() >= Duration::from_millis(100) {
                    let _ = tx.send(Event::Progress(progress));
                    last = Instant::now();
                }
            });
            let _ = tx.send(Event::Done(result));
        });
        cx.notify();
    }

    fn stop(&mut self, cx: &mut Context<Self>) {
        if self.rx.is_some() && !self.stopping {
            self.cancel.store(true, Ordering::Relaxed);
            self.stopping = true;
            self.notice = "Stopping… aggregating folder sizes found so far.".into();
            cx.notify();
        }
    }

    fn apply_filter(&mut self, cx: &mut Context<Self>) {
        let query = self.filter.read(cx).value().to_lowercase();
        self.visible = self
            .report
            .folders
            .iter()
            .enumerate()
            .filter(|(_, folder)| {
                folder.depth <= self.options.max_depth
                    && folder.bytes >= self.options.min_bytes
                    && (query.is_empty()
                        || folder.name.to_lowercase().contains(&query)
                        || folder.relative.to_lowercase().contains(&query))
            })
            .map(|(index, _)| index)
            .collect();
        let folders = &self.report.folders;
        let sort = self.sort;
        self.visible.sort_by(|&a, &b| {
            let (fa, fb) = (&folders[a], &folders[b]);
            match sort {
                SortBy::Largest => fb
                    .bytes
                    .cmp(&fa.bytes)
                    .then_with(|| fa.depth.cmp(&fb.depth))
                    .then_with(|| fa.relative.cmp(&fb.relative)),
                SortBy::Depth => fa
                    .depth
                    .cmp(&fb.depth)
                    .then_with(|| fb.bytes.cmp(&fa.bytes))
                    .then_with(|| fa.relative.cmp(&fb.relative)),
                SortBy::Name => fa
                    .name
                    .to_lowercase()
                    .cmp(&fb.name.to_lowercase())
                    .then_with(|| fb.bytes.cmp(&fa.bytes)),
            }
        });
        if self
            .selected
            .is_none_or(|selected| !self.visible.contains(&selected))
        {
            self.selected = self.visible.first().copied();
        }
        self.scroll = UniformListScrollHandle::new();
        cx.notify();
    }

    fn apply_report(&mut self, report: Report, cx: &mut Context<Self>) {
        self.notice = format!(
            "{}Root total: {} ({} files, {} subfolders) · {} matching folders up to L{} · {} entries scanned · {} skipped{}",
            if report.stopped {
                "Stopped · PARTIAL · "
            } else {
                ""
            },
            explorer::fs::human_size(report.root_bytes),
            report.root_files,
            report.root_folders,
            report.folders.len(),
            self.options.max_depth,
            report.scanned,
            report.skipped,
            if report.truncated {
                " · PARTIAL: 100,000-entry limit reached"
            } else {
                ""
            }
        );
        self.report = report;
        self.selected = None;
        self.apply_filter(cx);
    }

    fn poll(&mut self, cx: &mut Context<Self>) {
        let mut events = vec![];
        let mut disconnected = false;
        if let Some(rx) = &self.rx {
            loop {
                match rx.try_recv() {
                    Ok(event) => events.push(event),
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        disconnected = true;
                        break;
                    }
                }
            }
        }
        for event in events {
            match event {
                Event::Progress(p) if !self.stopping => {
                    self.notice = format!(
                        "Scanning · {} entries · {} subfolders · {} measured",
                        p.visited,
                        p.folders,
                        explorer::fs::human_size(p.bytes)
                    );
                }
                Event::Progress(_) => {}
                Event::Done(result) => {
                    self.rx = None;
                    match result {
                        Ok(mut report) => {
                            report.stopped |= self.stopping || self.cancel.load(Ordering::Relaxed);
                            self.apply_report(report, cx);
                        }
                        Err(error) => {
                            self.notice = error.to_string();
                        }
                    }
                    self.stopping = false;
                }
            }
            cx.notify();
        }
        if disconnected && self.rx.is_some() {
            self.rx = None;
            self.stopping = false;
            self.notice = "Stopped.".into();
            cx.notify();
        }
    }

    fn choose(&mut self, cx: &mut Context<Self>) {
        if self.rx.is_some() {
            return;
        }
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Analyze this folder".into()),
        });
        cx.spawn(async move |this, cx| match picker.await {
            Ok(Ok(Some(paths))) => {
                if let Some(root) = paths.into_iter().next() {
                    let _ = this.update(cx, |this, cx| {
                        this.root = root;
                        this.scan(cx);
                    });
                }
            }
            Ok(Err(error)) => {
                let _ = this.update(cx, |this, cx| {
                    this.notice = error.to_string();
                    cx.notify();
                });
            }
            _ => {}
        })
        .detach();
    }

    fn selected_item(&self) -> Option<&FolderItem> {
        self.report.folders.get(self.selected?)
    }

    fn button(&self, id: &'static str, label: &str, active: bool, enabled: bool) -> Stateful<Div> {
        let p = Colors::new(self.dark);
        div()
            .id(id)
            .debug_selector(move || id.into())
            .px_3()
            .py_1()
            .rounded_md()
            .bg(rgb(if active { p.selected } else { p.button }))
            .child(label.to_owned())
            .when(enabled, |d| {
                d.cursor_pointer().hover(move |s| s.bg(rgb(p.hover)))
            })
            .when(!enabled, |d| d.opacity(0.4).cursor_default())
    }

    fn controls(&self, cx: &mut Context<Self>) -> Div {
        let p = Colors::new(self.dark);
        let idle = self.rx.is_none();
        div()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .flex_shrink_0()
            .bg(rgb(p.surface))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .text_ellipsis()
                            .child(format!("Folder: {}", self.root.display())),
                    )
                    .child(
                        self.button("storage-choose", "Choose folder…", false, idle)
                            .on_click(cx.listener(|this, _, _, cx| this.choose(cx))),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .flex_wrap()
                    .child("Max child depth (1–10):")
                    .child(
                        self.button(
                            "storage-depth-dec",
                            "−",
                            false,
                            idle && self.options.max_depth > 1,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            if this.options.max_depth > 1 {
                                this.options.max_depth -= 1;
                                this.apply_filter(cx);
                            }
                        })),
                    )
                    .child(
                        div()
                            .px_2()
                            .py_1()
                            .rounded_md()
                            .bg(rgb(p.bg))
                            .border_1()
                            .border_color(rgb(p.border))
                            .child(format!(
                                "{} level{}",
                                self.options.max_depth,
                                if self.options.max_depth == 1 { "" } else { "s" }
                            )),
                    )
                    .child(
                        self.button(
                            "storage-depth-inc",
                            "+",
                            false,
                            idle && self.options.max_depth < MAX_CHILD_DEPTH,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            if this.options.max_depth < MAX_CHILD_DEPTH {
                                this.options.max_depth += 1;
                                this.apply_filter(cx);
                            }
                        })),
                    )
                    .children(
                        [
                            (1usize, "1 level", "storage-depth-1"),
                            (3, "3 levels", "storage-depth-3"),
                            (5, "5 levels", "storage-depth-5"),
                            (10, "10 levels", "storage-depth-10"),
                        ]
                        .into_iter()
                        .map(|(depth, label, id)| {
                            self.button(id, label, self.options.max_depth == depth, idle)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.options.max_depth = depth;
                                    this.apply_filter(cx);
                                }))
                        }),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .flex_wrap()
                    .child("Minimum size:")
                    .children(
                        [
                            (0u64, "All sizes", "storage-min-all"),
                            (1024 * 1024, "≥ 1 MB", "storage-min-1m"),
                            (10 * 1024 * 1024, "≥ 10 MB", "storage-min-10m"),
                            (100 * 1024 * 1024, "≥ 100 MB", "storage-min-100m"),
                            (1024 * 1024 * 1024, "≥ 1 GB", "storage-min-1g"),
                        ]
                        .into_iter()
                        .map(|(min_bytes, label, id)| {
                            self.button(id, label, self.options.min_bytes == min_bytes, idle)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.options.min_bytes = min_bytes;
                                    this.apply_filter(cx);
                                }))
                        }),
                    )
                    .child(div().flex_1())
                    .child(
                        self.button(
                            "storage-scan",
                            if idle { "Rescan" } else { "Scanning…" },
                            true,
                            idle,
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.scan(cx))),
                    )
                    .child(
                        self.button(
                            "storage-stop",
                            if self.stopping {
                                "Stopping…"
                            } else {
                                "Stop (Esc)"
                            },
                            false,
                            !idle && !self.stopping,
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.stop(cx))),
                    ),
            )
    }

    fn folder_row(&self, row: usize, cx: &mut Context<Self>) -> Stateful<Div> {
        let p = Colors::new(self.dark);
        let index = self.visible[row];
        let item = &self.report.folders[index];
        let selected = self.selected == Some(index);
        let root_bytes = self.report.root_bytes.max(1);
        let ratio = (item.bytes as f32 / root_bytes as f32).clamp(0., 1.);
        let percent = ratio * 100.;
        div()
            .id(("storage-folder", index))
            .debug_selector(move || format!("storage-folder-{index}"))
            .h(px(58.))
            .flex()
            .items_center()
            .gap_3()
            .px_4()
            .border_b_1()
            .border_color(rgb(p.border))
            .bg(rgb(if selected { p.selected } else { p.bg }))
            .cursor_pointer()
            .hover(move |s| s.bg(rgb(p.hover)))
            .child(item_icon("folder", 0xf4c249, 20.))
            .child(
                div()
                    .px_2()
                    .py_0p5()
                    .rounded_sm()
                    .text_size(px(10.))
                    .bg(rgb(p.surface))
                    .border_1()
                    .border_color(rgb(p.border))
                    .text_color(rgb(p.muted))
                    .child(format!("L{}", item.depth)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .font_weight(FontWeight::MEDIUM)
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .whitespace_nowrap()
                                    .child(item.name.clone()),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(px(11.))
                                    .text_color(rgb(p.muted))
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .whitespace_nowrap()
                                    .child(item.relative.clone()),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(
                                div()
                                    .w(px(180.))
                                    .h(px(7.))
                                    .rounded_full()
                                    .bg(rgb(p.button))
                                    .overflow_hidden()
                                    .child(
                                        div()
                                            .h_full()
                                            .w(relative(ratio.max(0.015)))
                                            .rounded_full()
                                            .bg(rgb(p.accent)),
                                    ),
                            )
                            .child(div().text_size(px(11.)).text_color(rgb(p.muted)).child(
                                format!(
                                    "{:.1}% · {} files · {} subfolders",
                                    percent, item.files, item.folders
                                ),
                            )),
                    ),
            )
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(13.))
                    .child(format!(
                        "{}{}",
                        if item.partial { "≥ " } else { "" },
                        explorer::fs::human_size(item.bytes)
                    )),
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                this.selected = Some(index);
                this.focus.focus(window);
                cx.notify();
            }))
    }

    fn details(&self, cx: &mut Context<Self>) -> Div {
        let p = Colors::new(self.dark);
        div()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .flex_shrink_0()
            .border_t_1()
            .border_color(rgb(p.border))
            .when_some(self.selected_item().cloned(), |d, item| {
                let open_path = item.path.clone();
                let copy_path = item.path.clone();
                let reveal_path = item.path.clone();
                d.child(
                    div()
                        .id("storage-selected-path")
                        .text_size(px(12.))
                        .overflow_hidden()
                        .text_ellipsis()
                        .child(format!(
                            "{}  ({} · {} bytes · depth L{})",
                            item.path.display(),
                            explorer::fs::human_size(item.bytes),
                            item.bytes,
                            item.depth
                        )),
                )
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .flex_wrap()
                        .child(
                            self.button("storage-open-tab", "Open in Explorer tab", true, true)
                                .on_click(cx.listener(move |_, _, _, cx| {
                                    cx.emit(StorageEvent::OpenFolder(open_path.clone()));
                                })),
                        )
                        .child(
                            self.button("storage-copy-path", "Copy path", false, true)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(text) = copy_path.to_str() {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            text.to_owned(),
                                        ));
                                    } else {
                                        this.notice =
                                            "This path cannot be represented as UTF-8 text.".into();
                                        cx.notify();
                                    }
                                })),
                        )
                        .child(
                            self.button("storage-reveal", "Show in Finder", false, true)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Err(error) = crate::native::reveal(&reveal_path) {
                                        this.notice = error.to_string();
                                        cx.notify();
                                    }
                                })),
                        ),
                )
            })
    }
}

impl Focusable for StorageAnalyzer {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Drop for StorageAnalyzer {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

impl Render for StorageAnalyzer {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Colors::new(self.dark);
        div()
            .size_full()
            .min_w_0()
            .flex()
            .flex_col()
            .bg(rgb(p.bg))
            .text_color(rgb(p.text))
            .text_size(px(13.))
            .track_focus(&self.focus)
            .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" && this.rx.is_some() {
                    this.stop(cx);
                    cx.stop_propagation();
                } else if event.keystroke.modifiers.platform && event.keystroke.key == "f" {
                    this.filter
                        .update(cx, |input, cx| input.activate(window, cx));
                    cx.stop_propagation();
                }
            }))
            .on_action(cx.listener(|_, _: &crate::Quit, _, cx| cx.quit()))
            .child(self.controls(cx))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .items_center()
                    .p_2()
                    .flex_shrink_0()
                    .border_b_1()
                    .border_color(rgb(p.border))
                    .child(
                        div()
                            .id("storage-filter")
                            .debug_selector(|| "storage-filter".into())
                            .flex_1()
                            .min_w_0()
                            .h(px(32.))
                            .bg(rgb(p.surface))
                            .border_1()
                            .border_color(rgb(p.border))
                            .rounded_md()
                            .child(self.filter.clone()),
                    )
                    .child("Sort:")
                    .children(
                        [
                            (SortBy::Largest, "Largest first", "storage-sort-size"),
                            (SortBy::Depth, "Level (L1→L10)", "storage-sort-depth"),
                            (SortBy::Name, "Name", "storage-sort-name"),
                        ]
                        .into_iter()
                        .map(|(sort, label, id)| {
                            self.button(id, label, self.sort == sort, true).on_click(
                                cx.listener(move |this, _, _, cx| {
                                    this.sort = sort;
                                    this.apply_filter(cx);
                                }),
                            )
                        }),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .when(!self.visible.is_empty(), |d| {
                        d.child(
                            uniform_list(
                                "storage-folder-list",
                                self.visible.len(),
                                cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                                    range.map(|row| this.folder_row(row, cx)).collect()
                                }),
                            )
                            .track_scroll(self.scroll.clone())
                            .flex_1()
                            .min_h_0(),
                        )
                    })
                    .when(self.visible.is_empty(), |d| {
                        d.child(div().flex_1().p_5().text_color(rgb(p.muted)).child(
                            if self.rx.is_some() {
                                "Measuring subfolders… Results appear when the scan finishes or you press Stop."
                            } else if self.report.folders.is_empty() {
                                "No subfolders found in this folder."
                            } else {
                                "No subfolders match the current depth, minimum size, or text filter."
                            },
                        ))
                    })
                    .child(self.details(cx)),
            )
            .when(!self.report.issues.is_empty(), |d| {
                d.child(
                    div().px_3().py_1().child(
                        self.button(
                            "storage-issues",
                            if self.show_issues {
                                "Hide skipped items"
                            } else {
                                "Show skipped items"
                            },
                            false,
                            true,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.show_issues = !this.show_issues;
                            cx.notify();
                        })),
                    ),
                )
            })
            .when(self.show_issues, |d| {
                d.child(
                    uniform_list(
                        "storage-issues-list",
                        self.report.issues.len(),
                        cx.processor(|this, range: std::ops::Range<usize>, _, _| {
                            range
                                .map(|index| {
                                    let (path, detail) = &this.report.issues[index];
                                    div()
                                        .h(px(40.))
                                        .px_3()
                                        .text_size(px(11.))
                                        .text_color(rgb(0xb47c38))
                                        .child(format!("{}: {}", path.display(), detail))
                                })
                                .collect()
                        }),
                    )
                    .h(px(120.))
                    .flex_shrink_0(),
                )
            })
            .child(
                div()
                    .px_3()
                    .py_2()
                    .flex_shrink_0()
                    .text_size(px(11.))
                    .text_color(rgb(p.muted))
                    .border_t_1()
                    .border_color(rgb(p.border))
                    .bg(rgb(p.surface))
                    .child(self.notice.clone()),
            )
    }
}
