// Folder comparison is deliberately read-only. Both roots remain user-controlled.
use explorer::compare::{self, Difference, Report};
use gpui::{prelude::*, *};
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::Duration,
};
pub fn compare(left: PathBuf, right: PathBuf, cx: &mut App) {
    let result = cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                None,
                size(px(1120.), px(760.)),
                cx,
            ))),
            titlebar: Some(TitlebarOptions {
                title: Some("Compare folders".into()),
                ..Default::default()
            }),
            window_min_size: Some(size(px(760.), px(420.))),
            ..Default::default()
        },
        |window, cx| cx.new(|cx| Comparison::new(left, right, window, cx)),
    );
    if let Err(error) = result {
        eprintln!("Cannot open comparison: {error}");
    }
    crate::native::set_main_window_count(cx.windows().len());
}
struct Comparison {
    left: PathBuf,
    right: PathBuf,
    report: Report,
    visible: Vec<usize>,
    changed_only: bool,
    cancel: Arc<AtomicBool>,
    rx: Option<mpsc::Receiver<std::io::Result<Report>>>,
    notice: String,
    focus: FocusHandle,
}
impl Comparison {
    fn new(left: PathBuf, right: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut view = Self {
            left,
            right,
            report: Report::default(),
            visible: vec![],
            changed_only: true,
            cancel: Arc::new(AtomicBool::new(false)),
            rx: None,
            notice: String::new(),
            focus: cx.focus_handle(),
        };
        view.focus.focus(window);
        view.scan(cx);
        cx.spawn(async move|this,cx|loop{Timer::after(Duration::from_millis(100)).await;if this.update(cx,|this,cx|{if let Some(result)=this.rx.as_ref().and_then(|rx|rx.try_recv().ok()){this.rx=None;match result{Ok(report)=>{this.report=report;this.notice=if this.report.truncated{"Showing a partial comparison (100,000-item limit).".into()}else{format!("{} entries compared by content; links were not followed.",this.report.items.len())};this.filter();},Err(error)=>this.notice=error.to_string()}cx.notify();}}).is_err(){break;}}).detach();
        view
    }
    fn scan(&mut self, cx: &mut Context<Self>) {
        self.cancel.store(true, Ordering::Relaxed);
        self.cancel = Arc::new(AtomicBool::new(false));
        let cancel = self.cancel.clone();
        let (tx, rx) = mpsc::channel();
        self.rx = Some(rx);
        let (a, b) = (self.left.clone(), self.right.clone());
        self.notice = "Comparing file contents…".into();
        std::thread::spawn(move || {
            let _ = tx.send(compare::scan(&a, &b, &cancel));
        });
        cx.notify();
    }
    fn filter(&mut self) {
        self.visible = self
            .report
            .items
            .iter()
            .enumerate()
            .filter(|(_, item)| !self.changed_only || item.difference != Difference::Same)
            .map(|(i, _)| i)
            .collect();
    }
}
impl Drop for Comparison {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}
impl Render for Comparison {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(0xffffff))
            .text_color(rgb(0x253047))
            .text_size(px(13.))
            .track_focus(&self.focus)
            .on_action(cx.listener(|_, _: &crate::Quit, _, cx| cx.quit()))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .p_4()
                    .bg(rgb(0xf4f6fa))
                    .child(format!("Left: {}", self.left.display()))
                    .child(format!("Right: {}", self.right.display()))
                    .child(
                        div()
                            .flex()
                            .gap_3()
                            .child(
                                div()
                                    .id("refresh-compare")
                                    .cursor_pointer()
                                    .child("Compare again")
                                    .on_click(cx.listener(|this, _, _, cx| this.scan(cx))),
                            )
                            .child(
                                div()
                                    .id("filter-compare")
                                    .cursor_pointer()
                                    .child(if self.changed_only {
                                        "☑ Differences only"
                                    } else {
                                        "☐ Differences only"
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.changed_only = !this.changed_only;
                                        this.filter();
                                        cx.notify();
                                    })),
                            )
                            .child(
                                div()
                                    .id("cancel-compare")
                                    .cursor_pointer()
                                    .child("Cancel")
                                    .on_click(cx.listener(|this, _, _, _| {
                                        this.cancel.store(true, Ordering::Relaxed)
                                    })),
                            )
                            .child("Read-only · no files are changed"),
                    ),
            )
            .child(
                div().flex_1().min_h_0().child(
                    uniform_list(
                        "comparison-items",
                        self.visible.len(),
                        cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                            range
                                .map(|row| {
                                    let item = &this.report.items[this.visible[row]];
                                    let left = this.left.join(&item.relative);
                                    let right = this.right.join(&item.relative);
                                    div()
                                        .h(px(36.))
                                        .flex()
                                        .items_center()
                                        .gap_3()
                                        .px_4()
                                        .border_b_1()
                                        .border_color(rgb(0xe9edf4))
                                        .child(
                                            div()
                                                .w(px(110.))
                                                .text_color(rgb(
                                                    if item.difference == Difference::Same {
                                                        0x64835f
                                                    } else {
                                                        0x905f2b
                                                    },
                                                ))
                                                .child(item.difference.label()),
                                        )
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .overflow_hidden()
                                                .text_ellipsis()
                                                .child(format!(
                                                    "{}{}",
                                                    item.relative.display(),
                                                    if item.detail.is_empty() {
                                                        String::new()
                                                    } else {
                                                        format!(" · {}", item.detail)
                                                    }
                                                )),
                                        )
                                        .when(item.difference != Difference::RightOnly, |d| {
                                            d.child(
                                                div()
                                                    .id(("reveal-left", row))
                                                    .cursor_pointer()
                                                    .child("Show left")
                                                    .on_click(cx.listener(move |_, _, _, _| {
                                                        let _ = crate::native::reveal(&left);
                                                    })),
                                            )
                                        })
                                        .when(item.difference != Difference::LeftOnly, |d| {
                                            d.child(
                                                div()
                                                    .id(("reveal-right", row))
                                                    .cursor_pointer()
                                                    .child("Show right")
                                                    .on_click(cx.listener(move |_, _, _, _| {
                                                        let _ = crate::native::reveal(&right);
                                                    })),
                                            )
                                        })
                                })
                                .collect()
                        }),
                    )
                    .size_full(),
                ),
            )
            .child(div().p_3().bg(rgb(0xf4f6fa)).child(format!(
                "{} shown · {}",
                self.visible.len(),
                self.notice
            )))
    }
}
