// Archive browsing is a normal Explorer tab. File contents are previewed from
// private temporary copies; extraction always creates a new destination folder.
use crate::{
    icons::item_icon,
    input::{Input, InputEvent},
    native,
};
use explorer::{
    archive::{Catalog, Extraction, Member},
    fs,
    interaction::{RowClicks, TypeAhead},
};
use gpui::{prelude::*, *};
use std::{
    collections::HashSet,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};
enum Message {
    Loaded(std::io::Result<Catalog>),
    Extracted(std::io::Result<(PathBuf, usize)>),
    Preview(std::io::Result<(Extraction, PathBuf)>),
}
pub(crate) struct ArchiveBrowser {
    source: PathBuf,
    catalog: Option<Catalog>,
    directory: PathBuf,
    entries: Vec<Member>,
    selected: HashSet<PathBuf>,
    cursor: Option<usize>,
    anchor: Option<usize>,
    filter: Entity<Input>,
    dark: bool,
    focus: FocusHandle,
    scroll: UniformListScrollHandle,
    cancel: Arc<AtomicBool>,
    rx: Option<mpsc::Receiver<Message>>,
    notice: String,
    previews: Vec<Extraction>,
    clicks: RowClicks,
    type_ahead: TypeAhead,
    _subscriptions: Vec<Subscription>,
    descending: bool,
    sort: u8,
}
impl Drop for ArchiveBrowser {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}
impl ArchiveBrowser {
    pub(crate) fn rebind(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self._subscriptions = vec![Self::subscribe_filter(&self.filter, window, cx)];
    }
    fn subscribe_filter(
        filter: &Entity<Input>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Subscription {
        cx.subscribe_in(filter, window, |this, _, event, window, cx| match event {
            InputEvent::Changed => this.rebuild(cx),
            InputEvent::Cancel => {
                this.filter.update(cx, |input, cx| input.set("", cx));
                this.rebuild(cx);
                this.focus.focus(window);
            }
            InputEvent::Submit => this.focus.focus(window),
        })
    }

    pub fn new(source: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let filter = cx.new(|cx| Input::new("Filter archive folder…", cx));
        let subscription = Self::subscribe_filter(&filter, window, cx);
        let mut this = Self {
            source,
            catalog: None,
            directory: PathBuf::new(),
            entries: Vec::new(),
            selected: HashSet::new(),
            cursor: None,
            anchor: None,
            filter,
            dark: false,
            focus: cx.focus_handle(),
            scroll: UniformListScrollHandle::new(),
            cancel: Arc::new(AtomicBool::new(false)),
            rx: None,
            notice: "Reading archive…".into(),
            previews: Vec::new(),
            clicks: RowClicks::for_system(native::double_click_interval()),
            type_ahead: TypeAhead::default(),
            _subscriptions: vec![subscription],
            descending: false,
            sort: 0,
        };
        this.focus.focus(window);
        this.reload(cx);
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
    pub fn focus_handle(&self) -> FocusHandle {
        self.focus.clone()
    }
    pub fn busy(&self) -> bool {
        self.rx.is_some()
    }
    pub fn set_dark(&mut self, dark: bool, cx: &mut Context<Self>) {
        if self.dark != dark {
            self.dark = dark;
            cx.notify();
        }
    }
    fn reload(&mut self, cx: &mut Context<Self>) {
        if self.busy() {
            return;
        }
        let source = self.source.clone();
        self.cancel = Arc::new(AtomicBool::new(false));
        let cancel = self.cancel.clone();
        let (tx, rx) = mpsc::channel();
        self.rx = Some(rx);
        self.notice = "Reading archive…".into();
        std::thread::spawn(move || {
            let _ = tx.send(Message::Loaded(Catalog::read(&source, &cancel)));
        });
        cx.notify();
    }
    fn poll(&mut self, cx: &mut Context<Self>) {
        let message = self.rx.as_ref().and_then(|rx| rx.try_recv().ok());
        let Some(message) = message else {
            return;
        };
        self.rx = None;
        match message {
            Message::Loaded(result) => match result {
                Ok(catalog) => {
                    self.notice = format!(
                        "{} archive entries · Read-only · Extract files to edit",
                        catalog.members.len()
                    );
                    self.catalog = Some(catalog);
                    self.rebuild(cx);
                }
                Err(error) => self.notice = error.to_string(),
            },
            Message::Extracted(result) => match result {
                Ok((path, skipped)) => {
                    self.notice = format!(
                        "Extracted to {}{}",
                        path.display(),
                        if skipped > 0 {
                            format!(" · {skipped} links/special items skipped")
                        } else {
                            String::new()
                        }
                    );
                }
                Err(error) => self.notice = error.to_string(),
            },
            Message::Preview(result) => match result {
                Ok((extraction, path)) => {
                    match native::quick_look(&[path]) {
                        Ok(()) => {
                            self.notice =
                                "Previewing a temporary copy. Extract the file to edit it.".into()
                        }
                        Err(error) => self.notice = error.to_string(),
                    }
                    self.previews.push(extraction);
                }
                Err(error) => self.notice = error.to_string(),
            },
        }
        cx.notify();
    }
    fn rebuild(&mut self, cx: &mut Context<Self>) {
        let query = self.filter.read(cx).value().to_lowercase();
        self.entries = self
            .catalog
            .as_ref()
            .map(|c| c.children(&self.directory))
            .unwrap_or_default()
            .into_iter()
            .filter(|e| {
                e.path
                    .file_name()
                    .is_some_and(|n| n.to_string_lossy().to_lowercase().contains(&query))
            })
            .collect();
        self.entries.sort_by(|a, b| {
            b.directory.cmp(&a.directory).then_with(|| {
                let order = match self.sort {
                    1 => a.modified.cmp(&b.modified),
                    2 => a.bytes.cmp(&b.bytes),
                    _ => a
                        .path
                        .file_name()
                        .map(|s| s.to_string_lossy().to_lowercase())
                        .cmp(
                            &b.path
                                .file_name()
                                .map(|s| s.to_string_lossy().to_lowercase()),
                        ),
                };
                if self.descending {
                    order.reverse()
                } else {
                    order
                }
            })
        });
        self.selected
            .retain(|p| self.entries.iter().any(|e| e.path == *p));
        self.cursor = None;
        self.anchor = None;
        self.scroll = UniformListScrollHandle::new();
        cx.notify();
    }
    fn navigate(&mut self, directory: PathBuf, cx: &mut Context<Self>) {
        self.directory = directory;
        self.selected.clear();
        self.clicks.clear();
        self.type_ahead.clear();
        self.filter.update(cx, |input, cx| input.set("", cx));
        self.rebuild(cx);
    }
    fn select(&mut self, index: usize, modifiers: Modifiers, cx: &mut Context<Self>) {
        let Some(e) = self.entries.get(index) else {
            return;
        };
        let path = e.path.clone();
        if modifiers.shift {
            let anchor = self.anchor.unwrap_or(index);
            if !modifiers.platform {
                self.selected.clear();
            }
            for i in anchor.min(index)..=anchor.max(index) {
                self.selected.insert(self.entries[i].path.clone());
            }
        } else if modifiers.platform {
            if !self.selected.remove(&path) {
                self.selected.insert(path);
            }
            self.anchor = Some(index);
        } else {
            self.selected = HashSet::from([path]);
            self.anchor = Some(index);
        }
        self.cursor = Some(index);
        cx.notify();
    }
    fn activate(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(e) = self.entries.get(index).cloned() else {
            return;
        };
        if e.directory {
            self.navigate(e.path, cx);
            return;
        }
        if !e.regular {
            self.notice="Links and special archive entries cannot be previewed. Their targets are never followed.".into();
            cx.notify();
            return;
        }
        if self.busy() {
            return;
        }
        if let Some(catalog) = self.catalog.clone() {
            self.cancel = Arc::new(AtomicBool::new(false));
            let cancel = self.cancel.clone();
            let (tx, rx) = mpsc::channel();
            self.rx = Some(rx);
            self.notice = "Preparing preview…".into();
            std::thread::spawn(move || {
                let result = catalog
                    .extract(
                        &[e.path.clone()],
                        &std::env::temp_dir(),
                        &cancel,
                        Some(256 * 1024 * 1024),
                    )
                    .map(|extraction| {
                        let path = extraction.path.join(e.path);
                        (extraction, path)
                    });
                let _ = tx.send(Message::Preview(result));
            });
            cx.notify();
        }
    }
    fn extract(&mut self, all: bool, cx: &mut Context<Self>) {
        if self.busy() || (!all && self.selected.is_empty()) {
            return;
        }
        let Some(catalog) = self.catalog.clone() else {
            return;
        };
        let selected = if all {
            Vec::new()
        } else {
            self.selected.iter().cloned().collect()
        };
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Extract into a new folder here".into()),
        });
        cx.spawn(async move |this, cx| match picker.await {
            Ok(Ok(Some(paths))) => {
                if let Some(destination) = paths.into_iter().next() {
                    let _ = this.update(cx, |this, cx| {
                        if this.busy() {
                            return;
                        }
                        this.cancel = Arc::new(AtomicBool::new(false));
                        let cancel = this.cancel.clone();
                        let (tx, rx) = mpsc::channel();
                        this.rx = Some(rx);
                        this.notice = "Extracting… Press Stop to cancel.".into();
                        std::thread::spawn(move || {
                            let result = catalog
                                .extract(&selected, &destination, &cancel, None)
                                .and_then(|extraction| {
                                    let skipped = extraction.skipped;
                                    extraction.publish(&catalog.source).map(|p| (p, skipped))
                                });
                            let _ = tx.send(Message::Extracted(result));
                        });
                        cx.notify();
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
    fn key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.filter.read(cx).focus_handle(cx).is_focused(window) {
            return;
        }
        let key = e.keystroke.key.as_str();
        let m = e.keystroke.modifiers;
        match key {
            "escape" => {
                self.cancel.store(true, Ordering::Relaxed);
                self.type_ahead.clear();
            }
            "enter" => {
                if let Some(i) = self.cursor {
                    self.activate(i, cx);
                }
            }
            "backspace" => {
                if let Some(p) = self.directory.parent() {
                    self.navigate(p.to_path_buf(), cx);
                }
            }
            "up" | "down" => {
                if !self.entries.is_empty() {
                    let i = self
                        .cursor
                        .map(|i| {
                            if key == "up" {
                                i.saturating_sub(1)
                            } else {
                                (i + 1).min(self.entries.len() - 1)
                            }
                        })
                        .unwrap_or(0);
                    self.select(i, m, cx);
                    self.scroll.scroll_to_item(i, ScrollStrategy::Center);
                }
            }
            "a" if m.platform => {
                self.selected = self.entries.iter().map(|e| e.path.clone()).collect();
            }
            _ if !m.platform && !m.control && !m.alt => {
                let text = e.keystroke.key_char.as_deref().unwrap_or(key);
                let names: Vec<_> = self
                    .entries
                    .iter()
                    .map(|e| {
                        e.path
                            .file_name()
                            .unwrap_or_default()
                            .to_string_lossy()
                            .into_owned()
                    })
                    .collect();
                let names: Vec<_> = names.iter().map(String::as_str).collect();
                if let Some(i) = self
                    .type_ahead
                    .search(text, &names, self.cursor, Instant::now())
                {
                    self.select(i, Modifiers::none(), cx);
                    self.scroll.scroll_to_item(i, ScrollStrategy::Center);
                }
            }
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }
    fn button(&self, id: &'static str, label: &str, enabled: bool) -> Stateful<Div> {
        div()
            .id(id)
            .px_3()
            .py_2()
            .rounded_md()
            .bg(rgb(if self.dark { 0x303030 } else { 0xe8ecf2 }))
            .text_size(px(12.))
            .child(label.to_owned())
            .when(enabled, |d| d.cursor_pointer())
            .when(!enabled, |d| d.opacity(0.4))
    }
}
impl Focusable for ArchiveBrowser {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}
impl Render for ArchiveBrowser {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let bg = if self.dark { 0x191919 } else { 0xffffff };
        let surface = if self.dark { 0x242424 } else { 0xf4f6fa };
        let muted = if self.dark { 0xb0b0b0 } else { 0x657185 };
        let selection = if self.dark { 0x29415e } else { 0xdcecff };
        let busy = self.busy();
        div().flex().flex_col().size_full().min_h_0().bg(rgb(bg)).text_color(rgb(if self.dark{0xf1f1f1}else{0x253047})).track_focus(&self.focus).on_key_down(cx.listener(Self::key))
            .child(div().flex().items_center().gap_2().p_3().flex_shrink_0().bg(rgb(surface))
                .child(self.button("archive-up","↑ Up",!self.directory.as_os_str().is_empty()).on_click(cx.listener(|this,_,_,cx|{if let Some(p)=this.directory.parent(){this.navigate(p.to_path_buf(),cx);}})))
                .child(self.button("archive-root","Archive root",true).on_click(cx.listener(|this,_,_,cx|this.navigate(PathBuf::new(),cx))))
                .child(div().flex_1().min_w_0().overflow_hidden().text_ellipsis().whitespace_nowrap().child(format!("{} / {}",self.source.file_name().unwrap_or_default().to_string_lossy(),self.directory.display())))
                .child(div().w(px(240.)).child(self.filter.clone())))
            .child(div().flex().items_center().gap_2().px_3().py_2().flex_shrink_0()
                .child(self.button("archive-extract-selected","Extract selected…",!busy&&!self.selected.is_empty()).on_click(cx.listener(|this,_,_,cx|this.extract(false,cx))))
                .child(self.button("archive-extract-all","Extract all…",!busy&&self.catalog.is_some()).on_click(cx.listener(|this,_,_,cx|this.extract(true,cx))))
                .child(self.button("archive-stop","Stop",busy).on_click(cx.listener(|this,_,_,cx|{this.cancel.store(true,Ordering::Relaxed);this.notice="Stopping…".into();cx.notify();})))
                .child(self.button("archive-refresh","Refresh",!busy).on_click(cx.listener(|this,_,_,cx|this.reload(cx))))
                .child(div().flex_1()).child(div().text_size(px(11.)).text_color(rgb(muted)).child(format!("{} selected",self.selected.len()))))
            .child(div().flex().h(px(30.)).flex_shrink_0().px_4().bg(rgb(surface)).children([("Name",0),("Date modified",1),("Size",2)].into_iter().map(|(label,sort)|div().id(("archive-sort",sort as usize)).flex_1().text_size(px(11.)).cursor_pointer().child(label).on_click(cx.listener(move|this,_,_,cx|{if this.sort==sort{this.descending=!this.descending;}else{this.sort=sort;this.descending=false;}this.rebuild(cx);})))) )
            .child(uniform_list("archive-list",self.entries.len(),cx.processor(move|this,range:std::ops::Range<usize>,_,cx|range.map(|i|{
                let e=&this.entries[i];let path=e.path.clone();let selected=this.selected.contains(&path);let directory=e.directory;let regular=e.regular;let name=e.path.file_name().unwrap_or_default().to_string_lossy().into_owned();
                div().id(("archive-entry",i)).debug_selector(move||format!("archive-entry-{i}")).flex().items_center().gap_2().h(px(36.)).px_4().w_full().bg(rgb(if selected{selection}else{bg})).cursor_pointer()
                    .child(item_icon(if directory{"folder"}else if regular{"file"}else{"link"},if directory{0xd6a03c}else{muted},20.))
                    .child(div().flex_1().min_w_0().overflow_hidden().text_ellipsis().whitespace_nowrap().text_size(px(12.)).child(name))
                    .child(div().w(px(170.)).text_size(px(11.)).text_color(rgb(muted)).child(fs::date(e.modified)))
                    .child(div().w(px(100.)).text_size(px(11.)).text_color(rgb(muted)).child(if directory{"Folder".into()}else if regular{fs::human_size(e.bytes)}else{"Link / special".into()}))
                    .on_mouse_down(MouseButton::Left,cx.listener(move|this,event:&MouseDownEvent,window,cx|{this.focus.focus(window);let activate=this.clicks.press(0,&path,Instant::now(),event.click_count);this.select(i,event.modifiers,cx);if activate{this.clicks.clear();this.activate(i,cx);}cx.stop_propagation();}))
            }).collect::<Vec<_>>())).track_scroll(self.scroll.clone()).flex_1().min_h_0().w_full())
            .child(div().px_4().py_2().flex_shrink_0().bg(rgb(surface)).text_size(px(11.)).text_color(rgb(muted)).child(self.notice.clone()))
            .child(div().px_4().py_1().text_size(px(10.)).text_color(rgb(muted)).child("Archives stay unchanged. Extraction skips links and special files and creates a new folder. Limit: 16 GiB; preview: 256 MiB."))
    }
}
