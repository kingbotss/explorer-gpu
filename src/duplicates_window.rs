use crate::{
    icons::item_icon,
    input::{Input, InputEvent},
};
use explorer::duplicates::{self, Group, Mode, Options, Progress, Report, Scope};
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
            }
        }
    }
}
pub(crate) struct Duplicates {
    dark: bool,
    root: PathBuf,
    options: Options,
    report: Report,
    groups: Vec<usize>,
    selected_group: Option<usize>,
    selected_path: Option<usize>,
    most_matches: bool,
    show_issues: bool,
    filter: Entity<Input>,
    files_scroll: UniformListScrollHandle,
    groups_scroll: UniformListScrollHandle,
    cancel: Arc<AtomicBool>,
    rx: Option<mpsc::Receiver<Event>>,
    stopping: bool,
    notice: String,
    focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
}
impl Duplicates {
    pub(crate) fn rebind(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self._subscriptions = vec![Self::subscribe_filter(&self.filter, window, cx)];
    }
    fn subscribe_filter(
        filter: &Entity<Input>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Subscription {
        cx.subscribe_in(filter, window, |this, _, event, window, cx| match event {
            InputEvent::Changed => this.filter_groups(cx),
            InputEvent::Cancel => {
                this.filter.update(cx, |input, cx| input.set("", cx));
                this.filter_groups(cx);
                this.focus.focus(window);
            }
            InputEvent::Submit => this.focus.focus(window),
        })
    }

    pub(crate) fn new(root: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let filter = cx.new(|cx| Input::new("Filter results by name, path, or checksum…", cx));
        let subscription = Self::subscribe_filter(&filter, window, cx);
        let view = Self {
            dark: false,
            root,
            options: Options::default(),
            report: Report::default(),
            groups: vec![],
            selected_group: None,
            selected_path: None,
            most_matches: true,
            show_issues: false,
            filter,
            files_scroll: UniformListScrollHandle::new(),
            groups_scroll: UniformListScrollHandle::new(),
            cancel: Arc::new(AtomicBool::new(false)),
            rx: None,
            stopping: false,
            notice: "Choose matching options, then Scan. Names are exact and case sensitive."
                .into(),
            focus: cx.focus_handle(),
            _subscriptions: vec![subscription],
        };
        view.focus.focus(window);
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
    fn reset(&mut self, cx: &mut Context<Self>) {
        self.cancel.store(true, Ordering::Relaxed);
        self.rx = None;
        self.stopping = false;
        self.report = Report::default();
        self.groups.clear();
        self.selected_group = None;
        self.selected_path = None;
        self.show_issues = false;
        self.notice = "Options changed. Scan to find duplicates.".into();
        cx.notify();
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
        self.notice = "Scanning… Stop or press Esc to show the duplicates found so far.".into();
        std::thread::spawn(move || {
            let mut last = Instant::now();
            let result = duplicates::scan(&root, options, &cancel, |progress| {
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
            self.notice = "Stopping… collecting the duplicates found so far.".into();
            cx.notify();
        }
    }
    fn filter_groups(&mut self, cx: &mut Context<Self>) {
        let query = self.filter.read(cx).value().to_lowercase();
        self.groups = self
            .report
            .groups
            .iter()
            .enumerate()
            .filter(|(_, group)| {
                query.is_empty()
                    || group.checksum.as_ref().is_some_and(|s| s.contains(&query))
                    || group
                        .paths
                        .iter()
                        .any(|path| path.to_string_lossy().to_lowercase().contains(&query))
            })
            .map(|(index, _)| index)
            .collect();
        self.groups.sort_by_cached_key(|&index| {
            let group = &self.report.groups[index];
            (
                std::cmp::Reverse(if self.most_matches {
                    group.paths.len()
                } else {
                    0
                }),
                group_name(group),
                index,
            )
        });
        if self
            .selected_group
            .is_none_or(|selected| !self.groups.contains(&selected))
        {
            self.select_group(self.groups.first().copied());
        }
        self.groups_scroll = UniformListScrollHandle::new();
        cx.notify();
    }
    fn select_group(&mut self, group: Option<usize>) {
        self.selected_group = group;
        self.selected_path =
            group.and_then(|g| (!self.report.groups[g].paths.is_empty()).then_some(0));
        self.files_scroll = UniformListScrollHandle::new();
    }
    fn apply_report(&mut self, report: Report, cx: &mut Context<Self>) {
        self.notice = format!(
            "{}{} groups · {} matching paths · {} items checked · {} entries found · {} skipped{}",
            if report.stopped {
                "Stopped · PARTIAL · "
            } else {
                ""
            },
            report.groups.len(),
            report.groups.iter().map(|g| g.paths.len()).sum::<usize>(),
            report.checked,
            report.scanned,
            report.skipped,
            if report.truncated {
                " · PARTIAL: 100,000-entry limit reached"
            } else {
                ""
            }
        );
        self.report = report;
        self.selected_group = None;
        self.selected_path = None;
        self.filter_groups(cx);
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
                        "Scanning · {} entries · {} checksums · {} read",
                        p.visited,
                        p.hashed,
                        explorer::fs::human_size(p.bytes)
                    )
                }
                Event::Progress(_) => {}
                Event::Done(result) => {
                    self.rx = None;
                    match result {
                        Ok(mut report) => {
                            // A completed report may have been queued just before Stop.
                            // It still contains verified matches from this scan.
                            report.stopped |= self.stopping || self.cancel.load(Ordering::Relaxed);
                            self.apply_report(report, cx);
                        }
                        Err(error) => {
                            self.notice = if self.stopping {
                                format!(
                                    "Stopped; unable to collect partial results: {error}. Previous results remain."
                                )
                            } else {
                                error.to_string()
                            }
                        }
                    }
                    self.stopping = false;
                }
            }
            cx.notify();
        }
        if disconnected && self.rx.is_some() {
            self.rx = None;
            self.notice = if self.stopping {
                "Stopped."
            } else {
                "Scan ended unexpectedly. Try scanning again."
            }
            .into();
            self.stopping = false;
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
            prompt: Some("Scan this folder".into()),
        });
        cx.spawn(async move |this, cx| match picker.await {
            Ok(Ok(Some(paths))) => {
                if let Some(root) = paths.into_iter().next() {
                    let _ = this.update(cx, |this, cx| {
                        this.root = root;
                        this.reset(cx);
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
    fn selected(&self) -> Option<&PathBuf> {
        self.report
            .groups
            .get(self.selected_group?)?
            .paths
            .get(self.selected_path?)
    }
    fn copy_path(&mut self, cx: &mut Context<Self>) {
        if let Some(path) = self.selected() {
            if let Some(text) = path.to_str() {
                cx.write_to_clipboard(ClipboardItem::new_string(text.to_owned()));
            } else {
                self.notice = "This path cannot be represented as UTF-8 text.".into();
                cx.notify();
            }
        }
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
                        self.button("duplicates-choose", "Choose folder…", false, idle)
                            .on_click(cx.listener(|this, _, _, cx| this.choose(cx))),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .flex_wrap()
                    .child("Match:")
                    .children(
                        [
                            (Mode::Name, "duplicates-name"),
                            (Mode::Checksum, "duplicates-checksum"),
                            (Mode::Both, "duplicates-both"),
                        ]
                        .into_iter()
                        .map(|(mode, id)| {
                            self.button(id, mode.label(), self.options.mode == mode, idle)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if this.rx.is_none() {
                                        this.options.mode = mode;
                                        this.reset(cx);
                                    }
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
                    .child("Find:")
                    .children(
                        [
                            (Scope::Files, "duplicates-files"),
                            (Scope::Folders, "duplicates-folders"),
                            (Scope::Both, "duplicates-all"),
                        ]
                        .into_iter()
                        .map(|(scope, id)| {
                            self.button(id, scope.label(), self.options.scope == scope, idle)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if this.rx.is_none() {
                                        this.options.scope = scope;
                                        this.reset(cx);
                                    }
                                }))
                        }),
                    )
                    .child(
                        self.button(
                            "duplicates-recursive",
                            if self.options.recursive {
                                "☑ Include subfolders"
                            } else {
                                "☐ Include subfolders"
                            },
                            self.options.recursive,
                            idle,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            if this.rx.is_none() {
                                this.options.recursive = !this.options.recursive;
                                this.reset(cx);
                            }
                        })),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(
                        self.button(
                            "duplicates-scan",
                            if idle { "Scan" } else { "Scanning…" },
                            true,
                            idle,
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.scan(cx))),
                    )
                    .child(
                        self.button(
                            "duplicates-stop",
                            if self.stopping {
                                "Stopping…"
                            } else {
                                "Stop (Esc)"
                            },
                            false,
                            !idle && !self.stopping,
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.stop(cx))),
                    )
                    .child(div().text_color(rgb(p.muted)).child("Read-only")),
            )
            .when(
                self.options.scope != Scope::Files && self.options.mode != Mode::Name,
                |d| {
                    d.child(
                        div()
                            .text_size(px(11.))
                            .text_color(rgb(p.muted))
                            .child("Folder checksums always include nested contents."),
                    )
                },
            )
    }
    fn group_row(&self, row: usize, cx: &mut Context<Self>) -> Stateful<Div> {
        let p = Colors::new(self.dark);
        let index = self.groups[row];
        let group = &self.report.groups[index];
        let selected = self.selected_group == Some(index);
        div()
            .id(("duplicate-group", index))
            .debug_selector(move || format!("duplicate-group-{index}"))
            .h(px(60.))
            .flex()
            .items_center()
            .gap_2()
            .px_3()
            .border_b_1()
            .border_color(rgb(p.border))
            .bg(rgb(if selected { p.selected } else { p.bg }))
            .cursor_pointer()
            .hover(move |s| s.bg(rgb(p.hover)))
            .child(item_icon(
                if group.folder { "folder" } else { "file" },
                if group.folder { 0xf4c249 } else { p.muted },
                18.,
            ))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .child(group_name(group)),
                    )
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(rgb(p.muted))
                            .child(format!(
                                "{} · {} matches",
                                if group.folder { "Folder" } else { "File" },
                                group.paths.len()
                            )),
                    ),
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                this.select_group(Some(index));
                this.focus.focus(window);
                cx.notify();
            }))
    }
    fn file_row(&self, member: usize, cx: &mut Context<Self>) -> Stateful<Div> {
        let p = Colors::new(self.dark);
        let path = &self.report.groups[self.selected_group.unwrap()].paths[member];
        div()
            .id(("duplicate-path", member))
            .debug_selector(move || format!("duplicate-path-{member}"))
            .h(px(52.))
            .flex()
            .items_center()
            .gap_3()
            .px_3()
            .border_b_1()
            .border_color(rgb(p.border))
            .bg(rgb(if self.selected_path == Some(member) {
                p.selected
            } else {
                p.bg
            }))
            .cursor_pointer()
            .hover(move |s| s.bg(rgb(p.hover)))
            .child(
                div()
                    .w(px(200.))
                    .min_w(px(80.))
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .child(
                        path.file_name()
                            .unwrap_or_default()
                            .to_string_lossy()
                            .into_owned(),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .text_color(rgb(p.muted))
                    .child(path.parent().unwrap_or(path).to_string_lossy().into_owned()),
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                this.selected_path = Some(member);
                this.focus.focus(window);
                cx.notify();
            }))
    }
    fn results(&self, cx: &mut Context<Self>) -> Div {
        let p = Colors::new(self.dark);
        div()
            .flex()
            .flex_1()
            .min_h_0()
            .child(
                div()
                    .w(relative(0.28))
                    .min_w(px(150.))
                    .max_w(px(280.))
                    .flex_shrink_0()
                    .flex()
                    .flex_col()
                    .border_r_1()
                    .border_color(rgb(p.border))
                    .child(
                        div()
                            .px_3()
                            .py_2()
                            .flex_shrink_0()
                            .text_color(rgb(p.muted))
                            .child(format!("{} groups shown", self.groups.len())),
                    )
                    .child(
                        uniform_list(
                            "duplicate-groups",
                            self.groups.len(),
                            cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                                range.map(|row| this.group_row(row, cx)).collect()
                            }),
                        )
                        .track_scroll(self.groups_scroll.clone())
                        .flex_1()
                        .min_h_0(),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .when_some(self.selected_group, |d, index| {
                        let group = &self.report.groups[index];
                        d.child(
                            div()
                                .px_3()
                                .py_2()
                                .flex_shrink_0()
                                .bg(rgb(p.surface))
                                .child(format!(
                                    "{} · {} matches",
                                    if group.folder { "Folder" } else { "File" },
                                    group.paths.len()
                                )),
                        )
                        .child(
                            div()
                                .flex()
                                .gap_3()
                                .px_3()
                                .py_1()
                                .flex_shrink_0()
                                .text_color(rgb(p.muted))
                                .child(div().w(px(200.)).min_w(px(80.)).child("Name"))
                                .child(div().flex_1().child("Containing folder")),
                        )
                        .child(
                            uniform_list(
                                "duplicate-members",
                                group.paths.len(),
                                cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                                    range.map(|row| this.file_row(row, cx)).collect()
                                }),
                            )
                            .track_scroll(self.files_scroll.clone())
                            .flex_1()
                            .min_h_0(),
                        )
                    })
                    .when(self.selected_group.is_none(), |d| {
                        d.child(div().flex_1().p_4().text_color(rgb(p.muted)).child(
                            if self.rx.is_some() {
                                "Scanning… Results appear when the scan completes."
                            } else if self.report.stopped && self.report.groups.is_empty() {
                                "Scan stopped. No duplicate matches were found before stopping."
                            } else if self.report.groups.is_empty() {
                                "No duplicate groups. Choose matching options and scan."
                            } else {
                                "No groups match the filter."
                            },
                        ))
                    })
                    .child(self.details(cx)),
            )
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
            .when(
                self.selected_group.is_some() && self.options.mode == Mode::Name,
                |d| {
                    d.child(
                        div()
                            .text_size(px(11.))
                            .text_color(rgb(p.muted))
                            .child("Name match only — file contents can differ."),
                    )
                },
            )
            .when_some(self.selected().cloned(), |d, path| {
                d.child(
                    div()
                        .id("duplicate-selected-path")
                        .max_h(px(90.))
                        .overflow_y_scroll()
                        .child(path.to_string_lossy().into_owned()),
                )
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .flex_wrap()
                        .child(
                            self.button("duplicate-copy-path", "Copy path", false, true)
                                .on_click(cx.listener(|this, _, _, cx| this.copy_path(cx))),
                        )
                        .child(
                            self.button("duplicate-reveal", "Show in Finder", false, true)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if let Some(path) = this.selected() {
                                        if let Err(error) = crate::native::reveal(path) {
                                            this.notice = error.to_string();
                                            cx.notify();
                                        }
                                    }
                                })),
                        ),
                )
            })
            .when_some(
                self.selected_group
                    .and_then(|index| self.report.groups[index].checksum.clone()),
                |d, checksum| {
                    d.child(
                        div()
                            .text_size(px(11.))
                            .text_color(rgb(p.muted))
                            .child(format!(
                                "SHA-256: {}",
                                checksum
                                    .as_bytes()
                                    .chunks(16)
                                    .map(|part| std::str::from_utf8(part).unwrap_or(""))
                                    .collect::<Vec<_>>()
                                    .join(" ")
                            )),
                    )
                    .child(
                        self.button("duplicate-copy-checksum", "Copy checksum", false, true)
                            .on_click(cx.listener(move |_, _, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(checksum.clone()))
                            })),
                    )
                },
            )
    }
}
fn group_name(group: &Group) -> String {
    group
        .name
        .as_deref()
        .or_else(|| group.paths.first().and_then(|path| path.file_name()))
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}
impl Focusable for Duplicates {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}
impl Drop for Duplicates {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}
impl Render for Duplicates {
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
                            .id("duplicates-filter")
                            .debug_selector(|| "duplicates-filter".into())
                            .flex_1()
                            .min_w_0()
                            .h(px(32.))
                            .bg(rgb(p.surface))
                            .border_1()
                            .border_color(rgb(p.border))
                            .rounded_md()
                            .child(self.filter.clone()),
                    )
                    .child(
                        self.button(
                            "duplicates-sort",
                            if self.most_matches {
                                "Most matches"
                            } else {
                                "Name"
                            },
                            false,
                            true,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.most_matches = !this.most_matches;
                            this.filter_groups(cx);
                        })),
                    ),
            )
            .child(self.results(cx))
            .when(!self.report.issues.is_empty(), |d| {
                d.child(
                    self.button(
                        "duplicates-issues",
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
                )
            })
            .when(self.show_issues, |d| {
                d.child(
                    uniform_list(
                        "duplicate-issues",
                        self.report.issues.len(),
                        cx.processor(|this, range: std::ops::Range<usize>, _, _| {
                            range
                                .map(|index| {
                                    let (path, detail) = &this.report.issues[index];
                                    div()
                                        .h(px(44.))
                                        .px_3()
                                        .text_size(px(11.))
                                        .text_color(rgb(0xb47c38))
                                        .child(
                                            div()
                                                .overflow_hidden()
                                                .text_ellipsis()
                                                .whitespace_nowrap()
                                                .child(path.to_string_lossy().into_owned()),
                                        )
                                        .child(
                                            div()
                                                .overflow_hidden()
                                                .text_ellipsis()
                                                .whitespace_nowrap()
                                                .child(detail.clone()),
                                        )
                                })
                                .collect()
                        }),
                    )
                    .h(px(132.))
                    .flex_shrink_0(),
                )
            })
            .child(
                div()
                    .p_2()
                    .flex_shrink_0()
                    .bg(rgb(p.surface))
                    .text_size(px(12.))
                    .child(self.notice.clone()),
            )
    }
}
