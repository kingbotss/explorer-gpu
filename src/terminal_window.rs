// Built-in Rust/GPUI terminal tabs. Every tab owns a separate PTY.
use explorer::{
    terminal::{
        self, Screen, Style,
        pty::{Event, Session},
    },
    text::Text,
};
use gpui::{prelude::*, *};
use std::{
    io,
    ops::Range,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Pending {
    Close,
    HostClose,
    Quit,
}
pub(crate) enum TerminalEvent {
    New(PathBuf),
    DirectoryChanged(PathBuf),
    EndAll,
    Close,
    Changed,
    Cancelled,
}
impl EventEmitter<TerminalEvent> for TerminalWindow {}
struct Run {
    line: ShapedLine,
    origin: Point<Pixels>,
    bounds: Bounds<Pixels>,
    style: Style,
}
struct Frame {
    runs: Vec<Run>,
    cursor: Option<Bounds<Pixels>>,
    selected: Vec<Bounds<Pixels>>,
    track: Option<(Bounds<Pixels>, Bounds<Pixels>)>,
    composition: Option<(ShapedLine, Point<Pixels>)>,
}
pub(crate) struct TerminalWindow {
    embedded: bool,
    poll_task: Task<()>,
    session: Session,
    directory: PathBuf,
    screen: Screen,
    alive: bool,
    ending: bool,
    exit: Option<i32>,
    pending: Option<Pending>,
    focus: FocusHandle,
    bounds: Option<Bounds<Pixels>>,
    cell: Pixels,
    height: Pixels,
    font_size: f32,
    offset: usize,
    remainder: f32,
    selection: Option<((usize, usize), (usize, usize))>,
    dragging: bool,
    scroll_drag: bool,
    composition: Text,
    notice: String,
    blink: bool,
    last_blink: Instant,
}
pub fn create(
    path: &Path,
    window: &mut Window,
    cx: &mut App,
) -> io::Result<Entity<TerminalWindow>> {
    #[cfg(not(test))]
    crate::editor_quit::install(cx)?;
    #[cfg(not(test))]
    let session = Session::spawn(path, 100, 30)?;
    #[cfg(test)]
    let session = {
        let mut command = std::process::Command::new("/bin/sh");
        command
            .args(["-i"])
            .env("ENV", "/dev/null")
            .env("HISTFILE", "/dev/null")
            .env_remove("BASH_ENV");
        Session::spawn_program(path, 100, 30, command)?
    };
    Ok(cx.new(|cx| TerminalWindow::build(session, true, window, cx)))
}

impl TerminalWindow {
    pub(crate) fn session_id(&self) -> u64 {
        self.session.id
    }
    pub(crate) fn directory(&self) -> &Path {
        &self.directory
    }
    pub(crate) fn current_directory(&self) -> PathBuf {
        self.session.current_directory()
    }
    pub(crate) fn focus_handle(&self) -> FocusHandle {
        self.focus.clone()
    }
    pub(crate) fn running(&self) -> bool {
        self.alive
    }
    pub(crate) fn request_close(&mut self, reason: Pending, cx: &mut Context<Self>) {
        if self.alive {
            if self.pending.is_none()
                || reason == Pending::Quit
                || (reason == Pending::HostClose && self.pending == Some(Pending::Close))
            {
                self.pending = Some(reason);
            }
            cx.notify();
        } else if reason == Pending::Close {
            cx.emit(TerminalEvent::Close);
        }
    }
    pub(crate) fn clear_quit(&mut self, cx: &mut Context<Self>) {
        if self.pending == Some(Pending::Quit) && !self.ending {
            self.pending = None;
            cx.notify();
        }
    }
    #[cfg(test)]
    fn new(session: Session, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::build(session, false, window, cx)
    }
    fn build(
        session: Session,
        embedded: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        focus.focus(window);
        let weak = cx.weak_entity();
        if !embedded {
            window.on_window_should_close(cx, move |_, cx| {
                weak.update(cx, |this, cx| {
                    if this.pending == Some(Pending::Quit) || this.ending {
                        return false;
                    }
                    if this.alive {
                        this.pending = Some(Pending::Close);
                        cx.notify();
                        false
                    } else {
                        true
                    }
                })
                .unwrap_or(true)
            });
        }
        let poll_task = Self::poll_task(window, cx);
        let directory = session.current_directory();
        Self {
            embedded,
            poll_task,
            session,
            directory,
            screen: Screen::new(100, 30),
            alive: true,
            ending: false,
            exit: None,
            pending: None,
            focus,
            bounds: None,
            cell: px(8.4),
            height: px(21.),
            font_size: 14.,
            offset: 0,
            remainder: 0.,
            selection: None,
            dragging: false,
            scroll_drag: false,
            composition: Text::default(),
            notice: String::new(),
            blink: true,
            last_blink: Instant::now(),
        }
    }
    pub(crate) fn can_move(&self) -> bool {
        self.pending.is_none() && !self.ending
    }
    pub(crate) fn rebind(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Dropping the old task cancels its source-window polling. The PTY stays intact.
        self.poll_task = Self::poll_task(window, cx);
        self.bounds = None;
        self.dragging = false;
        self.scroll_drag = false;
        self.composition = Text::default();
        cx.notify();
    }
    fn poll_task(window: &Window, cx: &mut Context<Self>) -> Task<()> {
        cx.spawn_in(window, async move |this, cx| {
            loop {
                Timer::after(Duration::from_millis(20)).await;
                if this
                    .update_in(cx, |this, window, cx| this.poll(window, cx))
                    .is_err()
                {
                    break;
                }
            }
        })
    }
    fn poll(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let was_alive = self.alive;
        let directory = self.session.current_directory();
        let mut changed = directory != self.directory;
        if changed {
            self.directory = directory.clone();
            if self.embedded {
                cx.emit(TerminalEvent::DirectoryChanged(directory));
            }
        }
        let mut count = 0;
        let before = self.screen.scrolled;
        loop {
            match self.session.events.try_recv() {
                Ok(Event::Output(bytes)) => {
                    count += bytes.len();
                    let replies = self.screen.feed(&bytes);
                    if !replies.is_empty() {
                        if let Err(e) = self.session.write(replies) {
                            self.notice = e.to_string();
                        }
                    }
                    self.selection = None;
                    changed = true;
                }
                Ok(Event::Exited(code)) => {
                    self.alive = false;
                    self.exit = code;
                    self.ending = false;
                    changed = true;
                }
                Ok(Event::Error(e)) => {
                    self.notice = e;
                    changed = true;
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    if self.alive {
                        self.alive = false;
                        self.ending = false;
                        changed = true;
                    }
                    break;
                }
                Err(_) => break,
            }
            if count >= 512 * 1024 {
                break;
            }
        }
        if self.screen.scrolled < before {
            self.offset = 0;
        } else if self.offset > 0 {
            self.offset = self
                .offset
                .saturating_add((self.screen.scrolled - before) as usize)
                .min(self.screen.history_len());
        }
        if !self.alive {
            match self.pending.take() {
                Some(Pending::Close) => {
                    if self.embedded {
                        cx.emit(TerminalEvent::Close);
                    } else {
                        window.remove_window();
                    }
                    return;
                }
                Some(Pending::Quit) => crate::editor_quit::continue_review(cx),
                Some(Pending::HostClose) | None => {}
            }
            if was_alive && self.embedded {
                cx.emit(TerminalEvent::Changed);
            }
        }
        if self.last_blink.elapsed() >= Duration::from_millis(500) {
            self.last_blink = Instant::now();
            self.blink = !self.blink;
            if self.focus.is_focused(window) {
                changed = true;
            }
        }
        if changed {
            cx.notify();
        }
    }
    fn send(&mut self, bytes: Vec<u8>, cx: &mut Context<Self>) {
        if !self.alive || self.ending {
            return;
        }
        self.offset = 0;
        self.selection = None;
        self.blink = true;
        self.last_blink = Instant::now();
        if let Err(e) = self.session.write(bytes) {
            self.notice = e.to_string();
        }
        cx.notify();
    }
    fn paste(&mut self, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|i| i.text()) {
            let bytes = self.screen.paste(&text);
            self.send(bytes, cx);
        }
    }
    fn copy(&mut self, cx: &mut Context<Self>) {
        if let Some((a, b)) = self.selection {
            let text = self.screen.selected_text(a, b);
            if !text.is_empty() {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
            }
        }
    }
    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.embedded {
            self.request_close(Pending::Close, cx);
        } else if self.alive {
            self.pending = Some(Pending::Close);
            cx.notify();
        } else {
            window.remove_window();
        }
    }
    fn end(&mut self, cx: &mut Context<Self>) {
        if self.alive && !self.ending && self.pending.is_some() {
            self.ending = true;
            self.session.close();
            cx.notify();
        }
    }
    pub(crate) fn end_for(&mut self, reason: Pending, cx: &mut Context<Self>) {
        if self.alive {
            if self.pending != Some(Pending::Quit) {
                self.pending = Some(reason);
            }
            self.end(cx);
        }
    }
    fn end_all(&mut self, cx: &mut Context<Self>) {
        if self.ending || !self.alive {
            return;
        }
        match self.pending {
            Some(Pending::Quit) => crate::editor_quit::end_all_terminals(),
            Some(Pending::HostClose) if self.embedded => cx.emit(TerminalEvent::EndAll),
            _ => {}
        }
    }
    fn cancel(&mut self, cx: &mut Context<Self>) {
        if self.ending || self.pending.is_none() {
            return;
        }
        if self.pending == Some(Pending::Quit) {
            crate::editor_quit::cancel_review();
        }
        self.pending = None;
        if self.embedded {
            cx.emit(TerminalEvent::Cancelled);
        }
        cx.notify();
    }
    fn key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let k = &e.keystroke;
        let m = k.modifiers;
        if self.pending.is_some() {
            match k.key.as_str() {
                "escape" if !self.ending => self.cancel(cx),
                "enter" => self.end(cx),
                _ => {}
            }
            cx.stop_propagation();
            return;
        }
        if m.platform {
            match k.key.as_str() {
                "c" => self.copy(cx),
                "v" => self.paste(cx),
                "w" => self.close(window, cx),
                "q" => cx.quit(),
                "n" => {
                    cx.emit(TerminalEvent::New(self.session.current_directory()));
                }
                "a" => {
                    self.selection =
                        Some(((0, 0), (self.screen.total_lines() - 1, self.screen.cols)));
                    cx.notify();
                }
                "k" => {
                    self.screen.clear_history();
                    self.offset = 0;
                    self.selection = None;
                    cx.notify();
                }
                "+" | "=" => {
                    self.font_size = (self.font_size + 1.).min(28.);
                    cx.notify();
                }
                "-" => {
                    self.font_size = (self.font_size - 1.).max(10.);
                    cx.notify();
                }
                "0" => {
                    self.font_size = 14.;
                    cx.notify();
                }
                _ => return,
            }
            cx.stop_propagation();
            return;
        }
        if self.composition.marked.is_some() {
            return;
        }
        if let Some(bytes) = self.screen.key(&k.key, m.shift, m.control, m.alt) {
            self.send(bytes, cx);
            cx.stop_propagation();
        }
    }
    fn position(&self, p: Point<Pixels>) -> (usize, usize) {
        let Some(b) = self.bounds else {
            return (0, 0);
        };
        let x = ((p.x - b.left() - px(6.)) / self.cell).floor().max(0.) as usize;
        let row = ((p.y - b.top()) / self.height).floor().max(0.) as usize;
        let first = self.screen.history_len().saturating_sub(self.offset);
        (
            (first + row).min(self.screen.total_lines() - 1),
            x.min(self.screen.cols),
        )
    }
    fn scrollbar(&self) -> Option<(Bounds<Pixels>, Bounds<Pixels>)> {
        let b = self.bounds?;
        let history = self.screen.history_len();
        if history == 0 {
            return None;
        }
        let track = Bounds::new(
            point(b.right() - px(12.), b.top()),
            size(px(12.), b.size.height),
        );
        let height = (track.size.height * self.screen.rows as f32
            / (history + self.screen.rows) as f32)
            .max(px(24.))
            .min(track.size.height);
        let progress = (history - self.offset) as f32 / history as f32;
        let thumb = Bounds::new(
            point(
                track.left() + px(2.),
                track.top() + (track.size.height - height) * progress,
            ),
            size(px(8.), height),
        );
        Some((track, thumb))
    }
    fn drag_scroll(&mut self, p: Point<Pixels>, cx: &mut Context<Self>) {
        if let Some((track, thumb)) = self.scrollbar() {
            let range = track.size.height - thumb.size.height;
            if range > px(0.) {
                let progress = ((p.y - track.top() - thumb.size.height / 2.) / range).clamp(0., 1.);
                self.offset = ((1. - progress) * self.screen.history_len() as f32).round() as usize;
                cx.notify();
            }
        }
    }
    fn mouse_report(
        &mut self,
        p: Point<Pixels>,
        button: u8,
        release: bool,
        mods: Modifiers,
        cx: &mut Context<Self>,
    ) {
        let (y, x) = self.position(p);
        let y = y.saturating_sub(self.screen.history_len());
        let bytes = self.screen.mouse(
            button,
            x.min(self.screen.cols - 1),
            y.min(self.screen.rows - 1),
            release,
            mods.shift,
            mods.alt,
            mods.control,
        );
        self.send(bytes, cx);
    }
    fn frame(
        &mut self,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Frame {
        self.bounds = Some(bounds);
        self.height = px(self.font_size * 1.5);
        let font = window.text_style().font();
        let sample = window.text_system().shape_line(
            "M".into(),
            px(self.font_size),
            &[TextRun {
                len: 1,
                font: font.clone(),
                color: rgb(terminal::FG).into(),
                background_color: None,
                underline: None,
                strikethrough: None,
            }],
            None,
        );
        self.cell = sample.width.max(px(1.));
        let cols = ((bounds.size.width - px(24.)) / self.cell).floor().max(10.) as usize;
        let rows = (bounds.size.height / self.height).floor().max(2.) as usize;
        if (cols.clamp(10, 300), rows.clamp(2, 120)) != (self.screen.cols, self.screen.rows) {
            self.screen.resize(cols, rows);
            self.session.resize(self.screen.cols, self.screen.rows);
            self.offset = self.offset.min(self.screen.history_len());
            self.selection = None;
        }
        let first = self.screen.history_len().saturating_sub(self.offset);
        let mut runs = Vec::new();
        let mut selected = Vec::new();
        for row in 0..self.screen.rows {
            let index = first + row;
            let Some(line) = self.screen.line(index) else {
                continue;
            };
            let y = bounds.top() + self.height * row as f32;
            let mut col = 0;
            while col < line.cells.len() {
                let start = col;
                let style = line.cells[col].style;
                let mut value = String::new();
                while col < line.cells.len() && line.cells[col].style == style {
                    let c = &line.cells[col];
                    if c.width != 0 {
                        value.push_str(if c.text.is_empty() { " " } else { &c.text });
                    }
                    col += 1;
                }
                let fg = if style.inverse { style.bg } else { style.fg };
                let mut run_font = font.clone();
                if style.bold {
                    run_font.weight = FontWeight::BOLD;
                }
                if style.italic {
                    run_font.style = FontStyle::Italic;
                }
                let fg = if style.dim {
                    ((fg >> 16 & 255) * 2 / 3 << 16)
                        | ((fg >> 8 & 255) * 2 / 3 << 8)
                        | ((fg & 255) * 2 / 3)
                } else {
                    fg
                };
                let bg = if style.inverse { style.fg } else { style.bg };
                let line = window.text_system().shape_line(
                    value.clone().into(),
                    px(self.font_size),
                    &[TextRun {
                        len: value.len(),
                        font: run_font,
                        color: rgb(if style.hidden { bg } else { fg }).into(),
                        background_color: None,
                        underline: None,
                        strikethrough: None,
                    }],
                    None,
                );
                let origin = point(bounds.left() + px(6.) + self.cell * start as f32, y);
                runs.push(Run {
                    line,
                    origin,
                    bounds: Bounds::new(
                        origin,
                        size(self.cell * (col - start) as f32, self.height),
                    ),
                    style,
                });
            }
            if let Some((a, b)) = self.selection {
                let (a, b) = if a <= b { (a, b) } else { (b, a) };
                if index >= a.0 && index <= b.0 {
                    let start = if index == a.0 { a.1 } else { 0 };
                    let end = if index == b.0 { b.1 } else { self.screen.cols };
                    if end > start {
                        selected.push(Bounds::new(
                            point(bounds.left() + px(6.) + self.cell * start as f32, y),
                            size(self.cell * (end - start) as f32, self.height),
                        ));
                    }
                }
            }
        }
        let (x, y) = self.screen.cursor();
        let cursor = (self.offset == 0
            && self.screen.cursor_visible
            && self.alive
            && !self.ending
            && self.blink
            && self.focus.is_focused(window))
        .then(|| {
            Bounds::new(
                point(
                    bounds.left() + px(6.) + self.cell * x as f32,
                    bounds.top() + self.height * y as f32,
                ),
                size(px(2.), self.height),
            )
        });
        let composition = if !self.composition.value.is_empty() {
            let value = self.composition.value.clone();
            let line = window.text_system().shape_line(
                value.clone().into(),
                px(self.font_size),
                &[TextRun {
                    len: value.len(),
                    font,
                    color: rgb(0xffffff).into(),
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                }],
                None,
            );
            Some((
                line,
                point(
                    bounds.left() + px(6.) + self.cell * x as f32,
                    bounds.top() + self.height * y as f32,
                ),
            ))
        } else {
            None
        };
        Frame {
            runs,
            cursor,
            selected,
            track: self.scrollbar(),
            composition,
        }
    }
    fn button(id: &'static str, label: &str) -> Stateful<Div> {
        div()
            .id(id)
            .debug_selector(move || id.into())
            .px_3()
            .py_1()
            .rounded_md()
            .bg(rgb(0x30343a))
            .text_size(px(11.))
            .cursor_pointer()
            .child(label.to_owned())
    }
}
impl EntityInputHandler for TerminalWindow {
    fn text_for_range(
        &mut self,
        r: Range<usize>,
        adjusted: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let r = self.composition.from_utf16(r);
        *adjusted = Some(self.composition.to_utf16(r.clone()));
        Some(self.composition.value[r].into())
    }
    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.composition.to_utf16(self.composition.selection()),
            reversed: false,
        })
    }
    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.composition
            .marked
            .clone()
            .map(|r| self.composition.to_utf16(r))
    }
    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        let value = std::mem::take(&mut self.composition.value);
        self.composition = Text::default();
        if !value.is_empty() {
            self.send(value.into_bytes(), cx);
        }
        cx.notify();
    }
    fn replace_text_in_range(
        &mut self,
        r: Option<Range<usize>>,
        value: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.pending.is_some() || !self.alive {
            return;
        }
        let range = r
            .map(|r| self.composition.from_utf16(r))
            .or(self.composition.marked.clone());
        self.composition.replace(range, value);
        let value = std::mem::take(&mut self.composition.value);
        self.composition = Text::default();
        self.send(value.into_bytes(), cx);
    }
    fn replace_and_mark_text_in_range(
        &mut self,
        r: Option<Range<usize>>,
        value: &str,
        selected: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.pending.is_some() || !self.alive {
            return;
        }
        let r = r
            .map(|r| self.composition.from_utf16(r))
            .or(self.composition.marked.clone())
            .unwrap_or_else(|| self.composition.selection());
        let start = r.start;
        self.composition.replace(Some(r), value);
        self.composition.marked = Some(start..start + value.len());
        if let Some(r) = selected {
            let t = Text::new(value);
            self.composition.anchor = start + t.utf8(r.start);
            self.composition.cursor = start + t.utf8(r.end);
        }
        cx.notify();
    }
    fn bounds_for_range(
        &mut self,
        _: Range<usize>,
        _: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let b = self.bounds?;
        let (x, y) = self.screen.cursor();
        Some(Bounds::new(
            point(
                b.left() + px(6.) + self.cell * x as f32,
                b.top() + self.height * y as f32,
            ),
            size(self.cell, self.height),
        ))
    }
    fn character_index_for_point(
        &mut self,
        _: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        Some(self.composition.utf16(self.composition.cursor))
    }
}
impl Render for TerminalWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.embedded {
            window.set_window_title(&format!(
                "{} — Explorer Terminal",
                if self.screen.title.is_empty() {
                    self.directory.to_string_lossy().into_owned()
                } else {
                    self.screen.title.clone()
                }
            ));
        }
        let entity = cx.entity();
        let painter = entity.clone();
        let status = if self.ending {
            "Ending session…".into()
        } else if self.alive {
            format!(
                "Session #{} · {} · {} × {}",
                self.session.id,
                self.session.shell.display(),
                self.screen.cols,
                self.screen.rows
            )
        } else {
            format!(
                "Session #{} exited{}",
                self.session.id,
                self.exit.map(|n| format!(" ({n})")).unwrap_or_default()
            )
        };
        div()
            .id("builtin-terminal")
            .debug_selector(|| "builtin-terminal".into())
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(terminal::BG))
            .text_color(rgb(terminal::FG))
            .font_family("Menlo")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key))
            .on_action(cx.listener(|this, _: &crate::CopyFiles, _, cx| this.copy(cx)))
            .on_action(cx.listener(|this, _: &crate::PasteFiles, _, cx| this.paste(cx)))
            .on_action(cx.listener(|_, _: &crate::Quit, _, cx| cx.quit()))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .py_2()
                    .bg(rgb(0x24272c))
                    .flex_shrink_0()
                    .child(
                        Self::button("terminal-new-tab", "New terminal tab").on_click(cx.listener(
                            |this, _, _, cx| {
                                cx.emit(TerminalEvent::New(this.session.current_directory()));
                            },
                        )),
                    )
                    .child(
                        Self::button("terminal-copy", "Copy")
                            .on_click(cx.listener(|this, _, _, cx| this.copy(cx))),
                    )
                    .child(
                        Self::button("terminal-paste", "Paste")
                            .on_click(cx.listener(|this, _, _, cx| this.paste(cx))),
                    )
                    .child(
                        Self::button("terminal-clear", "Clear history").on_click(cx.listener(
                            |this, _, _, cx| {
                                this.screen.clear_history();
                                this.offset = 0;
                                this.selection = None;
                                cx.notify();
                            },
                        )),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .text_size(px(10.))
                            .child(self.directory.to_string_lossy().into_owned()),
                    ),
            )
            .child(
                div()
                    .id("terminal-surface")
                    .debug_selector(|| "terminal-surface".into())
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_hidden()
                    .cursor(CursorStyle::IBeam)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, e: &MouseDownEvent, window, cx| {
                            this.focus.focus(window);
                            if this.pending.is_some() {
                                return;
                            }
                            if this
                                .scrollbar()
                                .is_some_and(|(track, _)| track.contains(&e.position))
                            {
                                this.scroll_drag = true;
                                this.drag_scroll(e.position, cx);
                            } else if this.screen.mouse_mode != 0 && !e.modifiers.shift {
                                this.mouse_report(e.position, 0, false, e.modifiers, cx);
                            } else {
                                let position = this.position(e.position);
                                this.selection = Some((position, position));
                                this.dragging = true;
                                cx.notify();
                            }
                            cx.stop_propagation();
                        }),
                    )
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|this, e: &MouseUpEvent, _, cx| {
                            if this.screen.mouse_mode != 0
                                && !e.modifiers.shift
                                && !this.dragging
                                && !this.scroll_drag
                            {
                                this.mouse_report(e.position, 0, true, e.modifiers, cx);
                            }
                            this.dragging = false;
                            this.scroll_drag = false;
                            cx.notify();
                        }),
                    )
                    .on_mouse_move(cx.listener(|this, e: &MouseMoveEvent, _, cx| {
                        if e.pressed_button != Some(MouseButton::Left) {
                            this.dragging = false;
                            this.scroll_drag = false;
                            return;
                        }
                        if this.scroll_drag {
                            this.drag_scroll(e.position, cx);
                        } else if this.dragging {
                            let position = this.position(e.position);
                            if let Some((start, _)) = this.selection {
                                this.selection = Some((start, position));
                                cx.notify();
                            }
                        } else if matches!(this.screen.mouse_mode, 1002 | 1003)
                            && !e.modifiers.shift
                        {
                            this.mouse_report(e.position, 32, false, e.modifiers, cx);
                        }
                    }))
                    .on_scroll_wheel(cx.listener(|this, e: &ScrollWheelEvent, _, cx| {
                        let delta = e.delta.pixel_delta(this.height);
                        if this.screen.mouse_mode != 0 && !e.modifiers.shift {
                            this.mouse_report(
                                e.position,
                                if delta.y > px(0.) { 64 } else { 65 },
                                false,
                                e.modifiers,
                                cx,
                            );
                        } else {
                            this.remainder += f32::from(delta.y) / f32::from(this.height);
                            let rows = this.remainder.trunc() as isize;
                            this.remainder -= rows as f32;
                            this.offset = this
                                .offset
                                .saturating_add_signed(rows)
                                .min(this.screen.history_len());
                            cx.notify();
                        }
                        cx.stop_propagation();
                    }))
                    .child(
                        canvas(
                            move |bounds, window, cx| {
                                entity.update(cx, |this, cx| this.frame(bounds, window, cx))
                            },
                            move |bounds, frame: Frame, window, cx| {
                                let (focus, height) = {
                                    let terminal = painter.read(cx);
                                    (terminal.focus.clone(), terminal.height)
                                };
                                window.handle_input(
                                    &focus,
                                    ElementInputHandler::new(bounds, painter.clone()),
                                    cx,
                                );
                                window.with_content_mask(Some(ContentMask { bounds }), |window| {
                                    for run in frame.runs {
                                        let bg = if run.style.inverse {
                                            run.style.fg
                                        } else {
                                            run.style.bg
                                        };
                                        window.paint_quad(fill(run.bounds, rgb(bg)));
                                        let _ = run.line.paint(run.origin, height, window, cx);
                                        if run.style.underline {
                                            window.paint_quad(fill(
                                                Bounds::new(
                                                    point(
                                                        run.bounds.left(),
                                                        run.bounds.bottom() - px(2.),
                                                    ),
                                                    size(run.bounds.size.width, px(1.)),
                                                ),
                                                rgb(if run.style.inverse {
                                                    run.style.bg
                                                } else {
                                                    run.style.fg
                                                }),
                                            ));
                                        }
                                    }
                                    for b in frame.selected {
                                        window.paint_quad(fill(b, rgba(0x608ac060)));
                                    }
                                    if let Some(b) = frame.cursor {
                                        window.paint_quad(fill(b, rgb(0xf0f0f0)));
                                    }
                                    if let Some((line, p)) = frame.composition {
                                        window.paint_quad(fill(
                                            Bounds::new(p, size(line.width, height)),
                                            rgb(terminal::BG),
                                        ));
                                        let _ = line.paint(p, height, window, cx);
                                    }
                                    if let Some((track, thumb)) = frame.track {
                                        window.paint_quad(fill(track, rgb(0x24272c)));
                                        window.paint_quad(fill(thumb, rgb(0x717780)));
                                    }
                                });
                            },
                        )
                        .size_full(),
                    ),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .px_3()
                    .py_1()
                    .bg(rgb(0x24272c))
                    .text_size(px(10.))
                    .child(if self.notice.is_empty() {
                        status
                    } else {
                        self.notice.clone()
                    }),
            )
            .when_some(self.pending, |d, pending| {
                d.child(
                    div()
                        .absolute()
                        .inset_0()
                        .occlude()
                        .flex()
                        .items_center()
                        .justify_center()
                        .bg(rgba(0x00000088))
                        .child(
                            div()
                                .w(px(if pending==Pending::Close {360.} else {480.}))
                                .max_w(relative(0.95))
                                .p_5()
                                .rounded_lg()
                                .bg(rgb(0x292d33))
                                .text_size(px(13.))
                                .child(match pending {
                                    Pending::Quit => "End terminal sessions and quit Explorer?",
                                    Pending::HostClose => "End terminal sessions and close this window?",
                                    Pending::Close => "End this terminal session?",
                                })
                                .child(
                                    div()
                                        .mt_2()
                                        .text_size(px(11.))
                                        .child(match pending {
                                            Pending::Quit => "End all stops shell sessions in every Explorer window. Running commands may be interrupted.",
                                            Pending::HostClose => "End all stops shell sessions in both panes of this window, including hidden tabs. Running commands may be interrupted.",
                                            Pending::Close => "Running commands may be interrupted.",
                                        }),
                                )
                                .child(
                                    div()
                                        .mt_4()
                                        .flex()
                                        .flex_wrap()
                                        .gap_3()
                                        .child(
                                            Self::button(
                                                "terminal-confirm-close",
                                                if self.ending {
                                                    "Ending…"
                                                } else {
                                                    "End session"
                                                },
                                            )
                                            .on_click(cx.listener(|this, _, _, cx| this.end(cx))),
                                        )
                                        .when(!self.ending && pending!=Pending::Close, |d| {
                                            d.child(Self::button("terminal-end-all", if pending==Pending::Quit {"End all sessions and quit"} else {"End all sessions and close"})
                                                .on_click(cx.listener(|this,_,_,cx|this.end_all(cx))))
                                        })
                                        .when(!self.ending, |d| {
                                            d.child(
                                                Self::button("terminal-cancel-close", "Cancel")
                                                    .on_click(cx.listener(|this, _, _, cx| {
                                                        this.cancel(cx)
                                                    })),
                                            )
                                        }),
                                ),
                        ),
                )
            })
    }
}
pub fn review_quit(cx: &mut App) -> Option<AnyWindowHandle> {
    let all = crate::editor_quit::ending_all_terminals();
    let mut first = if all {
        crate::app::end_all_terminal_quit(cx)
    } else {
        crate::app::review_terminal_quit(cx)
    };
    if !all && first.is_some() {
        return first;
    }
    for any in cx.windows() {
        if let Some(window) = any.downcast::<TerminalWindow>() {
            if window.read(cx).is_ok_and(|t| t.alive) {
                let _ = window.update(cx, |t, _, cx| {
                    if all {
                        t.end_for(Pending::Quit, cx);
                    } else {
                        t.pending = Some(Pending::Quit);
                        cx.notify();
                    }
                });
                first.get_or_insert(any);
                if !all {
                    break;
                }
            }
        }
    }
    first
}
pub fn clear_quit_prompts(cx: &mut App) {
    crate::app::clear_terminal_quit_prompts(cx);
    for any in cx.windows() {
        if let Some(window) = any.downcast::<TerminalWindow>() {
            let _ = window.update(cx, |t, _, cx| {
                if t.pending == Some(Pending::Quit) && !t.ending {
                    t.pending = None;
                    cx.notify();
                }
            });
        }
    }
}
