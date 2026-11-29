use super::{Mode, Options, Preferences, ScreenshotEvent, ScreenshotTool};
use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext};
use std::{
    path::PathBuf,
    prelude::v1::test,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};
static NEXT: AtomicUsize = AtomicUsize::new(0);
static CAPTURES: Mutex<()> = Mutex::new(());
struct Fixture {
    root: PathBuf,
    view: Entity<ScreenshotTool>,
    visual: VisualTestContext,
}
impl Fixture {
    fn new(cx: &mut TestAppContext) -> Self {
        let root = std::env::temp_dir().join(format!(
            "explorer-screenshot-ui-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&root).unwrap();
        let preferences = root.join("prefs");
        let window =
            cx.add_window(|window, cx| ScreenshotTool::with_preferences(preferences, window, cx));
        let view = window.root(cx).unwrap();
        let visual = VisualTestContext::from_window(*window, cx);
        let mut this = Self { root, view, visual };
        this.visual.run_until_parked();
        this
    }
    fn click(&mut self, selector: &'static str) {
        let point = self.visual.debug_bounds(selector).unwrap().center();
        self.visual.simulate_click(point, Modifiers::none());
    }
    fn finish(&mut self) {
        let deadline = Instant::now() + Duration::from_secs(3);
        let view = self.view.clone();
        loop {
            let done = self.visual.update(|_, cx| {
                view.update(cx, |v, cx| {
                    v.poll(cx);
                    !v.busy()
                })
            });
            if done {
                break;
            }
            assert!(Instant::now() < deadline, "capture worker timed out");
            std::thread::sleep(Duration::from_millis(2));
        }
        self.visual.run_until_parked();
    }
    fn directory(&self) -> PathBuf {
        self.root.join("My Screenshots ' $ 你好")
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        self.visual.update(|window, _| window.remove_window());
        let _ = std::fs::remove_dir_all(&self.root);
    }
}
fn success(options: Options, _: &AtomicBool) -> std::io::Result<Option<PathBuf>> {
    std::fs::create_dir_all(&options.directory)?;
    let path = options.directory.join("test.png");
    std::fs::write(
        &path,
        b"fake PNG; real PNG validation is tested in the capture engine",
    )?;
    Ok(Some(path))
}
fn until_cancelled(_options: Options, cancel: &AtomicBool) -> std::io::Result<Option<PathBuf>> {
    let end = Instant::now() + Duration::from_secs(2);
    while !cancel.load(Ordering::Acquire) && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(2));
    }
    Ok(None)
}
fn failure(_options: Options, _: &AtomicBool) -> std::io::Result<Option<PathBuf>> {
    Err(std::io::Error::other(
        explorer::screenshots::PERMISSION_HELP,
    ))
}
#[gpui::test]
fn screenshot_controls_select_mode_delay_and_hide_without_capturing(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx);
    f.visual.read(|cx| {
        let v = f.view.read(cx);
        assert_eq!(v.preferences.directory, Preferences::default().directory);
        assert_eq!(v.mode, Mode::Area);
        assert!(!v.busy());
    });
    f.click("capture-window");
    f.click("capture-delay-5");
    f.click("capture-hide-explorer");
    f.visual.read(|cx| {
        let v = f.view.read(cx);
        assert_eq!(v.mode, Mode::Window);
        assert_eq!(v.delay, 5);
        assert!(!v.hide_explorer);
        assert!(v.last.is_none());
    });
    f.click("capture-screen");
    f.visual
        .read(|cx| assert_eq!(f.view.read(cx).mode, Mode::Screen));
}
#[gpui::test]
fn chosen_screenshot_folder_persists_separately_from_folder_layouts(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx);
    let view = f.view.clone();
    let directory = f.directory();
    f.visual
        .update(|_, cx| view.update(cx, |v, cx| v.set_directory(directory.clone(), cx)));
    let saved = Preferences::load(&f.root.join("prefs"));
    assert_eq!(saved.directory, directory);
    assert!(
        !directory.exists(),
        "Choosing a folder must not capture or create files"
    );
}
#[gpui::test]
fn completed_capture_shows_result_and_copies_exact_path(cx: &mut TestAppContext) {
    let _lock = CAPTURES.lock().unwrap();
    let mut f = Fixture::new(cx);
    let view = f.view.clone();
    let directory = f.directory();
    f.visual.update(|_, cx| {
        view.update(cx, |v, cx| {
            v.set_directory(directory.clone(), cx);
            v.runner = success;
        })
    });
    f.click("capture-start");
    f.finish();
    let expected = directory.join("test.png");
    f.visual.read(|cx| {
        let v = f.view.read(cx);
        assert_eq!(v.last, Some(expected.clone()));
        assert!(v.notice.starts_with("Saved "));
        assert!(!v.busy());
    });
    assert!(f.visual.debug_bounds("capture-open-last").is_some());
    f.click("capture-copy-path");
    assert_eq!(
        f.visual.read_from_clipboard().unwrap().text().unwrap(),
        expected.to_string_lossy()
    );
}
#[gpui::test]
fn escape_cancels_running_capture_and_keeps_previous_screenshot(cx: &mut TestAppContext) {
    let _lock = CAPTURES.lock().unwrap();
    let mut f = Fixture::new(cx);
    let view = f.view.clone();
    let previous = f.root.join("previous.png");
    f.visual.update(|_, cx| {
        view.update(cx, |v, _| {
            v.runner = until_cancelled;
            v.last = Some(previous.clone());
        })
    });
    f.click("capture-start");
    f.visual.read(|cx| assert!(f.view.read(cx).busy()));
    f.visual.simulate_keystrokes("escape");
    f.finish();
    f.visual.read(|cx| {
        let v = f.view.read(cx);
        assert!(!v.busy());
        assert_eq!(v.last, Some(previous));
        assert!(v.notice.contains("cancelled"));
    });
}
#[gpui::test]
fn capture_failure_restores_idle_state_and_reports_permission_help(cx: &mut TestAppContext) {
    let _lock = CAPTURES.lock().unwrap();
    let mut f = Fixture::new(cx);
    let view = f.view.clone();
    f.visual
        .update(|_, cx| view.update(cx, |v, _| v.runner = failure));
    f.click("capture-start");
    f.finish();
    f.visual.read(|cx| {
        let v = f.view.read(cx);
        assert!(!v.busy());
        assert!(v.last.is_none());
        assert!(v.notice.contains("Privacy & Security"));
    });
}
#[gpui::test]
fn open_folder_creates_and_emits_the_dedicated_folder(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx);
    let view = f.view.clone();
    let directory = f.directory();
    let opened = Arc::new(Mutex::new(None));
    let result = opened.clone();
    f.visual.update(|_, cx| {
        cx.subscribe(&view, move |_, event: &ScreenshotEvent, _| match event {
            ScreenshotEvent::OpenFolder(path) => *result.lock().unwrap() = Some(path.clone()),
        })
        .detach();
        view.update(cx, |v, cx| v.set_directory(directory.clone(), cx));
    });
    f.click("capture-open-folder");
    let deadline = Instant::now() + Duration::from_secs(2);
    while opened.lock().unwrap().is_none() {
        assert!(Instant::now() < deadline);
        f.visual.update(|_, cx| view.update(cx, |v, cx| v.poll(cx)));
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(*opened.lock().unwrap(), Some(directory.clone()));
    assert!(directory.is_dir());
}
