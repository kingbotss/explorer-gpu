// A multiline Rust/GPUI editor; no native text control or webview.
use crate::input::{Input, InputEvent};
use explorer::{
    editor::{Document, Row, rows},
    text::Text,
};
use gpui::{prelude::*, *};
use std::{
    hash::{Hash, Hasher},
    io,
    ops::Range,
    path::Path,
};

#[derive(Clone, Copy)]
enum Command {
    Save,
    SaveAs,
    Find,
    Next,
    Replace,
    ReplaceAll,
    Undo,
    Redo,
    Wrap,
    Reload,
    Smaller,
    Larger,
    Close,
    Discard,
    Cancel,
    Quit,
    ValidateJson,
    FormatJson,
    GoTo,
    Recovery,
}
#[derive(Clone, Copy, PartialEq)]
enum Pending {
    Close,
    Quit,
    Reload,
}
struct PaintedRow {
    row: Row,
    line: ShapedLine,
    y: Pixels,
}
const SCROLLBAR_WIDTH: f32 = 14.;
struct Scrollbar {
    track: Bounds<Pixels>,
    thumb: Bounds<Pixels>,
    max_scroll: Pixels,
}
#[derive(Clone, Copy)]
enum ScrollAxis {
    Vertical,
    Horizontal,
}
#[derive(Clone, Copy)]
struct ScrollDrag {
    axis: ScrollAxis,
    grab: Pixels,
}
fn text_viewport(bounds: Bounds<Pixels>) -> Bounds<Pixels> {
    Bounds::new(
        bounds.origin,
        size(
            bounds.size.width,
            (bounds.size.height - px(SCROLLBAR_WIDTH)).max(px(0.)),
        ),
    )
}
fn text_width(bounds: Bounds<Pixels>) -> Pixels {
    (bounds.size.width - px(64. + SCROLLBAR_WIDTH)).max(px(1.))
}
fn horizontal_scrollbar(
    bounds: Bounds<Pixels>,
    content_width: Pixels,
    offset: Pixels,
) -> Option<Scrollbar> {
    let visible = text_width(bounds);
    let content = content_width + px(12.);
    let max_scroll = (content - visible).max(px(0.));
    if content_width <= px(0.) || max_scroll <= px(0.) {
        return None;
    }
    let track = Bounds::new(
        point(bounds.left() + px(54.), bounds.bottom()),
        size(
            (bounds.size.width - px(54. + SCROLLBAR_WIDTH)).max(px(1.)),
            px(SCROLLBAR_WIDTH),
        ),
    );
    let thumb_width = (track.size.width * (visible / content))
        .max(px(24.))
        .min(track.size.width);
    let x = track.left()
        + (track.size.width - thumb_width) * (offset.clamp(px(0.), max_scroll) / max_scroll);
    Some(Scrollbar {
        track,
        thumb: Bounds::new(
            point(x, track.top() + px(3.)),
            size(thumb_width, px(SCROLLBAR_WIDTH - 6.)),
        ),
        max_scroll,
    })
}
fn scrollbar(
    bounds: Bounds<Pixels>,
    total_rows: usize,
    line_height: Pixels,
    offset: Pixels,
) -> Option<Scrollbar> {
    let content_height = line_height * total_rows as f32;
    let max_scroll = (content_height - bounds.size.height).max(px(0.));
    if max_scroll <= px(0.) || bounds.size.height <= px(0.) {
        return None;
    }
    let track = Bounds::new(
        point(bounds.right() - px(SCROLLBAR_WIDTH), bounds.top()),
        size(px(SCROLLBAR_WIDTH), bounds.size.height),
    );
    let thumb_height = (bounds.size.height * (bounds.size.height / content_height))
        .max(px(24.))
        .min(bounds.size.height);
    let travel = bounds.size.height - thumb_height;
    let y = track.top() + travel * (offset.clamp(px(0.), max_scroll) / max_scroll);
    Some(Scrollbar {
        track,
        thumb: Bounds::new(
            point(track.left() + px(3.), y),
            size(px(SCROLLBAR_WIDTH - 6.), thumb_height),
        ),
        max_scroll,
    })
}
pub struct CodeEditor {
    goto: Entity<Input>,
    recovery: explorer::recovery::Store,
    recovery_origin: std::path::PathBuf,
    last_recovery: Option<u64>,
    discard_recovery: bool,
    json_issue: Option<crate::json_tools::Issue>,
    json_checked: Option<u64>,
    document: Document,
    focus: FocusHandle,
    query: Entity<Input>,
    replacement: Entity<Input>,
    find: bool,
    wrap: bool,
    font_size: f32,
    scroll_y: Pixels,
    total_rows: usize,
    scrollbar_drag: Option<ScrollDrag>,
    left: Pixels,
    content_width: Pixels,
    width_cache: Option<(u64, Pixels)>,
    viewport: usize,
    layout: Vec<PaintedRow>,
    bounds: Option<Bounds<Pixels>>,
    dragging: bool,
    reveal: bool,
    notice: Option<String>,
    pending: Option<Pending>,
    saving: bool,
}
pub fn open(path: &Path, cx: &mut App) -> io::Result<()> {
    open_at(path, None, None, cx)
}
pub fn open_at(
    path: &Path,
    line_col: Option<(usize, usize)>,
    search_query: Option<&str>,
    cx: &mut App,
) -> io::Result<()> {
    crate::editor_quit::install(cx)?;
    let path = std::fs::canonicalize(path)?;
    let search_owned = search_query.map(str::to_owned);
    for handle in cx.windows() {
        if let Some(handle) = handle.downcast::<CodeEditor>() {
            let same = handle
                .read(cx)
                .map(|editor| editor.document.path == path)
                .unwrap_or(false);
            if same {
                let _ = handle.update(cx, |editor, window, cx| {
                    window.activate_window();
                    editor.apply_jump(line_col, search_owned.as_deref(), window, cx);
                });
                return Ok(());
            }
        }
    }
    let document = Document::open(&path)?;
    cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                None,
                size(px(1100.), px(780.)),
                cx,
            ))),
            window_min_size: Some(size(px(800.), px(420.))),
            titlebar: Some(TitlebarOptions {
                title: Some("Text editor".into()),
                ..Default::default()
            }),
            ..Default::default()
        },
        |window, cx| {
            cx.new(|cx| {
                let mut editor = CodeEditor::new(document, window, cx);
                editor.apply_jump(line_col, search_owned.as_deref(), window, cx);
                editor
            })
        },
    )
    .map_err(|error| io::Error::other(error.to_string()))?;
    crate::native::set_main_window_count(cx.windows().len());
    Ok(())
}
pub fn open_recovered(snapshot: explorer::recovery::Snapshot, cx: &mut App) -> io::Result<()> {
    crate::editor_quit::install(cx)?;
    for handle in cx.windows() {
        if let Some(handle) = handle.downcast::<CodeEditor>() {
            if handle
                .read(cx)
                .is_ok_and(|editor| editor.document.path == snapshot.path)
            {
                return Err(io::Error::other(
                    "This file already has an editor window. Close it before restoring its snapshot.",
                ));
            }
        }
    }
    let document = Document::from_recovery(snapshot)?;
    cx.open_window(WindowOptions{window_bounds:Some(WindowBounds::Windowed(Bounds::centered(None,size(px(1100.),px(780.)),cx))),titlebar:Some(TitlebarOptions{title:Some("Recovered text editor".into()),..Default::default()}),..Default::default()},|window,cx|cx.new(|cx|{let mut editor=CodeEditor::new(document,window,cx);editor.notice=Some(if editor.document.recovery_conflict(){"Recovered edits. The original changed on disk; use Save As to keep both versions.".into()}else{"Recovered unsaved edits. Save when ready.".into()});editor})).map_err(|e|io::Error::other(e.to_string()))?;
    crate::native::set_main_window_count(cx.windows().len());
    Ok(())
}
impl CodeEditor {
    fn new(document: Document, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        focus.focus(window);
        let query = cx.new(|cx| Input::new("Find (case sensitive)", cx));
        let replacement = cx.new(|cx| Input::new("Replace with", cx));
        let goto = cx.new(|cx| Input::new("Line:column", cx));
        cx.subscribe_in(&goto, window, |this, _, event, window, cx| {
            if matches!(event, InputEvent::Submit) {
                this.command(Command::GoTo, window, cx)
            }
        })
        .detach();
        let recovery_origin = document.path.clone();
        #[cfg(not(test))]
        let recovery = explorer::recovery::Store::user();
        #[cfg(test)]
        let recovery =
            explorer::recovery::Store::for_directory(std::env::temp_dir().join(format!(
                "explorer-editor-recovery-test-{}-{:x}",
                std::process::id(),
                explorer::recovery::fingerprint(document.path.to_string_lossy().as_bytes())
            )));
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(2))
                    .await;
                let capture = match this.update(cx, |this, _| {
                    if !this.document.dirty() || this.discard_recovery {
                        return None;
                    }
                    let hash =
                        explorer::recovery::fingerprint(this.document.buffer.text.value.as_bytes());
                    if this.last_recovery == Some(hash) {
                        return None;
                    }
                    this.last_recovery = Some(hash);
                    Some((this.recovery.clone(), this.document.snapshot()))
                }) {
                    Ok(capture) => capture,
                    Err(_) => break,
                };
                if let Some((store, snapshot)) = capture {
                    let path = snapshot.path.clone();
                    let worker_store = store.clone();
                    let result = cx
                        .background_executor()
                        .spawn(async move { worker_store.save(&snapshot) })
                        .await;
                    let _ = this.update(cx, |this, cx| {
                        if let Err(error) = result {
                            this.last_recovery = None;
                            this.notice = Some(format!("Recovery snapshot failed: {error}"));
                            cx.notify();
                        } else if !this.document.dirty()
                            || this.discard_recovery
                            || this.document.path != path
                        {
                            let _ = store.remove(&path);
                        }
                    });
                }
            }
        })
        .detach();
        cx.subscribe_in(&query, window, |this, _, event, window, cx| {
            if matches!(event, InputEvent::Submit) {
                this.command(Command::Next, window, cx)
            }
        })
        .detach();
        cx.subscribe_in(&replacement, window, |this, _, event, window, cx| {
            if matches!(event, InputEvent::Submit) {
                this.command(Command::Replace, window, cx)
            }
        })
        .detach();
        let weak = cx.weak_entity();
        window.on_window_should_close(cx, move |_window, cx| {
            weak.update(cx, |this, cx| {
                if this.saving || this.pending == Some(Pending::Quit) {
                    return false;
                }
                if this.document.dirty() {
                    this.pending = Some(Pending::Close);
                    cx.notify();
                    false
                } else {
                    true
                }
            })
            .unwrap_or(true)
        });
        Self {
            goto,
            recovery,
            recovery_origin,
            last_recovery: None,
            discard_recovery: false,
            json_issue: None,
            json_checked: None,
            document,
            focus,
            query,
            replacement,
            find: false,
            wrap: false,
            font_size: 13.,
            scroll_y: px(0.),
            total_rows: 0,
            scrollbar_drag: None,
            left: px(0.),
            content_width: px(0.),
            width_cache: None,
            viewport: 30,
            layout: Vec::new(),
            bounds: None,
            dragging: false,
            reveal: true,
            notice: None,
            pending: None,
            saving: false,
        }
    }
    fn changed(&mut self, cx: &mut Context<Self>) {
        self.reveal = true;
        self.notice = None;
        cx.notify();
    }
    fn apply_jump(
        &mut self,
        line_col: Option<(usize, usize)>,
        search_query: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(q) = search_query.filter(|q| !q.is_empty()) {
            self.find = true;
            self.query
                .update(cx, |input, cx| input.set(q.to_owned(), cx));
        }
        if let Some((line, column)) = line_col {
            let line = line.max(1);
            let column = column.max(1);
            self.goto
                .update(cx, |input, cx| input.set(format!("{line}:{column}"), cx));
            let rows = rows(&self.document.buffer.text.value, None);
            if let Some(row) = rows.iter().find(|row| row.line == line) {
                let end = rows
                    .iter()
                    .rev()
                    .find(|r| r.line == line)
                    .unwrap()
                    .range
                    .end;
                let source = &self.document.buffer.text.value[row.range.start..end];
                let index = source
                    .char_indices()
                    .nth(column - 1)
                    .map_or(end, |(i, _)| row.range.start + i);
                let mut match_end = index;
                if let Some(q) = search_query.filter(|q| !q.is_empty()) {
                    let q_chars = q.chars().count();
                    let tail = &self.document.buffer.text.value[index..];
                    let candidate: String = tail.chars().take(q_chars).collect();
                    if candidate.to_lowercase() == q.to_lowercase() {
                        match_end = index + candidate.len();
                        self.query.update(cx, |input, cx| input.set(candidate, cx));
                    }
                }
                self.document.buffer.text.anchor = index;
                self.document.buffer.text.cursor = match_end;
                self.reveal = true;
                self.notice = Some(format!("Line {line}, column {column}"));
                self.focus.focus(window);
                cx.notify();
            }
        }
    }
    fn completed_save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.clear_recovery();
        self.recovery_origin = self.document.path.clone();
        self.last_recovery = None;
        self.notice = Some("Saved".into());
        match self.pending.take() {
            Some(Pending::Close) => window.remove_window(),
            Some(Pending::Quit) => cx.defer(crate::editor_quit::continue_review),
            _ => {}
        }
        cx.notify();
    }
    fn clear_recovery(&self) {
        let _ = self.recovery.remove(&self.recovery_origin);
        if self.recovery_origin != self.document.path {
            let _ = self.recovery.remove(&self.document.path);
        }
    }
    fn save(&mut self, as_new: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving {
            return;
        }
        if !as_new {
            match self.document.save() {
                Ok(()) => self.completed_save(window, cx),
                Err(error) => {
                    self.notice = Some(error.to_string());
                    cx.notify();
                }
            }
            return;
        }
        let path = self.document.path.clone();
        let picker = cx.prompt_for_new_path(
            path.parent().unwrap_or(Path::new("/")),
            path.file_name().and_then(|s| s.to_str()),
        );
        self.saving = true;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let result = picker.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.saving = false;
                match result {
                    Ok(Ok(Some(path))) => match this.document.save_as(&path) {
                        Ok(()) => this.completed_save(window, cx),
                        Err(error) => this.notice = Some(error.to_string()),
                    },
                    Ok(Ok(None)) => {}
                    Ok(Err(error)) => this.notice = Some(error.to_string()),
                    Err(_) => this.notice = Some("The save dialog closed unexpectedly.".into()),
                }
                cx.notify();
            });
        })
        .detach();
    }
    fn reload(&mut self, cx: &mut Context<Self>) {
        match Document::open(&self.document.path) {
            Ok(document) => {
                self.clear_recovery();
                self.last_recovery = None;
                self.document = document;
                self.scroll_y = px(0.);
                self.left = px(0.);
                self.width_cache = None;
                self.reveal = true;
                self.notice = None;
            }
            Err(error) => self.notice = Some(error.to_string()),
        }
        self.pending = None;
        cx.notify();
    }
    fn command(&mut self, command: Command, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving {
            return;
        }
        if self.pending.is_some()
            && !matches!(
                command,
                Command::Save | Command::SaveAs | Command::Cancel | Command::Discard
            )
        {
            return;
        }
        match command {
            Command::Recovery => crate::recovery_window::open(cx),
            Command::ValidateJson => {
                self.json_issue =
                    crate::json_tools::validate(&self.document.buffer.text.value).err();
                self.notice = Some(
                    self.json_issue
                        .as_ref()
                        .map(|issue| issue.message.clone())
                        .unwrap_or_else(|| "Valid JSON".into()),
                );
            }
            Command::FormatJson => {
                match crate::json_tools::format(&self.document.buffer.text.value) {
                    Ok(value) => {
                        let value = value.replace('\n', self.document.newline);
                        self.document
                            .buffer
                            .replace(Some(0..self.document.buffer.text.value.len()), &value);
                        self.json_issue = None;
                        self.reveal = true;
                        self.notice = Some("JSON formatted; use Save to write it.".into());
                    }
                    Err(issue) => {
                        self.notice = Some(issue.message.clone());
                        self.json_issue = Some(issue);
                    }
                }
            }
            Command::GoTo => {
                let value = self.goto.read(cx).value().to_owned();
                let mut parts = value.split(':');
                let line = parts
                    .next()
                    .and_then(|n| n.parse::<usize>().ok())
                    .filter(|n| *n > 0);
                let column = parts
                    .next()
                    .map(|n| n.parse::<usize>())
                    .transpose()
                    .ok()
                    .flatten()
                    .unwrap_or(1)
                    .max(1);
                if let Some(line) = line {
                    let rows = rows(&self.document.buffer.text.value, None);
                    if let Some(row) = rows.iter().find(|row| row.line == line) {
                        let end = rows
                            .iter()
                            .rev()
                            .find(|r| r.line == line)
                            .unwrap()
                            .range
                            .end;
                        let source = &self.document.buffer.text.value[row.range.start..end];
                        let index = source
                            .char_indices()
                            .nth(column - 1)
                            .map_or(end, |(i, _)| row.range.start + i);
                        self.document.buffer.text.cursor = index;
                        self.document.buffer.text.anchor = index;
                        self.reveal = true;
                        self.focus.focus(window);
                    } else {
                        self.notice = Some("That line is outside the document.".into());
                    }
                } else {
                    self.notice = Some(
                        "Enter a positive line number, optionally followed by :column.".into(),
                    );
                }
            }
            Command::Save => {
                self.save(false, window, cx);
                return;
            }
            Command::SaveAs => {
                self.save(true, window, cx);
                return;
            }
            Command::Find => {
                self.find = !self.find;
                if self.find {
                    self.query
                        .update(cx, |query, cx| query.activate(window, cx));
                } else {
                    self.focus.focus(window);
                }
            }
            Command::Next => {
                let query = self.query.read(cx).value().to_owned();
                if !self.document.buffer.find_next(&query) {
                    self.notice = Some("No match".into());
                } else {
                    self.notice = None;
                }
                self.reveal = true;
            }
            Command::Replace => {
                let query = self.query.read(cx).value().to_owned();
                let replacement = self.replacement.read(cx).value().to_owned();
                let buffer = &mut self.document.buffer;
                let selection = buffer.text.selection();
                if !query.is_empty() && buffer.text.value[selection] == query {
                    buffer.replace(None, &replacement);
                }
                buffer.find_next(&query);
                self.reveal = true;
            }
            Command::ReplaceAll => {
                let query = self.query.read(cx).value().to_owned();
                if !query.is_empty() {
                    let replacement = self.replacement.read(cx).value().to_owned();
                    let buffer = &mut self.document.buffer;
                    let count = buffer.text.value.matches(&query).count();
                    let value = buffer.text.value.replace(&query, &replacement);
                    if value.len() > explorer::editor::MAX_BYTES {
                        self.notice = Some("Replacement would exceed the 16 MB limit.".into());
                    } else {
                        buffer.replace(Some(0..buffer.text.value.len()), &value);
                        self.notice = Some(format!("Replaced {count} matches"));
                        self.reveal = true;
                    }
                }
            }
            Command::Undo => {
                self.document.buffer.undo();
                self.reveal = true;
            }
            Command::Redo => {
                self.document.buffer.redo();
                self.reveal = true;
            }
            Command::Wrap => {
                self.wrap = !self.wrap;
                self.left = px(0.);
                self.reveal = true;
            }
            Command::Smaller => self.font_size = (self.font_size - 1.).max(9.),
            Command::Larger => self.font_size = (self.font_size + 1.).min(30.),
            Command::Reload => {
                if self.document.dirty() {
                    self.pending = Some(Pending::Reload);
                } else {
                    self.reload(cx);
                }
            }
            Command::Close => {
                if self.document.dirty() {
                    self.pending = Some(Pending::Close);
                } else {
                    window.remove_window();
                }
            }
            Command::Quit => {
                cx.quit();
            }
            Command::Cancel => {
                let quit = self.pending == Some(Pending::Quit);
                self.pending = None;
                if quit {
                    crate::editor_quit::cancel_review();
                }
            }
            Command::Discard => match self.pending.take() {
                Some(Pending::Close) => {
                    self.discard_recovery = true;
                    self.clear_recovery();
                    window.remove_window();
                }
                Some(Pending::Quit) => {
                    self.discard_recovery = true;
                    self.clear_recovery();
                    window.remove_window();
                    cx.defer(crate::editor_quit::continue_review);
                }
                Some(Pending::Reload) => self.reload(cx),
                None => {}
            },
        }
        cx.notify();
    }
    fn key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving {
            cx.stop_propagation();
            return;
        }
        let key = &e.keystroke;
        let modifiers = key.modifiers;
        if modifiers.platform {
            let command = match key.key.as_str() {
                "s" => Some(if modifiers.shift {
                    Command::SaveAs
                } else {
                    Command::Save
                }),
                "f" => Some(Command::Find),
                "g" => Some(Command::Next),
                "l" => {
                    self.goto.update(cx, |input, cx| input.activate(window, cx));
                    cx.stop_propagation();
                    return;
                }
                "w" => Some(Command::Close),
                "q" => Some(Command::Quit),
                "z" => Some(if modifiers.shift {
                    Command::Redo
                } else {
                    Command::Undo
                }),
                "=" | "+" => Some(Command::Larger),
                "-" => Some(Command::Smaller),
                _ => None,
            };
            if let Some(command) = command {
                self.command(command, window, cx);
                cx.stop_propagation();
                return;
            }
        }
        if self.pending.is_some() {
            if key.key == "escape" {
                self.command(Command::Cancel, window, cx);
            }
            cx.stop_propagation();
            return;
        }
        if !self.focus.is_focused(window) {
            return;
        }
        let buffer = &mut self.document.buffer;
        if modifiers.platform {
            match key.key.as_str() {
                "a" => buffer.text.select_all(),
                "c" | "x" => {
                    let range = buffer.text.selection();
                    if !range.is_empty() {
                        cx.write_to_clipboard(ClipboardItem::new_string(
                            buffer.text.value[range].to_owned(),
                        ));
                        if key.key == "x" {
                            buffer.replace(None, "");
                        }
                    }
                }
                "v" => {
                    if let Some(value) = cx.read_from_clipboard().and_then(|item| item.text()) {
                        buffer.replace(None, &value);
                    }
                }
                "left" => {
                    buffer.text.cursor = buffer.line_range().start;
                    if !modifiers.shift {
                        buffer.text.anchor = buffer.text.cursor;
                    }
                }
                "right" => {
                    buffer.text.cursor = buffer.line_range().end;
                    if !modifiers.shift {
                        buffer.text.anchor = buffer.text.cursor;
                    }
                }
                "up" => {
                    buffer.text.cursor = 0;
                    if !modifiers.shift {
                        buffer.text.anchor = 0;
                    }
                }
                "down" => {
                    buffer.text.cursor = buffer.text.value.len();
                    if !modifiers.shift {
                        buffer.text.anchor = buffer.text.cursor;
                    }
                }
                _ => return,
            }
        } else {
            match key.key.as_str() {
                "enter" => buffer.newline(self.document.newline),
                "tab" => buffer.replace(None, "    "),
                "backspace" => buffer.delete(true),
                "delete" => buffer.delete(false),
                "left" => buffer.move_horizontal(false, modifiers.shift),
                "right" => buffer.move_horizontal(true, modifiers.shift),
                "up" => buffer.move_vertical(false, modifiers.shift),
                "down" => buffer.move_vertical(true, modifiers.shift),
                "home" => {
                    buffer.text.cursor = buffer.line_range().start;
                    if !modifiers.shift {
                        buffer.text.anchor = buffer.text.cursor;
                    }
                }
                "end" => {
                    buffer.text.cursor = buffer.line_range().end;
                    if !modifiers.shift {
                        buffer.text.anchor = buffer.text.cursor;
                    }
                }
                "pageup" => {
                    for _ in 0..self.viewport {
                        buffer.move_vertical(false, modifiers.shift);
                    }
                }
                "pagedown" => {
                    for _ in 0..self.viewport {
                        buffer.move_vertical(true, modifiers.shift);
                    }
                }
                "escape" => {
                    self.find = false;
                    self.focus.focus(window);
                }
                _ => return,
            }
        }
        self.changed(cx);
        cx.stop_propagation();
    }
    fn index(&self, position: Point<Pixels>) -> usize {
        let Some(bounds) = self.bounds else {
            return 0;
        };
        let height = px(self.font_size + 8.);
        let fraction =
            self.scroll_y - height * (f32::from(self.scroll_y) / f32::from(height)).floor();
        let local = ((position.y - bounds.top() + fraction) / height)
            .floor()
            .max(0.) as usize;
        let Some(row) = self
            .layout
            .get(local.min(self.layout.len().saturating_sub(1)))
        else {
            return self.document.buffer.text.value.len();
        };
        row.row.range.start
            + row
                .line
                .closest_index_for_x(position.x - bounds.left() - px(64.) + self.left)
    }
    fn set_scroll_y(&mut self, offset: Pixels) {
        let max_scroll = self.bounds.map_or(px(0.), |bounds| {
            (px(self.font_size + 8.) * self.total_rows as f32 - bounds.size.height).max(px(0.))
        });
        self.scroll_y = offset.clamp(px(0.), max_scroll);
        self.reveal = false;
    }
    fn set_scroll_x(&mut self, offset: Pixels) {
        let max_scroll = self
            .bounds
            .and_then(|bounds| horizontal_scrollbar(bounds, self.content_width, offset))
            .map_or(px(0.), |bar| bar.max_scroll);
        self.left = if self.wrap {
            px(0.)
        } else {
            offset.clamp(px(0.), max_scroll)
        };
        self.reveal = false;
    }
    fn drag_scrollbar(&mut self, position: Point<Pixels>) {
        if let (Some(bounds), Some(drag)) = (self.bounds, self.scrollbar_drag) {
            match drag.axis {
                ScrollAxis::Vertical => {
                    if let Some(bar) = scrollbar(
                        bounds,
                        self.total_rows,
                        px(self.font_size + 8.),
                        self.scroll_y,
                    ) {
                        let travel = bar.track.size.height - bar.thumb.size.height;
                        if travel > px(0.) {
                            self.set_scroll_y(
                                bar.max_scroll
                                    * ((position.y - bar.track.top() - drag.grab) / travel),
                            );
                        }
                    }
                }
                ScrollAxis::Horizontal => {
                    if let Some(bar) = horizontal_scrollbar(bounds, self.content_width, self.left) {
                        let travel = bar.track.size.width - bar.thumb.size.width;
                        if travel > px(0.) {
                            self.set_scroll_x(
                                bar.max_scroll
                                    * ((position.x - bar.track.left() - drag.grab) / travel),
                            );
                        }
                    }
                }
            }
        }
    }
    fn button(
        &self,
        title: &'static str,
        command: Command,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        div()
            .id(title)
            .px_3()
            .py_1()
            .rounded_md()
            .bg(rgb(0xe9edf4))
            .text_size(px(12.))
            .cursor_pointer()
            .hover(|s| s.bg(rgb(0xdce5f5)))
            .child(title)
            .on_click(cx.listener(move |this, _, window, cx| this.command(command, window, cx)))
    }
}
impl Focusable for CodeEditor {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}
impl EntityInputHandler for CodeEditor {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let text = &self.document.buffer.text;
        let range = text.from_utf16(range);
        *adjusted = Some(text.to_utf16(range.clone()));
        Some(text.value[range].to_owned())
    }
    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let text = &self.document.buffer.text;
        Some(UTF16Selection {
            range: text.to_utf16(text.selection()),
            reversed: text.cursor < text.anchor,
        })
    }
    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        let text = &self.document.buffer.text;
        text.marked.clone().map(|r| text.to_utf16(r))
    }
    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.document.buffer.text.marked = None;
        cx.notify();
    }
    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        value: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.pending.is_some() || self.saving {
            return;
        }
        let range = range.map(|r| self.document.buffer.text.from_utf16(r));
        self.document.buffer.replace(range, value);
        self.changed(cx);
    }
    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        value: &str,
        selected: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.pending.is_some() || self.saving {
            return;
        }
        let buffer = &mut self.document.buffer;
        let range = range
            .map(|r| buffer.text.from_utf16(r))
            .or(buffer.text.marked.clone())
            .unwrap_or_else(|| buffer.text.selection());
        let start = range.start;
        buffer.replace(Some(range), value);
        buffer.text.marked = (!value.is_empty()).then_some(start..start + value.len());
        if let Some(selected) = selected {
            let fragment = Text::new(value);
            buffer.text.anchor = start + fragment.utf8(selected.start);
            buffer.text.cursor = start + fragment.utf8(selected.end);
        }
        self.changed(cx);
    }
    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        _: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let bounds = self.bounds?;
        let range = self.document.buffer.text.from_utf16(range);
        let row = self
            .layout
            .iter()
            .find(|row| row.row.range.contains(&range.start) || row.row.range.end == range.start)?;
        let x = row.line.x_for_index(range.start - row.row.range.start);
        Some(Bounds::new(
            point(
                bounds.left() + px(64.) + x - self.left,
                bounds.top() + row.y,
            ),
            size(px(2.), px(self.font_size + 8.)),
        ))
    }
    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        Some(self.document.buffer.text.utf16(self.index(point)))
    }
}
impl Render for CodeEditor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let is_json = self.document.path.extension().is_some_and(|ext| {
            ext.eq_ignore_ascii_case("json") || ext.eq_ignore_ascii_case("ipynb")
        });
        if is_json && self.document.buffer.text.value.len() <= 1024 * 1024 {
            let hash = explorer::recovery::fingerprint(self.document.buffer.text.value.as_bytes());
            if self.json_checked != Some(hash) {
                self.json_checked = Some(hash);
                self.json_issue =
                    crate::json_tools::validate(&self.document.buffer.text.value).err();
            }
        }
        window.set_window_title(&format!(
            "{}{} — Text editor · Explorer",
            if self.document.dirty() { "● " } else { "" },
            self.document
                .path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
        ));
        let text = &self.document.buffer.text;
        let line = text.value[..text.cursor]
            .chars()
            .filter(|c| *c == '\n')
            .count()
            + 1;
        let column = text.value[self.document.buffer.line_range().start..text.cursor]
            .chars()
            .count()
            + 1;
        let ending = match self.document.newline {
            "\r\n" => "CRLF",
            "\r" => "CR",
            _ => "LF",
        };
        let status = format!(
            "Ln {line}, Col {column}  ·  {}  ·  {ending}  ·  {}{}",
            self.document.encoding.label(),
            self.document.path.display(),
            if self.saving { "  ·  Saving…" } else { "" }
        );
        let entity = cx.entity();
        let painter = entity.clone();
        let focused = self.focus.is_focused(window);
        div()
            .id("code-editor")
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(0xffffff))
            .text_color(rgb(0x253047))
            .font_family("Menlo")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key))
            .on_action(cx.listener(|this, _: &crate::Quit, window, cx| {
                this.command(Command::Quit, window, cx)
            }))
            .on_action(cx.listener(|this, _: &crate::CopyFiles, window, cx| {
                let input = [this.query.clone(), this.replacement.clone()]
                    .into_iter()
                    .find(|input| input.read(cx).focus.is_focused(window));
                let value = if let Some(input) = input {
                    let text = &input.read(cx).text;
                    text.value[text.selection()].to_owned()
                } else {
                    let text = &this.document.buffer.text;
                    text.value[text.selection()].to_owned()
                };
                cx.write_to_clipboard(ClipboardItem::new_string(value));
            }))
            .on_action(cx.listener(|this, _: &crate::PasteFiles, window, cx| {
                if this.pending.is_none() && !this.saving {
                    if let Some(text) = cx.read_from_clipboard().and_then(|i| i.text()) {
                        let input = [this.query.clone(), this.replacement.clone()]
                            .into_iter()
                            .find(|input| input.read(cx).focus.is_focused(window));
                        if let Some(input) = input {
                            input.update(cx, |input, cx| {
                                input.text.replace(None, &text);
                                cx.notify();
                            });
                        } else {
                            this.document.buffer.replace(None, &text);
                            this.changed(cx);
                        }
                    }
                }
            }))
            .on_action(cx.listener(|this, _: &crate::UndoFiles, window, cx| {
                if this.focus.is_focused(window) {
                    this.command(Command::Undo, window, cx);
                }
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .py_2()
                    .bg(rgb(0xf5f7fb))
                    .border_b_1()
                    .border_color(rgb(0xe1e6ef))
                    .child(self.button("Save", Command::Save, cx))
                    .child(self.button("Save As…", Command::SaveAs, cx))
                    .child(self.button("Find / Replace", Command::Find, cx))
                    .child(self.button("Undo", Command::Undo, cx))
                    .child(self.button("Redo", Command::Redo, cx))
                    .child(self.button(
                        if self.wrap { "Wrap: On" } else { "Wrap: Off" },
                        Command::Wrap,
                        cx,
                    ))
                    .child(self.button("Reload", Command::Reload, cx))
                    .child(self.button("A−", Command::Smaller, cx))
                    .child(self.button("A+", Command::Larger, cx)),
            )
            .when(self.find, |d| {
                d.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .px_3()
                        .py_2()
                        .bg(rgb(0xf5f7fb))
                        .child(div().w(px(230.)).child(self.query.clone()))
                        .child(self.button("Next", Command::Next, cx))
                        .child(div().w(px(230.)).child(self.replacement.clone()))
                        .child(self.button("Replace", Command::Replace, cx))
                        .child(self.button("Replace All", Command::ReplaceAll, cx)),
                )
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .py_1()
                    .bg(rgb(0xf5f7fb))
                    .child(div().w(px(130.)).child(self.goto.clone()))
                    .child(self.button("Go to line", Command::GoTo, cx))
                    .child(self.button("Recover documents…", Command::Recovery, cx))
                    .when(is_json, |d| {
                        d.child(self.button("Validate JSON", Command::ValidateJson, cx))
                            .child(self.button("Format JSON", Command::FormatJson, cx))
                    })
                    .when_some(self.json_issue.as_ref(), |d, issue| {
                        d.child(format!("JSON error at {}:{}", issue.line, issue.column))
                    }),
            )
            .when_some(self.notice.clone(), |d, notice| {
                d.child(
                    div()
                        .px_3()
                        .py_1()
                        .text_size(px(12.))
                        .bg(rgb(0xfff3d9))
                        .child(notice),
                )
            })
            .when_some(self.pending, |d, pending| {
                d.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_3()
                        .p_3()
                        .bg(rgb(0xffe8bf))
                        .text_size(px(13.))
                        .child(if pending == Pending::Reload {
                            "Discard unsaved changes and reload?"
                        } else {
                            "Save changes before closing?"
                        })
                        .when(pending != Pending::Reload, |d| {
                            d.child(self.button("Save changes", Command::Save, cx))
                                .child(self.button("Save copy…", Command::SaveAs, cx))
                        })
                        .child(self.button(
                            if pending == Pending::Reload {
                                "Discard and reload"
                            } else {
                                "Discard changes"
                            },
                            Command::Discard,
                            cx,
                        ))
                        .child(self.button("Cancel", Command::Cancel, cx)),
                )
            })
            .child(
                div()
                    .id("editor-surface")
                    .debug_selector(|| "editor-surface".to_owned())
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .cursor(CursorStyle::IBeam)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, e: &MouseDownEvent, window, cx| {
                            if this.pending.is_some() || this.saving {
                                return;
                            }
                            if let Some(bounds) = this.bounds {
                                if let Some(bar) = scrollbar(
                                    bounds,
                                    this.total_rows,
                                    px(this.font_size + 8.),
                                    this.scroll_y,
                                ) {
                                    if bar.track.contains(&e.position) {
                                        this.scrollbar_drag = Some(ScrollDrag {
                                            axis: ScrollAxis::Vertical,
                                            grab: if bar.thumb.contains(&e.position) {
                                                e.position.y - bar.thumb.top()
                                            } else {
                                                bar.thumb.size.height / 2.
                                            },
                                        });
                                        this.drag_scrollbar(e.position);
                                        cx.stop_propagation();
                                        cx.notify();
                                        return;
                                    }
                                }
                                if let Some(bar) =
                                    horizontal_scrollbar(bounds, this.content_width, this.left)
                                {
                                    if bar.track.contains(&e.position) {
                                        this.scrollbar_drag = Some(ScrollDrag {
                                            axis: ScrollAxis::Horizontal,
                                            grab: if bar.thumb.contains(&e.position) {
                                                e.position.x - bar.thumb.left()
                                            } else {
                                                bar.thumb.size.width / 2.
                                            },
                                        });
                                        this.drag_scrollbar(e.position);
                                        cx.stop_propagation();
                                        cx.notify();
                                        return;
                                    }
                                }
                                if e.position.y >= bounds.bottom() {
                                    cx.stop_propagation();
                                    return;
                                }
                            }
                            this.focus.focus(window);
                            let index = this.document.buffer.text.boundary(this.index(e.position));
                            this.document.buffer.text.cursor = index;
                            if !e.modifiers.shift {
                                this.document.buffer.text.anchor = index;
                            }
                            if e.click_count >= 2 {
                                let value = &this.document.buffer.text.value;
                                let start = value[..index]
                                    .char_indices()
                                    .rev()
                                    .take_while(|(_, c)| c.is_alphanumeric() || *c == '_')
                                    .last()
                                    .map_or(index, |(i, _)| i);
                                let end = value[index..]
                                    .char_indices()
                                    .take_while(|(_, c)| c.is_alphanumeric() || *c == '_')
                                    .last()
                                    .map_or(index, |(i, c)| index + i + c.len_utf8());
                                this.document.buffer.text.anchor = start;
                                this.document.buffer.text.cursor = end;
                            }
                            this.dragging = true;
                            cx.stop_propagation();
                            cx.notify();
                        }),
                    )
                    .on_mouse_move(cx.listener(|this, e: &MouseMoveEvent, _, cx| {
                        if this.scrollbar_drag.is_some() {
                            this.drag_scrollbar(e.position);
                            cx.notify();
                        } else if this.dragging {
                            this.document.buffer.text.cursor =
                                this.document.buffer.text.boundary(this.index(e.position));
                            cx.notify();
                        }
                    }))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|this, _, _, _| {
                            this.dragging = false;
                            this.scrollbar_drag = None;
                        }),
                    )
                    .on_mouse_up_out(
                        MouseButton::Left,
                        cx.listener(|this, _, _, _| {
                            this.dragging = false;
                            this.scrollbar_drag = None;
                        }),
                    )
                    .on_scroll_wheel(cx.listener(|this, e: &ScrollWheelEvent, _, cx| {
                        let mut delta = e.delta.pixel_delta(px(this.font_size + 8.));
                        if e.modifiers.shift {
                            delta.x = if delta.x != px(0.) { delta.x } else { delta.y };
                            delta.y = px(0.);
                        }
                        this.set_scroll_y(this.scroll_y - delta.y);
                        this.set_scroll_x(this.left - delta.x);
                        this.reveal = false;
                        cx.stop_propagation();
                        cx.notify();
                    }))
                    .child(
                        canvas(
                            move |bounds, window, cx| {
                                let bounds = text_viewport(bounds);
                                let editor = entity.read(cx);
                                let height = px(editor.font_size + 8.);
                                let count = (bounds.size.height / height).floor().max(1.) as usize;
                                let columns = editor.wrap.then(|| {
                                    (f32::from(bounds.size.width - px(76. + SCROLLBAR_WIDTH))
                                        / (editor.font_size * 0.62))
                                        .floor()
                                        .max(1.) as usize
                                });
                                let rows = rows(&editor.document.buffer.text.value, columns);
                                let style = window.text_style();
                                let mut hasher = std::collections::hash_map::DefaultHasher::new();
                                editor.document.buffer.text.value.hash(&mut hasher);
                                editor.font_size.to_bits().hash(&mut hasher);
                                let width_key = hasher.finish();
                                let content_width = if editor.wrap {
                                    px(0.)
                                } else if let Some((_, width)) =
                                    editor.width_cache.filter(|(key, _)| *key == width_key)
                                {
                                    width
                                } else {
                                    let mut widest = px(0.);
                                    let mut seen = std::collections::HashSet::new();
                                    for row in &rows {
                                        let source =
                                            &editor.document.buffer.text.value[row.range.clone()];
                                        if source.is_empty() || !seen.insert(source) {
                                            continue;
                                        }
                                        let run = TextRun {
                                            len: source.len(),
                                            font: style.font(),
                                            color: style.color,
                                            background_color: None,
                                            underline: None,
                                            strikethrough: None,
                                        };
                                        widest = widest.max(
                                            window
                                                .text_system()
                                                .shape_line(
                                                    source.to_owned().into(),
                                                    px(editor.font_size),
                                                    &[run],
                                                    None,
                                                )
                                                .width,
                                        );
                                    }
                                    widest
                                };
                                let max_scroll_x =
                                    horizontal_scrollbar(bounds, content_width, editor.left)
                                        .map_or(px(0.), |bar| bar.max_scroll);
                                let total_rows = rows.len();
                                let max_scroll =
                                    (height * total_rows as f32 - bounds.size.height).max(px(0.));
                                let cursor = editor.document.buffer.text.cursor;
                                let mut scroll_y = editor.scroll_y.clamp(px(0.), max_scroll);
                                if editor.reveal {
                                    if let Some(index) = rows.iter().position(|row| {
                                        cursor >= row.range.start && cursor <= row.range.end
                                    }) {
                                        let caret_top = height * index as f32;
                                        if caret_top < scroll_y {
                                            scroll_y = caret_top;
                                        } else if caret_top + height > scroll_y + bounds.size.height
                                        {
                                            scroll_y = caret_top + height - bounds.size.height;
                                        }
                                    }
                                }
                                scroll_y = scroll_y.clamp(px(0.), max_scroll);
                                let top = (scroll_y / height).floor() as usize;
                                let fraction = scroll_y - height * top as f32;
                                let mut painted = Vec::new();
                                let mut left = editor.left.clamp(px(0.), max_scroll_x);
                                for (index, row) in
                                    rows.into_iter().skip(top).take(count + 2).enumerate()
                                {
                                    let source =
                                        &editor.document.buffer.text.value[row.range.clone()];
                                    let text: SharedString = source.to_owned().into();
                                    let runs = syntax_runs(
                                        source,
                                        style.font(),
                                        editor
                                            .document
                                            .path
                                            .extension()
                                            .and_then(|e| e.to_str())
                                            .unwrap_or(""),
                                    );
                                    let line = window.text_system().shape_line(
                                        text,
                                        px(editor.font_size),
                                        &runs,
                                        None,
                                    );
                                    if editor.reveal
                                        && cursor >= row.range.start
                                        && cursor <= row.range.end
                                        && !editor.wrap
                                    {
                                        let x = line.x_for_index(cursor - row.range.start);
                                        let width = (bounds.size.width - px(84. + SCROLLBAR_WIDTH))
                                            .max(px(1.));
                                        if x < left {
                                            left = x;
                                        } else if x > left + width {
                                            left = x - width;
                                        }
                                    }
                                    painted.push(PaintedRow {
                                        row,
                                        line,
                                        y: height * index as f32 - fraction,
                                    });
                                }
                                (
                                    painted,
                                    scroll_y,
                                    left.clamp(px(0.), max_scroll_x),
                                    count,
                                    height,
                                    total_rows,
                                    bounds,
                                    content_width,
                                    width_key,
                                )
                            },
                            move |_surface,
                                  (
                                painted,
                                scroll_y,
                                left,
                                count,
                                height,
                                total_rows,
                                bounds,
                                content_width,
                                width_key,
                            ),
                                  window,
                                  cx| {
                                let editor = painter.read(cx);
                                let focus = editor.focus.clone();
                                let selection = editor.document.buffer.text.selection();
                                let cursor = editor.document.buffer.text.cursor;
                                let marked = editor.document.buffer.text.marked.clone();
                                let json_error_line =
                                    editor.json_issue.as_ref().map(|issue| issue.line);
                                let scrollbar_dragging = editor.scrollbar_drag.is_some();
                                if scrollbar_dragging {
                                    let weak = painter.downgrade();
                                    window.on_mouse_event(
                                        move |event: &MouseMoveEvent, phase, _, cx| {
                                            if phase != DispatchPhase::Capture {
                                                return;
                                            }
                                            let handled = weak
                                                .update(cx, |editor, cx| {
                                                    if editor.scrollbar_drag.is_none() {
                                                        return false;
                                                    }
                                                    if event.pressed_button
                                                        == Some(MouseButton::Left)
                                                    {
                                                        editor.drag_scrollbar(event.position);
                                                    } else {
                                                        editor.scrollbar_drag = None;
                                                    }
                                                    cx.notify();
                                                    true
                                                })
                                                .unwrap_or(false);
                                            if handled {
                                                cx.stop_propagation();
                                            }
                                        },
                                    );
                                    let weak = painter.downgrade();
                                    window.on_mouse_event(
                                        move |event: &MouseUpEvent, phase, _, cx| {
                                            if phase != DispatchPhase::Capture
                                                || event.button != MouseButton::Left
                                            {
                                                return;
                                            }
                                            let handled = weak
                                                .update(cx, |editor, cx| {
                                                    let active =
                                                        editor.scrollbar_drag.take().is_some();
                                                    if active {
                                                        cx.notify();
                                                    }
                                                    active
                                                })
                                                .unwrap_or(false);
                                            if handled {
                                                cx.stop_propagation();
                                            }
                                        },
                                    );
                                }
                                window.handle_input(
                                    &focus,
                                    ElementInputHandler::new(bounds, painter.clone()),
                                    cx,
                                );
                                window.paint_quad(fill(
                                    Bounds::new(bounds.origin, size(px(54.), bounds.size.height)),
                                    rgb(0xf5f7fb),
                                ));
                                for row in &painted {
                                    if json_error_line == Some(row.row.line) {
                                        window.paint_quad(fill(
                                            Bounds::new(
                                                point(bounds.left(), bounds.top() + row.y),
                                                size(bounds.size.width, height),
                                            ),
                                            rgba(0xffdddd88),
                                        ));
                                    }
                                    let origin =
                                        point(bounds.left() + px(64.) - left, bounds.top() + row.y);
                                    if row.row.first {
                                        let label: SharedString = row.row.line.to_string().into();
                                        let run = TextRun {
                                            len: label.len(),
                                            font: window.text_style().font(),
                                            color: rgb(0x8c96a9).into(),
                                            background_color: None,
                                            underline: None,
                                            strikethrough: None,
                                        };
                                        let number = window.text_system().shape_line(
                                            label,
                                            px(11.),
                                            &[run],
                                            None,
                                        );
                                        let _ = number.paint(
                                            point(bounds.left() + px(45.) - number.width, origin.y),
                                            height,
                                            window,
                                            cx,
                                        );
                                    }
                                    window.with_content_mask(
                                        Some(ContentMask {
                                            bounds: Bounds::new(
                                                point(bounds.left() + px(54.), bounds.top()),
                                                size(
                                                    (bounds.size.width - px(54. + SCROLLBAR_WIDTH))
                                                        .max(px(0.)),
                                                    bounds.size.height,
                                                ),
                                            ),
                                        }),
                                        |window| {
                                            let start = selection.start.max(row.row.range.start);
                                            let end = selection.end.min(row.row.range.end);
                                            if start <= end
                                                && !selection.is_empty()
                                                && selection.start <= row.row.range.end
                                                && selection.end >= row.row.range.start
                                            {
                                                let a = row
                                                    .line
                                                    .x_for_index(start - row.row.range.start);
                                                let b =
                                                    row.line.x_for_index(end - row.row.range.start);
                                                window.paint_quad(fill(
                                                    Bounds::new(
                                                        point(origin.x + a, origin.y),
                                                        size((b - a).max(px(3.)), height),
                                                    ),
                                                    rgba(0x367cf84d),
                                                ));
                                            }
                                            let _ = row.line.paint(origin, height, window, cx);
                                            if focused
                                                && selection.is_empty()
                                                && cursor >= row.row.range.start
                                                && cursor <= row.row.range.end
                                            {
                                                let x = row
                                                    .line
                                                    .x_for_index(cursor - row.row.range.start);
                                                window.paint_quad(fill(
                                                    Bounds::new(
                                                        point(origin.x + x, origin.y + px(2.)),
                                                        size(px(1.5), height - px(4.)),
                                                    ),
                                                    rgb(0x286ee8),
                                                ));
                                            }
                                            if let Some(marked) = &marked {
                                                let a = marked.start.max(row.row.range.start);
                                                let b = marked.end.min(row.row.range.end);
                                                if a < b {
                                                    window.paint_quad(fill(
                                                        Bounds::new(
                                                            point(
                                                                origin.x
                                                                    + row.line.x_for_index(
                                                                        a - row.row.range.start,
                                                                    ),
                                                                origin.y + height - px(2.),
                                                            ),
                                                            size(
                                                                row.line.x_for_index(
                                                                    b - row.row.range.start,
                                                                ) - row.line.x_for_index(
                                                                    a - row.row.range.start,
                                                                ),
                                                                px(1.),
                                                            ),
                                                        ),
                                                        rgb(0x286ee8),
                                                    ));
                                                }
                                            }
                                        },
                                    );
                                }
                                if let Some(bar) = scrollbar(bounds, total_rows, height, scroll_y) {
                                    window.paint_quad(fill(bar.track, rgb(0xf1f3f7)));
                                    window.paint_quad(fill(
                                        bar.thumb,
                                        if scrollbar_dragging {
                                            rgb(0x73839b)
                                        } else {
                                            rgb(0xa6b0c0)
                                        },
                                    ));
                                }
                                window.paint_quad(fill(
                                    Bounds::new(
                                        point(bounds.left(), bounds.bottom()),
                                        size(bounds.size.width, px(SCROLLBAR_WIDTH)),
                                    ),
                                    rgb(0xf1f3f7),
                                ));
                                if let Some(bar) = horizontal_scrollbar(bounds, content_width, left)
                                {
                                    window.paint_quad(fill(bar.track, rgb(0xf1f3f7)));
                                    window.paint_quad(fill(
                                        bar.thumb,
                                        if scrollbar_dragging {
                                            rgb(0x73839b)
                                        } else {
                                            rgb(0xa6b0c0)
                                        },
                                    ));
                                }
                                painter.update(cx, |editor, _| {
                                    editor.layout = painted;
                                    editor.bounds = Some(bounds);
                                    editor.scroll_y = scroll_y;
                                    editor.total_rows = total_rows;
                                    editor.left = left;
                                    editor.content_width = content_width;
                                    if !editor.wrap {
                                        editor.width_cache = Some((width_key, content_width));
                                    }
                                    editor.viewport = count;
                                    editor.reveal = false;
                                });
                            },
                        )
                        .size_full(),
                    ),
            )
            .child(
                div()
                    .px_3()
                    .py_2()
                    .text_size(px(11.))
                    .bg(rgb(0xf5f7fb))
                    .child(status),
            )
    }
}
impl Drop for CodeEditor {
    fn drop(&mut self) {
        if self.document.dirty() && !self.discard_recovery {
            if let Err(error) = self.recovery.save(&self.document.snapshot()) {
                eprintln!("Could not save final editor recovery: {error}");
            }
        }
    }
}
fn syntax_runs(source: &str, font: Font, extension: &str) -> Vec<TextRun> {
    let plain = matches!(
        extension.to_ascii_lowercase().as_str(),
        "txt" | "text" | "log" | "csv" | "tsv" | "md" | "markdown"
    );
    let mut runs = Vec::new();
    let mut i = 0;
    while i < source.len() {
        let start = i;
        let c = source[i..].chars().next().unwrap();
        let mut color = 0x253047;
        if !plain && (source[i..].starts_with("//") || c == '#') {
            i = source.len();
            color = 0x84906f;
        } else if !plain && matches!(c, '\"' | '\'' | '`') {
            i += c.len_utf8();
            let mut escaped = false;
            while i < source.len() {
                let next = source[i..].chars().next().unwrap();
                i += next.len_utf8();
                if next == c && !escaped {
                    break;
                }
                escaped = next == '\\' && !escaped;
            }
            color = 0xa34537;
        } else if !plain && (c.is_alphanumeric() || c == '_') {
            i += c.len_utf8();
            while i < source.len() {
                let next = source[i..].chars().next().unwrap();
                if !(next.is_alphanumeric() || next == '_') {
                    break;
                }
                i += next.len_utf8();
            }
            let token = &source[start..i];
            if c.is_ascii_digit() {
                color = 0x1b70ab;
            } else if matches!(
                token,
                "fn" | "let"
                    | "mut"
                    | "pub"
                    | "use"
                    | "mod"
                    | "impl"
                    | "struct"
                    | "enum"
                    | "trait"
                    | "match"
                    | "self"
                    | "Self"
                    | "const"
                    | "static"
                    | "async"
                    | "await"
                    | "return"
                    | "if"
                    | "else"
                    | "for"
                    | "while"
                    | "loop"
                    | "break"
                    | "continue"
                    | "class"
                    | "def"
                    | "import"
                    | "from"
                    | "as"
                    | "with"
                    | "try"
                    | "except"
                    | "finally"
                    | "in"
                    | "is"
                    | "not"
                    | "and"
                    | "or"
                    | "True"
                    | "False"
                    | "None"
                    | "function"
                    | "var"
                    | "new"
                    | "this"
                    | "export"
                    | "default"
                    | "extends"
                    | "interface"
                    | "type"
                    | "public"
                    | "private"
                    | "void"
                    | "int"
                    | "float"
                    | "double"
                    | "bool"
                    | "string"
                    | "String"
                    | "switch"
                    | "case"
                    | "throw"
                    | "catch"
                    | "package"
                    | "func"
                    | "true"
                    | "false"
                    | "null"
                    | "nil"
            ) {
                color = 0x8550ac;
            }
        } else {
            i += c.len_utf8();
        }
        runs.push(TextRun {
            len: i - start,
            font: font.clone(),
            color: rgb(color).into(),
            background_color: None,
            underline: None,
            strikethrough: None,
        });
    }
    runs
}
pub fn review_quit(cx: &mut App) -> Option<AnyWindowHandle> {
    for any in cx.windows() {
        if let Some(handle) = any.downcast::<CodeEditor>() {
            if handle.read(cx).is_ok_and(|editor| editor.document.dirty()) {
                if handle
                    .update(cx, |editor, _, cx| {
                        editor.pending = Some(Pending::Quit);
                        cx.notify();
                    })
                    .is_ok()
                {
                    return Some(any);
                }
            }
        }
    }
    None
}
pub fn clear_quit_prompts(cx: &mut App) {
    for any in cx.windows() {
        if let Some(handle) = any.downcast::<CodeEditor>() {
            let _ = handle.update(cx, |editor, _, cx| {
                if editor.pending == Some(Pending::Quit) {
                    editor.pending = None;
                    cx.notify();
                }
            });
        }
    }
}
