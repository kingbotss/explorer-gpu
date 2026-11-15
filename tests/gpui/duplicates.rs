use super::{Duplicates, Mode, Scope, Ordering, Instant, Duration};
use std::prelude::v1::test;
use gpui::{Modifiers, MouseButton, TestAppContext, VisualTestContext};
use std::sync::atomic::AtomicUsize;
static NEXT: AtomicUsize = AtomicUsize::new(0);
#[gpui::test]
fn duplicate_window_scans_recursively_and_copies_result_path(cx: &mut TestAppContext) {
    let root = std::env::temp_dir().join(format!(
        "explorer-duplicate-ui-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(root.join("nested")).unwrap();
    std::fs::write(root.join("one.txt"), b"abc").unwrap();
    std::fs::write(root.join("nested/two.txt"), b"abc").unwrap();
    let root = std::fs::canonicalize(root).unwrap();
    let window = cx.add_window(|window, cx| Duplicates::new(root.clone(), window, cx));
    let view = window.root(cx).unwrap();
    let mut visual = VisualTestContext::from_window(*window, cx);
    visual.run_until_parked();
    let bounds = visual.debug_bounds("duplicates-scan").unwrap();
    visual.simulate_click(bounds.center(), Modifiers::default());
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let done = visual.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.poll(cx);
                view.rx.is_none()
            })
        });
        if done {
            break;
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(2));
    }
    visual.read(|cx| {
        let view = view.read(cx);
        assert_eq!(view.report.groups.len(), 1);
        assert_eq!(view.report.groups[0].paths.len(), 2);
        assert!(view.options.recursive);
    });
    let bounds = visual.debug_bounds("duplicate-copy-1").unwrap();
    visual.simulate_click(bounds.center(), Modifiers::default());
    let copied = visual
        .update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()))
        .unwrap();
    assert!(copied.starts_with(root.to_str().unwrap()));
    visual.update(|window, _| window.remove_window());
    std::fs::remove_dir_all(root).unwrap();
}
#[gpui::test]
fn changing_duplicate_options_cancels_old_scan_and_clears_results(cx: &mut TestAppContext) {
    let window = cx.add_window(|window, cx| Duplicates::new(std::env::temp_dir(), window, cx));
    let view = window.root(cx).unwrap();
    let mut visual = VisualTestContext::from_window(*window, cx);
    visual.run_until_parked();
    let cancel = visual.read(|cx| view.read(cx).cancel.clone());
    for selector in [
        "duplicates-name",
        "duplicates-folders",
        "duplicates-recursive",
    ] {
        let bounds = visual.debug_bounds(selector).unwrap();
        visual.simulate_mouse_down(bounds.center(), MouseButton::Left, Modifiers::default());
        visual.simulate_mouse_up(bounds.center(), MouseButton::Left, Modifiers::default());
    }
    visual.read(|cx| {
        let view = view.read(cx);
        assert_eq!(view.options.mode, Mode::Name);
        assert_eq!(view.options.scope, Scope::Folders);
        assert!(!view.options.recursive);
        assert!(view.rows.is_empty());
        assert!(view.rx.is_none());
    });
    assert!(cancel.load(Ordering::Relaxed));
    visual.update(|window, _| window.remove_window());
}
