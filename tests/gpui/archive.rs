use super::ArchiveBrowser;
use gpui::{
    Entity, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, TestAppContext, VisualTestContext,
};
use std::{
    path::PathBuf,
    prelude::v1::test,
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
    time::{Duration, Instant},
};
static NEXT: AtomicUsize = AtomicUsize::new(0);
struct Fixture {
    root: PathBuf,
    view: Entity<ArchiveBrowser>,
    visual: VisualTestContext,
}
impl Fixture {
    fn new(cx: &mut TestAppContext) -> Self {
        let root = std::env::temp_dir().join(format!(
            "explorer-archive-ui-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(root.join("folder")).unwrap();
        std::fs::write(root.join("folder/first.txt"), b"first").unwrap();
        std::fs::write(root.join("folder/final.txt"), b"last").unwrap();
        std::fs::write(root.join("other.json"), b"{}").unwrap();
        let source = root.join("sample.zip");
        let status = Command::new("/usr/bin/zip")
            .args(["-qr"])
            .arg(&source)
            .args(["folder", "other.json"])
            .current_dir(&root)
            .status()
            .unwrap();
        assert!(status.success());
        let window = cx.add_window(|window, cx| ArchiveBrowser::new(source, window, cx));
        let view = window.root(cx).unwrap();
        let visual = VisualTestContext::from_window(*window, cx);
        let mut this = Self { root, view, visual };
        this.finish();
        this
    }
    fn finish(&mut self) {
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let view = self.view.clone();
            let done = self.visual.update(|_, cx| {
                view.update(cx, |v, cx| {
                    v.poll(cx);
                    !v.busy()
                })
            });
            if done {
                break;
            }
            assert!(Instant::now() < deadline, "archive worker timed out");
            std::thread::sleep(Duration::from_millis(2));
        }
        self.visual.run_until_parked();
    }
    fn click(&mut self, selector: &'static str, count: usize) {
        let point = self.visual.debug_bounds(selector).unwrap().center();
        self.visual.simulate_event(MouseDownEvent {
            button: MouseButton::Left,
            position: point,
            modifiers: Modifiers::none(),
            click_count: count,
            first_mouse: false,
        });
        self.visual.simulate_event(MouseUpEvent {
            button: MouseButton::Left,
            position: point,
            modifiers: Modifiers::none(),
            click_count: count,
        });
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        self.visual.update(|window, _| window.remove_window());
        let _ = std::fs::remove_dir_all(&self.root);
    }
}
#[gpui::test]
fn zip_folder_opens_on_second_press_and_up_returns_to_root(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx);
    f.visual.read(|cx| {
        let v = f.view.read(cx);
        assert!(v.catalog.is_some(), "{}", v.notice);
        assert_eq!(v.entries.len(), 2);
        assert!(v.entries[0].directory);
    });
    f.click("archive-entry-0", 1);
    f.visual
        .read(|cx| assert!(f.view.read(cx).directory.as_os_str().is_empty()));
    f.click("archive-entry-0", 2);
    f.visual.read(|cx| {
        let v = f.view.read(cx);
        assert_eq!(v.directory, PathBuf::from("folder"));
        assert_eq!(v.entries.len(), 2);
    });
    f.visual.simulate_keystrokes("backspace");
    f.visual
        .read(|cx| assert!(f.view.read(cx).directory.as_os_str().is_empty()));
}
#[gpui::test]
fn archive_filter_and_repeated_letter_navigation_match_folder_listing(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx);
    let view = f.view.clone();
    f.visual
        .update(|_, cx| view.update(cx, |v, cx| v.navigate(PathBuf::from("folder"), cx)));
    f.visual.simulate_keystrokes("f");
    let first = f.visual.read(|cx| f.view.read(cx).selected.clone());
    f.visual.simulate_keystrokes("f");
    let second = f.visual.read(|cx| f.view.read(cx).selected.clone());
    assert_ne!(first, second);
    f.visual.update(|_, cx| {
        view.update(cx, |v, cx| {
            v.filter.update(cx, |input, cx| input.set("first", cx));
            v.rebuild(cx);
            assert_eq!(v.entries.len(), 1);
            assert_eq!(v.entries[0].path, PathBuf::from("folder/first.txt"));
        })
    });
}
#[gpui::test]
fn archive_selection_supports_range_and_command_toggle(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx);
    let view = f.view.clone();
    f.visual.update(|_, cx| {
        view.update(cx, |v, cx| {
            v.navigate(PathBuf::from("folder"), cx);
            v.select(0, Modifiers::none(), cx);
            v.select(
                1,
                Modifiers {
                    shift: true,
                    ..Modifiers::none()
                },
                cx,
            );
            assert_eq!(v.selected.len(), 2);
            v.select(
                0,
                Modifiers {
                    platform: true,
                    ..Modifiers::none()
                },
                cx,
            );
            assert_eq!(v.selected.len(), 1);
        })
    });
}
