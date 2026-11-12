use super::{CodeEditor, Command, Pending};
use explorer::editor::Document;
use gpui::{Entity, TestAppContext, VisualTestContext, point, px};
use std::{
    path::PathBuf,
    prelude::v1::test,
    sync::atomic::{AtomicUsize, Ordering},
};
struct Fixture {
    path: PathBuf,
    view: Entity<CodeEditor>,
    visual: VisualTestContext,
}
impl Fixture {
    fn new(cx: &mut TestAppContext, text: &str) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "explorer-editor-ui-{}-{}.txt",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::write(&path, text).unwrap();
        let document = Document::open(&path).unwrap();
        let window = cx.add_window(|window, cx| CodeEditor::new(document, window, cx));
        let view = window.root(cx).unwrap();
        let visual = VisualTestContext::from_window(*window, cx);
        visual.run_until_parked();
        Self { path, view, visual }
    }
    fn value(&self) -> String {
        self.view.read_with(&self.visual, |editor, _| {
            editor.document.buffer.text.value.clone()
        })
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}
#[gpui::test]
fn multiline_typing_undo_redo_and_save_use_real_input_dispatch(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, "    hello\r\nworld");
    f.visual.simulate_keystrokes("cmd-right enter");
    assert_eq!(f.value(), "    hello\r\n    \r\nworld");
    f.visual.simulate_input("🌍");
    assert_eq!(f.value(), "    hello\r\n    🌍\r\nworld");
    f.visual.simulate_keystrokes("cmd-z");
    assert_eq!(f.value(), "    hello\r\n    \r\nworld");
    f.visual.simulate_keystrokes("cmd-shift-z cmd-s");
    assert_eq!(std::fs::read_to_string(&f.path).unwrap(), f.value());
    assert!(
        !f.view
            .read_with(&f.visual, |editor, _| editor.document.dirty())
    );
}
#[gpui::test]
fn close_requires_decision_and_cancel_keeps_changes(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, "original");
    f.visual.simulate_input("edited ");
    f.visual.simulate_keystrokes("cmd-w");
    assert!(f.view.read_with(&f.visual, |editor, _| editor.pending
        == Some(Pending::Close)));
    f.visual.simulate_input("must not type into decision");
    assert_eq!(f.value(), "edited original");
    f.visual.simulate_keystrokes("escape");
    assert!(
        f.view
            .read_with(&f.visual, |editor, _| editor.pending.is_none())
    );
    assert_eq!(std::fs::read_to_string(&f.path).unwrap(), "original");
}
#[gpui::test]
fn pointer_places_caret_on_correct_line_and_unicode_boundary(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, "first\nsecond\n🌍 third");
    let bounds = f.visual.debug_bounds("editor-surface").unwrap();
    let position = point(bounds.left() + px(65.), bounds.top() + px(25.));
    f.visual.simulate_mouse_down(
        position,
        gpui::MouseButton::Left,
        gpui::Modifiers::default(),
    );
    f.visual.simulate_mouse_up(
        position,
        gpui::MouseButton::Left,
        gpui::Modifiers::default(),
    );
    f.visual.simulate_input("new ");
    assert_eq!(f.value(), "first\nnew second\n🌍 third");
}
#[gpui::test]
fn find_replace_all_is_undoable_and_disk_conflict_keeps_edits(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, "one 🌍\none 🌍\n");
    f.view.update(&mut f.visual, |editor, cx| {
        editor.query.update(cx, |input, cx| input.set("one", cx));
        editor
            .replacement
            .update(cx, |input, cx| input.set("two", cx));
    });
    let view = f.view.clone();
    f.visual.update(|window, cx| {
        view.update(cx, |editor, cx| {
            editor.command(Command::ReplaceAll, window, cx)
        })
    });
    assert_eq!(f.value(), "two 🌍\ntwo 🌍\n");
    f.visual.simulate_keystrokes("cmd-z");
    assert_eq!(f.value(), "one 🌍\none 🌍\n");
    f.visual.simulate_input("edited ");
    std::fs::write(&f.path, "external").unwrap();
    f.visual.simulate_keystrokes("cmd-s");
    assert_eq!(std::fs::read_to_string(&f.path).unwrap(), "external");
    assert!(f.view.read_with(&f.visual, |editor, _| {
        editor.notice.as_ref().unwrap().contains("changed on disk")
    }));
}
