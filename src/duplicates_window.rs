use explorer::duplicates::{self, Mode, Options, Progress, Report, Scope};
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
enum Row {
    Group(usize),
    Path(usize, usize),
    Issue(usize),
}
pub(crate) struct Duplicates {
    dark: bool,
    root: PathBuf,
    options: Options,
    report: Report,
    rows: Vec<Row>,
    cancel: Arc<AtomicBool>,
    rx: Option<mpsc::Receiver<Event>>,
    notice: String,
    focus: FocusHandle,
}
impl Duplicates {
    pub(crate) fn new(root: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let view = Self {
            dark: false,
            root,
            options: Options::default(),
            report: Report::default(),
            rows: vec![],
            cancel: Arc::new(AtomicBool::new(false)),
            rx: None,
            notice: "Choose matching options, then Scan. Names are exact and case sensitive."
                .into(),
            focus: cx.focus_handle(),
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
        self.report = Report::default();
        self.rows.clear();
        self.notice = "Options changed. Scan to find duplicates.".into();
        cx.notify();
    }
    fn scan(&mut self, cx: &mut Context<Self>) {
        self.reset(cx);
        self.cancel = Arc::new(AtomicBool::new(false));
        let cancel = self.cancel.clone();
        let root = self.root.clone();
        let options = self.options;
        let (tx, rx) = mpsc::channel();
        self.rx = Some(rx);
        self.notice = "Scanning…".into();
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
    fn poll(&mut self, cx: &mut Context<Self>) {
        let events: Vec<_> = self
            .rx
            .as_ref()
            .map(|rx| rx.try_iter().collect())
            .unwrap_or_default();
        for event in events {
            match event {
                Event::Progress(p) => {
                    self.notice = format!(
                        "{} entries found · {} checksums · {} read",
                        p.visited,
                        p.hashed,
                        explorer::fs::human_size(p.bytes)
                    )
                }
                Event::Done(result) => {
                    self.rx = None;
                    match result {
                        Err(error) => self.notice = error.to_string(),
                        Ok(report) => {
                            self.notice = format!(
                                "{} duplicate groups · {} matching paths · {} entries scanned · {} skipped{}",
                                report.groups.len(),
                                report.groups.iter().map(|g| g.paths.len()).sum::<usize>(),
                                report.scanned,
                                report.skipped,
                                if report.truncated {
                                    " · PARTIAL: 100,000-entry limit reached"
                                } else {
                                    ""
                                }
                            );
                            self.rows.clear();
                            for (g, group) in report.groups.iter().enumerate() {
                                self.rows.push(Row::Group(g));
                                for m in 0..group.paths.len() {
                                    self.rows.push(Row::Path(g, m));
                                }
                            }
                            for i in 0..report.issues.len() {
                                self.rows.push(Row::Issue(i));
                            }
                            self.report = report;
                        }
                    }
                }
            }
            cx.notify();
        }
    }
    fn choose(&mut self, cx: &mut Context<Self>) {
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
fn tool_button(id: &'static str, label: &str, active: bool, dark: bool) -> Stateful<Div> {
    div()
        .id(id)
        .debug_selector(move || id.into())
        .px_3()
        .py_1()
        .rounded_md()
        .cursor_pointer()
        .bg(rgb(match (dark, active) {
            (true, true) => 0x29415e,
            (true, false) => 0x303030,
            (false, true) => 0xdcecff,
            (false, false) => 0xe8ecf2,
        }))
        .hover(move |style| style.bg(rgb(if dark { 0x3a4d64 } else { 0xc9ddf5 })))
        .child(label.to_owned())
}
impl Render for Duplicates {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let dark = self.dark;
        let button = |id, label: &str, active| tool_button(id, label, active, dark);
        let bg = if dark { 0x191919 } else { 0xffffff };
        let surface = if dark { 0x202020 } else { 0xf4f6fa };
        let text = if dark { 0xf1f1f1 } else { 0x253047 };
        let border = if dark { 0x363636 } else { 0xe9edf4 };
        let group_bg = if dark { 0x29394f } else { 0xeaf1fb };
        div().size_full().flex().flex_col().bg(rgb(bg)).text_color(rgb(text)).text_size(px(13.)).track_focus(&self.focus)
        .on_action(cx.listener(|_,_:&crate::Quit,_,cx|cx.quit()))
        .child(div().p_3().flex().flex_col().gap_2().bg(rgb(surface))
            .child(div().flex().items_center().gap_3()
                .child(div().flex_1().min_w_0().overflow_hidden().text_ellipsis().child(format!("Folder: {}",self.root.display())))
                .child(button("duplicates-choose","Choose folder…",false).on_click(cx.listener(|this,_,_,cx|this.choose(cx)))))
            .child(div().flex().items_center().gap_2().child("Match:")
                .children([(Mode::Name,"duplicates-name"),(Mode::Checksum,"duplicates-checksum"),(Mode::Both,"duplicates-both")].into_iter().map(|(mode,id)|button(id,mode.label(),self.options.mode==mode).on_click(cx.listener(move|this,_,_,cx|{this.options.mode=mode;this.reset(cx);})))))
            .child(div().flex().items_center().gap_2().child("Find:")
                .children([(Scope::Files,"duplicates-files"),(Scope::Folders,"duplicates-folders"),(Scope::Both,"duplicates-all")].into_iter().map(|(scope,id)|button(id,scope.label(),self.options.scope==scope).on_click(cx.listener(move|this,_,_,cx|{this.options.scope=scope;this.reset(cx);}))))
                .child(button("duplicates-recursive",if self.options.recursive {"☑ Include subfolders"}else{"☐ Include subfolders"},self.options.recursive).on_click(cx.listener(|this,_,_,cx|{this.options.recursive=!this.options.recursive;this.reset(cx);}))))
            .child("Folder checksums include the entire tree, even with Include subfolders off. Hidden entries are included.")
            .child("Symlinks are never followed; their literal targets are included in folder checksums. Files and folders are grouped separately.")
            .child(div().flex().items_center().gap_3()
                .child(button("duplicates-scan",if self.rx.is_some(){"Restart scan"}else{"Scan"},true).on_click(cx.listener(|this,_,_,cx|this.scan(cx))))
                .when(self.rx.is_some(),|d|d.child(button("duplicates-cancel","Cancel",false).on_click(cx.listener(|this,_,_,cx|{this.cancel.store(true,Ordering::Relaxed);this.notice="Cancelling…".into();cx.notify();}))))
                .child("Read-only · review matches before taking action")))
        .child(div().flex_1().min_h_0().child(uniform_list("duplicates-results",self.rows.len(),cx.processor(move |this,range:std::ops::Range<usize>,_,cx| {
            range.map(|row|{
                let base=div().h(px(40.)).flex().items_center().gap_3().px_3().border_b_1().border_color(rgb(border));
                match this.rows[row] {
                    Row::Group(index)=>{
                        let group=&this.report.groups[index];
                        let label=format!("Group {} · {} · {} paths{}{}",index+1,if group.folder{"Folder"}else{"File"},group.paths.len(),group.name.as_ref().map(|n|format!(" · {}",n.to_string_lossy())).unwrap_or_default(),group.checksum.as_ref().map(|s|format!(" · SHA-256 {s}")).unwrap_or_default());
                        base.bg(rgb(group_bg)).child(div().flex_1().min_w_0().overflow_hidden().text_ellipsis().child(label))
                            .when_some(group.checksum.clone(),|d,checksum|d.child(div().id(("duplicate-checksum",index)).cursor_pointer().child("Copy checksum").on_click(cx.listener(move|_,_,_,cx|cx.write_to_clipboard(ClipboardItem::new_string(checksum.clone()))))))
                    }
                    Row::Path(g,m)=>{
                        let path=this.report.groups[g].paths[m].clone();let copy=path.clone();
                        base.child(div().flex_1().min_w_0().overflow_hidden().text_ellipsis().child(path.to_string_lossy().into_owned()))
                            .child(div().id(("duplicate-copy",row)).debug_selector(move||format!("duplicate-copy-{row}")).cursor_pointer().child("Copy path").on_click(cx.listener(move|this,_,_,cx|{
                                if let Some(text)=copy.to_str(){cx.write_to_clipboard(ClipboardItem::new_string(text.to_owned()));}else{this.notice="This path cannot be represented as UTF-8 text.".into();cx.notify();}
                            })))
                            .child(div().id(("duplicate-reveal",row)).cursor_pointer().child("Show in Finder").on_click(cx.listener(move|this,_,_,cx|{
                                if let Err(error)=crate::native::reveal(&path){this.notice=error.to_string();cx.notify();}
                            })))
                    }
                    Row::Issue(index)=>{let (path,detail)=&this.report.issues[index];base.text_color(rgb(0x985f22)).child(div().overflow_hidden().text_ellipsis().child(format!("Skipped {} · {detail}",path.display())))}
                }
            }).collect()
        })).size_full()))
        .child(div().p_3().bg(rgb(surface)).child(self.notice.clone()))
    }
}
