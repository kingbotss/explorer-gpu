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
        Self::with_extension(cx, text, "txt")
    }
    fn with_extension(cx: &mut TestAppContext, text: &str, extension: &str) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "explorer-editor-ui-{}-{}.{extension}",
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
        self.scroll_with_modifiers(delta, gpui::Modifiers::default());
    }
    fn scroll_with_modifiers(&mut self, delta: gpui::ScrollDelta, modifiers: gpui::Modifiers) {
        let bounds = self.visual.debug_bounds("editor-surface").unwrap();
        let position = point(bounds.left() + px(100.), bounds.top() + px(100.));
        self.visual.simulate_mouse_move(position, None, modifiers);
        self.visual.simulate_event(gpui::ScrollWheelEvent {
            position,
            delta,
            modifiers,
            ..Default::default()
        });
        self.visual.run_until_parked();
    }
}
#[gpui::test]
fn horizontal_trackpad_scroll_is_precise_and_does_not_change_document(cx: &mut TestAppContext) {
    let text = "abcdef🌍".repeat(100);
    let mut f = Fixture::new(cx, &text);
    f.scroll(gpui::ScrollDelta::Pixels(point(px(-4.), px(0.))));
    f.view.read_with(&f.visual, |editor, _| {
        assert_eq!(editor.left, px(4.));
        assert_eq!(editor.scroll_y, px(0.));
        assert_eq!(editor.document.buffer.text.cursor, 0);
        assert!(!editor.document.dirty());
    });
    assert_eq!(f.value(), text);
}
#[gpui::test]
fn shift_wheel_scrolls_sideways_without_vertical_drift(cx: &mut TestAppContext) {
    let text = (0..200)
        .map(|_| format!("{}\n", "long text ".repeat(100)))
        .collect::<String>();
    let mut f = Fixture::new(cx, &text);
    f.scroll_with_modifiers(
        gpui::ScrollDelta::Lines(point(0., -4.)),
        gpui::Modifiers {
            shift: true,
            ..Default::default()
        },
    );
    f.view.read_with(&f.visual, |editor, _| {
        assert!(editor.left > px(0.));
        assert_eq!(editor.scroll_y, px(0.));
    });
}
#[gpui::test]
fn horizontal_scrolling_clamps_at_real_text_end_and_short_files_do_not_pan(
    cx: &mut TestAppContext,
) {
    let mut f = Fixture::new(cx, &"abcdef🌍".repeat(100));
    f.scroll(gpui::ScrollDelta::Pixels(point(px(-100_000.), px(0.))));
    f.view.read_with(&f.visual, |editor, _| {
        let bar =
            super::horizontal_scrollbar(editor.bounds.unwrap(), editor.content_width, editor.left)
                .unwrap();
        assert_eq!(editor.left, bar.max_scroll);
        assert!(
            editor.layout[0].line.width - editor.left <= super::text_width(editor.bounds.unwrap())
        );
    });
    f.scroll(gpui::ScrollDelta::Pixels(point(px(100_000.), px(0.))));
    assert_eq!(f.view.read_with(&f.visual, |editor, _| editor.left), px(0.));
    let mut short = Fixture::new(cx, "short");
    short.scroll(gpui::ScrollDelta::Pixels(point(px(-100.), px(0.))));
    assert_eq!(
        short.view.read_with(&short.visual, |editor, _| editor.left),
        px(0.)
    );
}
#[gpui::test]
fn horizontal_thumb_drags_outside_surface_and_track_clicks_work(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, &"long line ".repeat(200));
    let bar = f.view.read_with(&f.visual, |editor, _| {
        super::horizontal_scrollbar(editor.bounds.unwrap(), editor.content_width, editor.left)
            .unwrap()
    });
    let from = point(bar.thumb.left() + px(4.), bar.thumb.top() + px(2.));
    let to = point(bar.track.right() + px(30.), bar.track.top() - px(60.));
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
        assert_eq!(editor.left, bar.max_scroll);
        assert!(editor.scrollbar_drag.is_none());
        assert!(!editor.document.dirty());
    });
    let target = point(
        bar.track.left() + bar.track.size.width * 0.25,
        bar.track.top() + px(5.),
    );
    f.visual
        .simulate_mouse_down(target, gpui::MouseButton::Left, gpui::Modifiers::default());
    f.visual
        .simulate_mouse_up(target, gpui::MouseButton::Left, gpui::Modifiers::default());
    assert!(
        f.view
            .read_with(&f.visual, |editor, _| editor.left < bar.max_scroll * 0.5)
    );
}
#[gpui::test]
fn wrapping_resets_horizontal_scroll_and_width_refreshes_after_edits_and_undo(
    cx: &mut TestAppContext,
) {
    let mut f = Fixture::new(cx, &"long line ".repeat(200));
    f.scroll(gpui::ScrollDelta::Pixels(point(px(-200.), px(0.))));
    let view = f.view.clone();
    f.visual.update(|window, cx| {
        view.update(cx, |editor, cx| editor.command(Command::Wrap, window, cx))
    });
    f.visual.run_until_parked();
    f.scroll(gpui::ScrollDelta::Pixels(point(px(-200.), px(0.))));
    assert_eq!(f.view.read_with(&f.visual, |editor, _| editor.left), px(0.));
    f.visual.update(|window, cx| {
        view.update(cx, |editor, cx| editor.command(Command::Wrap, window, cx))
    });
    f.visual.simulate_keystrokes("cmd-a");
    f.visual.simulate_input("x");
    f.scroll(gpui::ScrollDelta::Pixels(point(px(-200.), px(0.))));
    assert_eq!(f.view.read_with(&f.visual, |editor, _| editor.left), px(0.));
    f.visual.simulate_keystrokes("cmd-z");
    f.scroll(gpui::ScrollDelta::Pixels(point(px(-200.), px(0.))));
    assert!(
        f.view
            .read_with(&f.visual, |editor, _| editor.left > px(0.))
    );
}
#[gpui::test]
fn horizontal_extent_is_stable_when_longest_line_is_offscreen(cx: &mut TestAppContext) {
    let text = format!("{}\n{}", "long line ".repeat(200), "short\n".repeat(200));
    let mut f = Fixture::new(cx, &text);
    let width = f
        .view
        .read_with(&f.visual, |editor, _| editor.content_width);
    f.scroll(gpui::ScrollDelta::Pixels(point(px(-200.), px(-100_000.))));
    f.view.read_with(&f.visual, |editor, _| {
        assert_eq!(editor.content_width, width);
        assert_eq!(editor.left, px(200.));
    });
}
#[gpui::test]
fn caret_mouse_hit_testing_and_keyboard_reveal_follow_horizontal_offset(cx: &mut TestAppContext) {
    let text = "abcdef🌍".repeat(100);
    let mut f = Fixture::new(cx, &text);
    f.scroll(gpui::ScrollDelta::Pixels(point(px(-200.), px(0.))));
    let (position, expected) = f.view.read_with(&f.visual, |editor, _| {
        let bounds = editor.bounds.unwrap();
        let row = &editor.layout[0];
        (
            point(bounds.left() + px(90.), bounds.top() + px(8.)),
            row.row.range.start + row.line.closest_index_for_x(px(26.) + editor.left),
        )
    });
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
    f.visual.simulate_input("X");
    let mut expected_text = text.clone();
    expected_text.insert(expected, 'X');
    assert_eq!(f.value(), expected_text);
    f.visual.simulate_keystrokes("cmd-right");
    assert!(
        f.view
            .read_with(&f.visual, |editor, _| editor.left > px(200.))
    );
    f.visual.simulate_keystrokes("cmd-left");
    assert_eq!(f.view.read_with(&f.visual, |editor, _| editor.left), px(0.));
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

#[gpui::test]
fn json_validation_highlights_invalid_line_without_modifying_text(cx: &mut TestAppContext) {
    let f = Fixture::with_extension(cx, "{\n  \"a\":\n}", "json");
    f.view.read_with(&f.visual, |editor, _| {
        let issue = editor.json_issue.as_ref().unwrap();
        assert!(issue.line >= 2);
        assert!(!editor.document.dirty());
    });
}
#[gpui::test]
fn json_format_preserves_duplicate_keys_large_numbers_and_undo(cx: &mut TestAppContext) {
    let original = r#"{"a":900719925474099312345,"a":1e999,"text":"తెలుగు"}"#;
    let mut f = Fixture::with_extension(cx, original, "json");
    let view = f.view.clone();
    f.visual.update(|window, cx| {
        view.update(cx, |editor, cx| {
            editor.command(Command::FormatJson, window, cx)
        })
    });
    let value = f.value();
    assert!(value.contains("900719925474099312345"));
    assert!(value.contains("1e999"));
    assert_eq!(value.matches("\"a\"").count(), 2);
    assert!(value.contains('\n'));
    assert!(crate::json_tools::validate(&value).is_ok());
    f.visual.simulate_keystrokes("cmd-z");
    assert_eq!(f.value(), original);
}
#[gpui::test]
fn go_to_line_handles_crlf_and_unicode_column_boundaries(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, "first\r\na🌍bc\r\nlast");
    let view = f.view.clone();
    f.visual.update(|window, cx| {
        view.update(cx, |editor, cx| {
            editor.goto.update(cx, |input, cx| input.set("2:3", cx));
            editor.command(Command::GoTo, window, cx);
        })
    });
    f.visual.simulate_input("X");
    assert_eq!(f.value(), "first\r\na🌍Xbc\r\nlast");
}
#[gpui::test]
fn periodic_editor_recovery_preserves_original_and_clears_after_save(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, "original");
    f.visual.simulate_input("new ");
    let store = f
        .view
        .read_with(&f.visual, |editor, _| editor.recovery.clone());
    f.visual
        .executor()
        .advance_clock(std::time::Duration::from_secs(3));
    f.visual.run_until_parked();
    let records = store.list().unwrap();
    assert_eq!(records.len(), 1);
    assert_eq!(store.read(&records[0].file).unwrap().text, "new original");
    assert_eq!(std::fs::read_to_string(&f.path).unwrap(), "original");
    f.visual.simulate_keystrokes("cmd-s");
    assert!(store.list().unwrap().is_empty());
}

