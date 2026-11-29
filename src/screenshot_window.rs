// Screenshot controls live in an Explorer tab; capture and image I/O stay on workers.
use crate::{icons::icon, native};
use explorer::screenshots::{self, Mode, Options, Permit, Preferences};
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
type Runner = fn(Options, &AtomicBool) -> std::io::Result<Option<PathBuf>>;
pub(crate) enum ScreenshotEvent {
    OpenFolder(PathBuf),
}
impl EventEmitter<ScreenshotEvent> for ScreenshotTool {}
enum Message {
    Captured(std::io::Result<Option<PathBuf>>),
    FolderReady(std::io::Result<PathBuf>),
}
struct Running {
    cancel: Arc<AtomicBool>,
    _permit: Permit,
    started: Instant,
    mode: Mode,
    delay: Duration,
    hidden: bool,
}
pub(crate) struct ScreenshotTool {
    preferences: Preferences,
    preferences_path: PathBuf,
    mode: Mode,
    delay: u64,
    hide_explorer: bool,
    dark: bool,
    focus: FocusHandle,
    running: Option<Running>,
    last: Option<PathBuf>,
    notice: String,
    tx: mpsc::Sender<Message>,
    rx: mpsc::Receiver<Message>,
    runner: Runner,
}
impl Drop for ScreenshotTool {
    fn drop(&mut self) {
        if let Some(running) = &self.running {
            running.cancel.store(true, Ordering::Release);
        }
    }
}
impl ScreenshotTool {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::with_preferences(Preferences::location(), window, cx)
    }
    fn with_preferences(
        preferences_path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let (tx, rx) = mpsc::channel();
        let this = Self {
            preferences: Preferences::load(&preferences_path),
            preferences_path,
            mode: Mode::Area,
            delay: 0,
            hide_explorer: true,
            dark: false,
            focus: cx.focus_handle(),
            running: None,
            last: None,
            notice: "Choose a capture mode. Screenshots are saved as PNG files.".into(),
            tx,
            rx,
            runner: screenshots::capture,
        };
        this.focus.focus(window);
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
        self.running.is_some()
    }
    pub fn set_dark(&mut self, dark: bool, cx: &mut Context<Self>) {
        if self.dark != dark {
            self.dark = dark;
            cx.notify();
        }
    }
    fn capture(&mut self, cx: &mut Context<Self>) {
        if self.busy() {
            return;
        }
        let permit = match Permit::acquire() {
            Ok(permit) => permit,
            Err(error) => {
                self.notice = error.to_string();
                cx.notify();
                return;
            }
        };
        #[cfg(not(test))]
        if !screenshots::request_access() {
            self.notice = screenshots::PERMISSION_HELP.into();
            cx.notify();
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        let options = Options {
            directory: self.preferences.directory.clone(),
            mode: self.mode,
            delay: Duration::from_secs(self.delay),
        };
        self.running = Some(Running {
            cancel: cancel.clone(),
            _permit: permit,
            started: Instant::now(),
            mode: self.mode,
            delay: options.delay,
            hidden: self.hide_explorer,
        });
        self.notice = "Preparing capture…".into();
        #[cfg(not(test))]
        if self.hide_explorer {
            cx.hide();
        }
        let tx = self.tx.clone();
        let runner = self.runner;
        std::thread::spawn(move || {
            let _ = tx.send(Message::Captured(runner(options, &cancel)));
        });
        cx.notify();
    }
    fn stop(&mut self, cx: &mut Context<Self>) {
        if let Some(running) = &self.running {
            running.cancel.store(true, Ordering::Release);
            self.notice = "Cancelling capture…".into();
            cx.notify();
        }
    }
    fn poll(&mut self, cx: &mut Context<Self>) {
        let messages: Vec<_> = self.rx.try_iter().collect();
        for message in messages {
            match message {
                Message::Captured(result) => {
                    let running = self.running.take();
                    if running.as_ref().is_some_and(|r| r.hidden) {
                        cx.activate(true);
                    }
                    drop(running);
                    match result {
                        Ok(Some(path)) => {
                            self.notice = format!("Saved {}", path.display());
                            self.last = Some(path);
                        }
                        Ok(None) => {
                            self.notice =
                                "No screenshot saved (cancelled or copied to the clipboard).".into()
                        }
                        Err(error) => self.notice = error.to_string(),
                    }
                }
                Message::FolderReady(result) => match result {
                    Ok(path) => cx.emit(ScreenshotEvent::OpenFolder(path)),
                    Err(error) => self.notice = error.to_string(),
                },
            }
            cx.notify();
        }
        if self.running.is_some() {
            cx.notify();
        }
    }
    fn choose_folder(&mut self, cx: &mut Context<Self>) {
        if self.busy() {
            return;
        }
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Choose a screenshot folder".into()),
        });
        cx.spawn(async move |this, cx| match picker.await {
            Ok(Ok(Some(paths))) => {
                if let Some(directory) = paths.into_iter().next() {
                    let _ = this.update(cx, |this, cx| this.set_directory(directory, cx));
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
    fn set_directory(&mut self, directory: PathBuf, cx: &mut Context<Self>) {
        if self.busy() {
            return;
        }
        let preferences = Preferences { directory };
        match preferences.save(&self.preferences_path) {
            Ok(()) => {
                self.notice = format!(
                    "Screenshots will be saved in {}",
                    preferences.directory.display()
                );
                self.preferences = preferences;
            }
            Err(error) => self.notice = format!("Could not save screenshot folder: {error}"),
        }
        cx.notify();
    }
    fn open_folder(&self) {
        let directory = self.preferences.directory.clone();
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let result = std::fs::create_dir_all(&directory).map(|_| directory);
            let _ = tx.send(Message::FolderReady(result));
        });
    }
    fn key(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        match event.keystroke.key.as_str() {
            "escape" if self.busy() => self.stop(cx),
            "enter" if !event.keystroke.modifiers.platform => self.capture(cx),
            _ => return,
        }
        cx.stop_propagation();
    }
    fn button(&self, id: &'static str, label: &str, active: bool, enabled: bool) -> Stateful<Div> {
        div()
            .id(id)
            .debug_selector(move || id.into())
            .px_3()
            .py_2()
            .rounded_md()
            .border_1()
            .border_color(rgb(if active {
                0x0078d4
            } else if self.dark {
                0x363636
            } else {
                0xe1e6ee
            }))
            .bg(rgb(if active {
                if self.dark { 0x29415e } else { 0xdcecff }
            } else if self.dark {
                0x303030
            } else {
                0xf4f6fa
            }))
            .text_size(px(12.))
            .child(label.to_owned())
            .when(enabled, |d| d.cursor_pointer())
            .when(!enabled, |d| d.opacity(0.4))
    }
    fn status(&self) -> String {
        if let Some(running) = &self.running {
            if running.cancel.load(Ordering::Acquire) {
                return "Cancelling capture…".into();
            }
            let delay = running.delay + Duration::from_millis(250);
            let remaining = delay.saturating_sub(running.started.elapsed());
            if !remaining.is_zero() {
                return format!(
                    "Capturing in {}s…",
                    remaining.as_secs() + u64::from(remaining.subsec_nanos() != 0)
                );
            }
            return running.mode.hint().into();
        }
        self.notice.clone()
    }
}
impl Focusable for ScreenshotTool {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}
impl Render for ScreenshotTool {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let bg = if self.dark { 0x191919 } else { 0xffffff };
        let text = if self.dark { 0xf1f1f1 } else { 0x253047 };
        let muted = if self.dark { 0xb0b0b0 } else { 0x657185 };
        let busy = self.busy();
        div().id("screenshots-tool").debug_selector(||"screenshots-tool".into()).flex().flex_col().size_full().min_h_0().bg(rgb(bg)).text_color(rgb(text)).track_focus(&self.focus).on_key_down(cx.listener(Self::key))
            .child(div().id("screenshot-controls").flex_1().min_h_0().overflow_y_scroll().p_6()
                .child(div().flex().items_center().gap_3().mb_4().child(icon("camera",0x0078d4,28.)).child(div().text_size(px(22.)).font_weight(FontWeight::SEMIBOLD).child("Screenshots")))
                .child(div().text_size(px(12.)).text_color(rgb(muted)).mb_4().child("Capture an area, a window, or the main screen. Each capture is saved in your screenshot folder."))
                .child(div().text_size(px(12.)).mb_2().font_weight(FontWeight::MEDIUM).child("Capture"))
                .child(div().flex().flex_wrap().gap_2().mb_4().children(Mode::ALL.into_iter().map(|mode|{
                    self.button(match mode{Mode::Area=>"capture-area",Mode::Window=>"capture-window",Mode::Screen=>"capture-screen"},mode.label(),self.mode==mode,!busy)
                        .on_click(cx.listener(move|this,_,_,cx|{if !this.busy(){this.mode=mode;cx.notify();}}))
                })))
                .child(div().text_size(px(12.)).mb_2().font_weight(FontWeight::MEDIUM).child("Delay"))
                .child(div().flex().gap_2().mb_4().children([(0,"capture-delay-0","None"),(3,"capture-delay-3","3 seconds"),(5,"capture-delay-5","5 seconds"),(10,"capture-delay-10","10 seconds")].into_iter().map(|(delay,id,label)|
                    self.button(id,label,self.delay==delay,!busy).on_click(cx.listener(move|this,_,_,cx|{if !this.busy(){this.delay=delay;cx.notify();}})))))
                .child(self.button("capture-hide-explorer",if self.hide_explorer{"☑ Hide Explorer while capturing"}else{"☐ Hide Explorer while capturing"},false,!busy)
                    .on_click(cx.listener(|this,_,_,cx|{if !this.busy(){this.hide_explorer=!this.hide_explorer;cx.notify();}})))
                .child(div().text_size(px(11.)).text_color(rgb(muted)).mt_2().mb_4().child("Turn this off to include an Explorer window in the screenshot. Explorer returns when the capture finishes."))
                .child(div().text_size(px(12.)).mb_2().font_weight(FontWeight::MEDIUM).child("Save folder"))
                .child(div().id("capture-folder-path").debug_selector(||"capture-folder-path".into()).text_size(px(12.)).mb_2().child(self.preferences.directory.to_string_lossy().into_owned()))
                .child(div().flex().gap_2().mb_4()
                    .child(self.button("capture-choose-folder","Change folder…",false,!busy).on_click(cx.listener(|this,_,_,cx|this.choose_folder(cx))))
                    .child(self.button("capture-open-folder","Open folder",false,true).on_click(cx.listener(|this,_,_,_|this.open_folder()))))
                .child(div().flex().gap_2().mb_3()
                    .child(self.button("capture-start","Take screenshot",true,!busy).on_click(cx.listener(|this,_,_,cx|this.capture(cx))))
                    .child(self.button("capture-cancel","Cancel capture",false,busy).on_click(cx.listener(|this,_,_,cx|this.stop(cx)))))
                .child(div().text_size(px(11.)).text_color(rgb(muted)).child(self.mode.hint()))
                .when_some(self.last.clone(),|d,path|{
                    let open=path.clone();let copy=path.clone();
                    d.child(div().mt_5().mb_2().font_weight(FontWeight::MEDIUM).text_size(px(12.)).child("Last screenshot"))
                        .child(div().text_size(px(12.)).mb_2().child(path.file_name().unwrap_or_default().to_string_lossy().into_owned()))
                        .child(div().flex().gap_2().child(self.button("capture-open-last","Open screenshot",false,true).on_click(cx.listener(move|this,_,_,cx|{if let Err(error)=native::open_media(&open,explorer::media::MediaKind::Image){this.notice=error.to_string();cx.notify();}})))
                            .child(self.button("capture-copy-path","Copy path",false,true).on_click(cx.listener(move|this,_,_,cx|{if let Some(path)=copy.to_str(){cx.write_to_clipboard(ClipboardItem::new_string(path.to_owned()));this.notice="Screenshot path copied.".into();}else{this.notice="This path cannot be represented as UTF-8 text.".into();}cx.notify();}))))
                }))
            .child(div().px_6().py_3().text_size(px(12.)).text_color(rgb(muted)).child(self.status()))
    }
}
