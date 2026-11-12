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
    fn scroll(&mut self, delta: gpui::ScrollDelta) {
        let bounds = self.visual.debug_bounds("editor-surface").unwrap();
        let position = point(bounds.left() + px(100.), bounds.top() + px(100.));
        self.visual
            .simulate_mouse_move(position, None, gpui::Modifiers::default());
        self.visual.simulate_event(gpui::ScrollWheelEvent {
            position,
            delta,
            ..Default::default()
        });
        self.visual.run_until_parked();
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
#[gpui::test]
fn vertical_mouse_wheel_moves_rendered_text_without_moving_caret(cx: &mut TestAppContext) {
    let text = (0..200).map(|i| format!("line {i}\n")).collect::<String>();
    let mut f = Fixture::new(cx, &text);
    f.scroll(gpui::ScrollDelta::Lines(point(0., -6.)));
    assert!(f.view.read_with(
        &f.visual,
        |editor, _| editor.layout.first().unwrap().row.line > 1
    ));
    assert_eq!(
        f.view
            .read_with(&f.visual, |editor, _| editor.document.buffer.text.cursor),
        0
    );
    assert_eq!(f.value(), text);
}
#[gpui::test]
fn small_trackpad_delta_moves_content_without_waiting_for_a_full_line(cx: &mut TestAppContext) {
    let text = (0..200).map(|i| format!("line {i}\n")).collect::<String>();
    let mut f = Fixture::new(cx, &text);
    f.scroll(gpui::ScrollDelta::Pixels(point(px(0.), px(-4.))));
    assert!(
        f.view
            .read_with(&f.visual, |editor, _| editor.layout.first().unwrap().y
                < px(0.))
    );
}
#[gpui::test]
fn scrolling_clamps_at_ends_and_last_line_can_be_fully_seen(cx: &mut TestAppContext) {
    let text = (0..200).map(|i| format!("line {i}\n")).collect::<String>();
    let mut f = Fixture::new(cx, &text);
    f.scroll(gpui::ScrollDelta::Pixels(point(px(0.), px(-100_000.))));
    f.view.read_with(&f.visual, |editor, _| {
        let bounds = editor.bounds.unwrap();
        let last = editor.layout.last().unwrap();
        assert_eq!(last.row.range.end, editor.document.buffer.text.value.len());
        assert!(last.y + px(editor.font_size + 8.) <= bounds.size.height + px(0.01));
        assert!(
            super::scrollbar(
                bounds,
                editor.total_rows,
                px(editor.font_size + 8.),
                editor.scroll_y
            )
            .is_some()
        );
    });
    f.scroll(gpui::ScrollDelta::Pixels(point(px(0.), px(100_000.))));
    assert_eq!(
        f.view.read_with(&f.visual, |editor, _| editor.scroll_y),
        px(0.)
    );
}
#[gpui::test]
fn scrollbar_can_be_dragged_outside_surface_without_editing_document(cx: &mut TestAppContext) {
    let text = (0..200).map(|i| format!("line {i}\n")).collect::<String>();
    let mut f = Fixture::new(cx, &text);
    let bar = f.view.read_with(&f.visual, |editor, _| {
        super::scrollbar(
            editor.bounds.unwrap(),
            editor.total_rows,
            px(editor.font_size + 8.),
            editor.scroll_y,
        )
        .unwrap()
    });
    let from = point(bar.thumb.left() + px(2.), bar.thumb.top() + px(5.));
    let to = point(bar.track.left() - px(80.), bar.track.bottom() + px(30.));
    f.visual
        .simulate_mouse_move(from, None, gpui::Modifiers::default());
    f.visual
        .simulate_mouse_down(from, gpui::MouseButton::Left, gpui::Modifiers::default());
    f.visual.simulate_mouse_move(
        to,
        Some(gpui::MouseButton::Left),
        gpui::Modifiers::default(),
    );
    f.visual
        .simulate_mouse_up(to, gpui::MouseButton::Left, gpui::Modifiers::default());
    f.view.read_with(&f.visual, |editor, _| {
        assert_eq!(editor.scroll_y, bar.max_scroll);
        assert!(editor.scrollbar_drag.is_none());
        assert_eq!(editor.document.buffer.text.cursor, 0);
        assert!(!editor.document.dirty());
    });
}
#[gpui::test]
fn scrollbar_track_click_pages_to_clicked_position(cx: &mut TestAppContext) {
    let text = (0..200).map(|i| format!("line {i}\n")).collect::<String>();
    let mut f = Fixture::new(cx, &text);
    let bar = f.view.read_with(&f.visual, |editor, _| {
        super::scrollbar(
            editor.bounds.unwrap(),
            editor.total_rows,
            px(editor.font_size + 8.),
            editor.scroll_y,
        )
        .unwrap()
    });
    let target = point(
        bar.track.left() + px(5.),
        bar.track.top() + bar.track.size.height * 0.75,
    );
    f.visual
        .simulate_mouse_down(target, gpui::MouseButton::Left, gpui::Modifiers::default());
    f.visual
        .simulate_mouse_up(target, gpui::MouseButton::Left, gpui::Modifiers::default());
    assert!(f.view.read_with(&f.visual, |editor, _| editor.scroll_y
        > bar.max_scroll * 0.5));
}
#[gpui::test]
fn caret_click_after_partial_scroll_uses_visible_line(cx: &mut TestAppContext) {
    let text = (0..200).map(|i| format!("line {i}\n")).collect::<String>();
    let mut f = Fixture::new(cx, &text);
    f.scroll(gpui::ScrollDelta::Pixels(point(px(0.), px(-25.))));
    let bounds = f.visual.debug_bounds("editor-surface").unwrap();
    let point = point(bounds.left() + px(65.), bounds.top() + px(20.));
    f.visual
        .simulate_mouse_down(point, gpui::MouseButton::Left, gpui::Modifiers::default());
    f.visual
        .simulate_mouse_up(point, gpui::MouseButton::Left, gpui::Modifiers::default());
    f.visual.simulate_input("NEW ");
    assert!(f.value().starts_with("line 0\nline 1\nNEW line 2\n"));
}
#[gpui::test]
fn wrapped_lines_scroll_and_short_files_stay_at_zero(cx: &mut TestAppContext) {
    let mut short = Fixture::new(cx, "one line");
    short.scroll(gpui::ScrollDelta::Pixels(point(px(0.), px(-100.))));
    assert_eq!(
        short
            .view
            .read_with(&short.visual, |editor, _| editor.scroll_y),
        px(0.)
    );
    let mut wrapped = Fixture::new(cx, &"long line ".repeat(2_000));
    let view = wrapped.view.clone();
    wrapped.visual.update(|window, cx| {
        view.update(cx, |editor, cx| editor.command(Command::Wrap, window, cx))
    });
    wrapped.visual.run_until_parked();
    wrapped.scroll(gpui::ScrollDelta::Pixels(point(px(0.), px(-100.))));
    assert!(
        wrapped
            .view
            .read_with(&wrapped.visual, |editor, _| editor.scroll_y > px(0.)
                && editor.layout.first().unwrap().row.line == 1)
    );
}