#[gpui::test]
fn quit_after_cancelled_editor_review_can_be_retried_and_saved(cx: &mut TestAppContext) {
    use crate::editor_quit::testing as quit;
    let mut f = Fixture::new(cx, "original");
    f.visual.simulate_input("edited ");
    f.visual.update(|_, cx| quit::install(cx));
    assert_eq!(quit::request(), 0);
    quit::drain();
    assert_eq!(quit::terminated(), 0);
    assert!(
        f.view
            .read_with(&f.visual, |editor, _| editor.pending == Some(Pending::Quit))
    );
    assert_eq!(quit::revealed().len(), 1);
    f.visual.simulate_keystrokes("escape");
    quit::drain();
    assert!(quit::idle());
    assert!(
        f.view
            .read_with(&f.visual, |editor, _| editor.pending.is_none())
    );
    assert_eq!(f.value(), "edited original");
    quit::request();
    quit::drain();
    f.visual.simulate_keystrokes("cmd-s");
    quit::drain();
    assert_eq!(quit::terminated(), 1);
    assert_eq!(std::fs::read_to_string(&f.path).unwrap(), "edited original");
}
#[gpui::test]
fn quitting_with_multiple_dirty_editors_saves_all_before_native_shutdown(cx: &mut TestAppContext) {
    use crate::editor_quit::testing as quit;
    let mut first = Fixture::new(cx, "first");
    let mut second = Fixture::new(cx, "second");
    first.visual.simulate_input("new ");
    second.visual.simulate_input("new ");
    first.visual.update(|_, cx| quit::install(cx));
    quit::request();
    quit::drain();
    assert_eq!(quit::terminated(), 0);
    first.visual.simulate_keystrokes("cmd-s");
    quit::drain();
    assert_eq!(quit::terminated(), 0);
    second.visual.simulate_keystrokes("cmd-s");
    quit::drain();
    assert_eq!(quit::terminated(), 1);
    assert_eq!(std::fs::read_to_string(&first.path).unwrap(), "new first");
    assert_eq!(std::fs::read_to_string(&second.path).unwrap(), "new second");
}
#[gpui::test]
fn discarding_last_dirty_editor_finishes_quit_without_stale_callback(cx: &mut TestAppContext) {
    use crate::editor_quit::testing as quit;
    let mut f = Fixture::new(cx, "original");
    f.visual.simulate_input("edited ");
    f.visual.update(|_, cx| quit::install(cx));
    quit::request();
    quit::drain();
    let view = f.view.clone();
    f.visual.update(|window, cx| {
        view.update(cx, |editor, cx| {
            editor.command(Command::Discard, window, cx)
        })
    });
    quit::drain();
    assert_eq!(quit::terminated(), 1);
    assert!(quit::idle());
    assert_eq!(std::fs::read_to_string(&f.path).unwrap(), "original");
}
