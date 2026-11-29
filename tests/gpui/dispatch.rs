use super::{Entry, Explorer, Modal, Session, Sort, Tab};
use explorer::views::{Column, Group, View};
use gpui::{
    AppContext, Entity, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, Pixels, Point,
    TestAppContext, VisualTestContext, point, px,
};
use std::path::PathBuf;
use std::{
    prelude::v1::test,
    sync::atomic::{AtomicUsize, Ordering as AtomicOrdering},
};
static NEXT: AtomicUsize = AtomicUsize::new(0);
struct Fixture {
    path: PathBuf,
    expected: PathBuf,
    view: Entity<Explorer>,
    visual: VisualTestContext,
}
impl Fixture {
    fn new(cx: &mut TestAppContext, grid: bool, link: bool) -> Self {
        let path = std::env::temp_dir().join(format!(
            "explorer-ui-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, AtomicOrdering::Relaxed)
        ));
        std::fs::create_dir_all(path.join("folder")).unwrap();
        let expected = if link {
            std::os::unix::fs::symlink("folder", path.join("folder link")).unwrap();
            path.join("folder link")
        } else {
            path.join("folder")
        };
        let window = cx.add_window(|window, cx| {
            let mut view = Explorer::new(window, cx);
            // Replace the initial asynchronous listing with an isolated fixture.
            view.tabs = vec![Tab::new(999, path.clone())];
            view.active = 0;
            view.tabs[0].entries = vec![Entry::read(expected.clone()).unwrap()];
            view.visible = vec![0];
            view.settings = Session {
                grid,
                ..Default::default()
            };
            view
        });
        let view = window.root(cx).unwrap();
        let visual = VisualTestContext::from_window(*window, cx);
        visual.run_until_parked();
        Self {
            path,
            expected,
            view,
            visual,
        }
    }
    fn point(&mut self, selector: &'static str) -> Point<Pixels> {
        let b = self
            .visual
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("{selector} must render"));
        point(b.left() + px(10.), b.top() + px(10.))
    }
    fn click(&mut self, pos: Point<Pixels>, modifiers: Modifiers, count: usize, jitter: bool) {
        self.visual.simulate_mouse_move(pos, None, modifiers);
        self.visual.simulate_event(MouseDownEvent {
            button: MouseButton::Left,
            position: pos,
            modifiers,
            click_count: count,
            first_mouse: false,
        });
        let up = if jitter {
            let p = pos + point(px(3.), px(2.));
            self.visual
                .simulate_mouse_move(p, MouseButton::Left, modifiers);
            p
        } else {
            pos
        };
        self.visual.simulate_event(MouseUpEvent {
            button: MouseButton::Left,
            position: up,
            modifiers,
            click_count: count,
        });
    }
    fn double(&mut self, modifiers: Modifiers, native: bool, jitter: bool) {
        let p = self.point("first-file-row");
        self.click(p, modifiers, 1, jitter);
        self.click(p, modifiers, if native { 2 } else { 1 }, jitter);
    }
    fn select_then_finish_sequence(&mut self) {
        let p = self.point("first-file-row");
        self.click(p, Modifiers::none(), 1, false);
        self.visual
            .read(|cx| assert!(self.view.read(cx).tab().selected.contains(&self.expected)));
        let view = self.view.clone();
        self.visual
            .update(|_, cx| view.update(cx, |view, _| view.clicks.clear()));
    }
    fn assert_open(&self) {
        self.visual
            .read(|cx| assert_eq!(self.view.read(cx).tab().path, self.expected));
    }
    fn finish_sizes(&mut self) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        loop {
            let view = self.view.clone();
            let done = self.visual.update(|_, cx| {
                view.update(cx, |view, cx| {
                    view.poll(cx);
                    view.size_worker.is_none()
                })
            });
            if done {
                return;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "folder size worker timed out"
            );
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    }
    fn menu_click(&mut self, command: &'static str, item: &'static str) {
        let p = self.point(command);
        self.click(p, Modifiers::none(), 1, false);
        let p = self.point(item);
        self.click(p, Modifiers::none(), 1, false);
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        self.visual.update(|window, _| window.remove_window());
        let _ = std::fs::remove_dir_all(&self.path);
    }
}
fn file_entries(path: &std::path::Path, names: &[&str]) -> Vec<Entry> {
    names
        .iter()
        .map(|name| {
            let file = path.join(name);
            std::fs::write(&file, name).unwrap();
            Entry::read(file).unwrap()
        })
        .collect()
}
#[gpui::test]
fn shift_selection_keeps_its_anchor_path_after_sorting(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, false, false);
    let entries = file_entries(&f.path, &["a", "b", "c", "d"]);
    let view = f.view.clone();
    let expected: std::collections::HashSet<PathBuf> =
        [f.path.join("a"), f.path.join("b")].into_iter().collect();
    f.visual.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.tab_mut().entries = entries;
            view.rebuild(cx);
            view.select(0, Modifiers::none(), cx);
            view.descending = true;
            view.rebuild(cx);
            view.select(
                2,
                Modifiers {
                    shift: true,
                    ..Modifiers::none()
                },
                cx,
            );
            assert_eq!(view.tab().selected, expected);
        })
    });
}
#[gpui::test]
fn shift_selection_anchor_survives_a_refreshed_listing(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, false, false);
    let entries = file_entries(&f.path, &["a", "b", "c", "d"]);
    let refreshed = file_entries(&f.path, &["a", "aa", "b", "c", "d"]);
    let expected: std::collections::HashSet<PathBuf> =
        [f.path.join("b"), f.path.join("c"), f.path.join("d")]
            .into_iter()
            .collect();
    let view = f.view.clone();
    f.visual.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.tab_mut().entries = entries;
            view.rebuild(cx);
            view.select(1, Modifiers::none(), cx);
            view.tx
                .send(super::Message::Loaded {
                    tab: view.tab().id,
                    revision: view.tab().revision,
                    result: Ok(super::Listing {
                        entries: refreshed,
                        ..Default::default()
                    }),
                })
                .unwrap();
            view.poll(cx);
            view.select(
                4,
                Modifiers {
                    shift: true,
                    ..Modifiers::none()
                },
                cx,
            );
            assert_eq!(view.tab().selected, expected);
        })
    });
}
#[gpui::test]
fn arrow_navigation_follows_the_selected_path_after_sorting(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, false, false);
    let entries = file_entries(&f.path, &["a", "b", "c", "d"]);
    let view = f.view.clone();
    f.visual.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.tab_mut().entries = entries;
            view.rebuild(cx);
            view.select(0, Modifiers::none(), cx);
            view.descending = true;
            view.rebuild(cx);
        })
    });
    f.visual.simulate_keystrokes("up");
    f.visual.read(|cx| {
        assert_eq!(
            f.view.read(cx).tab().selected,
            [f.path.join("b")].into_iter().collect()
        )
    });
}
#[gpui::test]
fn failed_cut_can_retry_without_overwriting_a_newer_clipboard(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, false, false);
    let source = f.expected.clone();
    let view = f.view.clone();
    f.visual.update(|_, cx| {
        view.update(cx, |view, _| {
            view.clipboard_version = 41;
            view.cut = true;
            view.clipboard = vec![source.clone()];
            view.finish_cut(41, 41, vec![source.clone()]);
            assert!(view.cut);
            assert_eq!(view.clipboard, [source.clone()]);
            view.clipboard_version = 42;
            view.finish_cut(41, 41, vec![]);
            assert!(view.cut);
            assert_eq!(view.clipboard, [source.clone()]);
            view.finish_cut(42, 43, vec![source]);
            assert!(!view.cut);
            assert!(view.clipboard.is_empty());
        })
    });
}
#[gpui::test]
fn trash_controls_render_and_cancelling_permanent_deletion_keeps_the_item(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, false, false);
    let item = explorer::trash::Item::read(
        &f.expected,
        std::slice::from_ref(&f.path),
        &Default::default(),
    )
    .unwrap();
    let selected = f.expected.clone();
    let view = f.view.clone();
    f.visual.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.tab_mut().path = explorer::trash::home_root();
            view.tab_mut().selected.insert(selected);
            view.modal = Some(Modal::DeleteTrash {
                items: vec![item],
                empty: false,
            });
            cx.notify();
        })
    });
    let cancel = f.point("modal-cancel");
    f.click(cancel, Modifiers::none(), 1, false);
    f.point("command-empty-trash");
    let p = f.point("first-file-row");
    f.visual.simulate_event(MouseDownEvent {
        button: MouseButton::Right,
        position: p,
        modifiers: Modifiers::none(),
        click_count: 1,
        first_mouse: false,
    });
    f.point("menu-restore-trash");
    f.point("menu-delete-forever");
    assert!(f.expected.exists());
    f.visual
        .read(|cx| assert!(f.view.read(cx).running.is_none()));
}
#[gpui::test]
fn dropping_onto_trash_requests_confirmation_without_starting_a_copy(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, false, false);
    let source = f.expected.clone();
    let view = f.view.clone();
    f.visual.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.drop_files(
                vec![source.clone()],
                explorer::trash::home_root(),
                window,
                cx,
            );
            assert!(matches!(&view.modal, Some(Modal::Trash(paths)) if paths == &[source]));
            assert!(view.running.is_none());
        })
    });
    assert!(f.expected.exists());
}
#[gpui::test]
fn list_native_double_click_opens(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, false, false);
    f.double(Modifiers::none(), true, false);
    f.assert_open();
}
#[gpui::test]
fn recorded_150ms_system_threshold_still_accepts_180ms_click_pairs(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, false, false);
    let view = f.view.clone();
    f.visual.update(|_, cx| {
        view.update(cx, |view, _| {
            view.clicks = super::RowClicks::for_system(std::time::Duration::from_millis(150));
        })
    });
    let p = f.point("first-file-row");
    f.click(p, Modifiers::none(), 1, false);
    std::thread::sleep(std::time::Duration::from_millis(180));
    f.click(p, Modifiers::none(), 1, false);
    f.assert_open();
}
#[gpui::test]
fn two_captured_presses_open_even_without_click_completions_or_native_counts(
    cx: &mut TestAppContext,
) {
    let mut f = Fixture::new(cx, false, false);
    let p = f.point("first-file-row");
    f.visual.simulate_mouse_move(p, None, Modifiers::none());
    for _ in 0..2 {
        f.visual.simulate_event(MouseDownEvent {
            button: MouseButton::Left,
            position: p,
            modifiers: Modifiers::none(),
            click_count: 1,
            first_mouse: false,
        });
    }
    f.assert_open();
}
#[gpui::test]
fn icon_then_filename_presses_open_the_same_selected_folder(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, false, false);
    f.select_then_finish_sequence();
    let p = f.point("first-file-row");
    f.click(p, Modifiers::none(), 1, false);
    f.click(p + point(px(120.), px(0.)), Modifiers::none(), 1, false);
    f.assert_open();
}
#[gpui::test]
fn selecting_a_folder_calculates_nested_size_in_the_background(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, false, false);
    std::fs::create_dir(f.expected.join("nested")).unwrap();
    std::fs::write(f.expected.join("nested/file"), [0; 4500]).unwrap();
    std::fs::write(f.expected.join(".hidden"), [0; 100]).unwrap();
    let p = f.point("first-file-row");
    f.click(p, Modifiers::none(), 1, false);
    f.finish_sizes();
    f.visual.read(|cx| {
        let view = f.view.read(cx);
        let entry = &view.tab().entries[0];
        assert_eq!(view.entry_bytes(entry), Some(4600));
        assert!(view.size_label(entry, true).contains("4600 bytes"));
        assert!(view.size_label(entry, true).contains("2 files, 1 folders"));
        assert_eq!(view.tab().path, f.path);
    });
}
#[gpui::test]
fn size_sort_measures_folders_and_uses_content_bytes(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, false, false);
    std::fs::write(f.expected.join("large"), [0; 500]).unwrap();
    let smaller = f.path.join("z-smaller");
    std::fs::create_dir(&smaller).unwrap();
    std::fs::write(smaller.join("small"), [0; 10]).unwrap();
    let view = f.view.clone();
    f.visual.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.tab_mut()
                .entries
                .push(Entry::read(smaller.clone()).unwrap());
            view.rebuild(cx);
        })
    });
    f.menu_click("command-Sort", "menu-sort-size");
    f.finish_sizes();
    // Let the click interval expire before the deferred re-sort moves rows.
    let view = f.view.clone();
    f.visual.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.clicks.clear();
            view.poll(cx);
        })
    });
    f.visual.read(|cx| {
        let view = f.view.read(cx);
        assert_eq!(view.tab().entries[0].path, smaller);
        assert_eq!(view.entry_bytes(&view.tab().entries[1]), Some(500));
    });
}
#[gpui::test]
fn cancelling_folder_size_ignores_worker_results_from_the_previous_generation(
    cx: &mut TestAppContext,
) {
    let mut f = Fixture::new(cx, false, false);
    let view = f.view.clone();
    let path = f.expected.clone();
    f.visual.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.request_sizes(vec![path.clone()], true);
            let generation = view.size_generation;
            view.cancel_sizes();
            view.tx
                .send(super::Message::FolderSize {
                    generation,
                    path: path.clone(),
                    result: Ok(Default::default()),
                })
                .unwrap();
            view.poll(cx);
            assert!(!view.folder_sizes.contains_key(&path));
            assert!(view.size_worker.is_none());
        })
    });
}
#[gpui::test]
fn native_second_press_opens_before_a_lost_release(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, false, false);
    f.select_then_finish_sequence();
    let p = f.point("first-file-row");
    f.click(p, Modifiers::none(), 1, false);
    f.visual.simulate_event(MouseDownEvent {
        button: MouseButton::Left,
        position: p,
        modifiers: Modifiers {
            function: true,
            ..Modifiers::none()
        },
        click_count: 2,
        first_mouse: false,
    });
    f.assert_open();
}
#[gpui::test]
fn selected_grid_folder_opens_on_native_second_press(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, true, false);
    f.select_then_finish_sequence();
    let p = f.point("first-file-row");
    f.click(p, Modifiers::none(), 1, false);
    f.visual.simulate_event(MouseDownEvent {
        button: MouseButton::Left,
        position: p,
        modifiers: Modifiers::none(),
        click_count: 2,
        first_mouse: false,
    });
    f.assert_open();
    // The eventual release cannot start a copy or activate a child row.
    f.visual.simulate_event(MouseUpEvent {
        button: MouseButton::Left,
        position: p + point(px(12.), px(2.)),
        modifiers: Modifiers::none(),
        click_count: 2,
    });
    f.assert_open();
    f.visual
        .read(|cx| assert!(f.view.read(cx).running.is_none()));
}
#[gpui::test]
fn native_release_after_failed_open_preserves_selection_and_does_not_drag(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, false, true);
    f.select_then_finish_sequence();
    std::fs::remove_dir(f.path.join("folder")).unwrap();
    let modifiers = Modifiers {
        platform: true,
        ..Modifiers::none()
    };
    let p = f.point("first-file-row");
    f.click(p, modifiers, 1, false);
    f.visual.simulate_event(MouseDownEvent {
        button: MouseButton::Left,
        position: p,
        modifiers,
        click_count: 2,
        first_mouse: false,
    });
    let up = p + point(px(12.), px(2.));
    f.visual
        .simulate_mouse_move(up, MouseButton::Left, modifiers);
    f.visual.simulate_event(MouseUpEvent {
        button: MouseButton::Left,
        position: up,
        modifiers,
        click_count: 2,
    });
    f.visual.read(|cx| {
        let view = f.view.read(cx);
        assert!(view.tab().selected.contains(&f.expected));
        assert!(view.notice.as_ref().unwrap().1);
        assert!(view.running.is_none());
        assert!(!cx.has_active_drag());
    });
}
#[gpui::test]
fn terminal_remains_available_for_selected_folder_and_background(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, false, false);
    f.select_then_finish_sequence();
    f.point("command-terminal");
    let p = f.point("first-file-row");
    f.visual.simulate_event(MouseDownEvent {
        button: MouseButton::Right,
        position: p,
        modifiers: Modifiers::none(),
        click_count: 1,
        first_mouse: false,
    });
    f.point("menu-terminal");
    f.visual
        .read(|cx| assert_eq!(f.view.read(cx).terminal_path(cx), f.expected));
    f.visual.simulate_keystrokes("escape");
    let b = f.visual.debug_bounds("files-area").unwrap();
    f.visual.simulate_event(MouseDownEvent {
        button: MouseButton::Right,
        position: point(b.right() - px(10.), b.bottom() - px(10.)),
        modifiers: Modifiers::none(),
        click_count: 1,
        first_mouse: false,
    });
    f.point("menu-terminal");
    f.visual
        .read(|cx| assert_eq!(f.view.read(cx).terminal_path(cx), f.path));
}
#[gpui::test]
fn list_synthetic_double_click_opens(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, false, false);
    f.double(Modifiers::none(), false, false);
    f.assert_open();
}
#[gpui::test]
fn fn_flag_does_not_block_list_double_click(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, false, false);
    f.double(
        Modifiers {
            function: true,
            ..Modifiers::none()
        },
        true,
        false,
    );
    f.assert_open();
}
#[gpui::test]
fn fn_flag_with_synthetic_counts_opens(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, false, false);
    f.double(
        Modifiers {
            function: true,
            ..Modifiers::none()
        },
        false,
        false,
    );
    f.assert_open();
}
#[gpui::test]
fn grid_native_double_click_opens(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, true, false);
    f.double(Modifiers::none(), true, false);
    f.assert_open();
}
#[gpui::test]
fn grid_synthetic_fn_double_click_opens(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, true, false);
    f.double(
        Modifiers {
            function: true,
            ..Modifiers::none()
        },
        false,
        false,
    );
    f.assert_open();
}
#[gpui::test]
fn small_pointer_jitter_does_not_turn_click_into_copy(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, false, false);
    f.double(Modifiers::none(), true, true);
    f.assert_open();
    f.visual
        .read(|cx| assert!(f.view.read(cx).running.is_none()));
}
#[gpui::test]
fn single_click_selects_without_opening(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, false, false);
    let p = f.point("first-file-row");
    f.click(p, Modifiers::none(), 1, false);
    f.visual.read(|cx| {
        let v = f.view.read(cx);
        assert_eq!(v.tab().path, f.path);
        assert!(v.tab().selected.contains(&f.expected));
    });
}
#[gpui::test]
fn command_single_click_only_modifies_selection(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, false, false);
    let p = f.point("first-file-row");
    f.click(
        p,
        Modifiers {
            platform: true,
            ..Modifiers::none()
        },
        1,
        false,
    );
    f.visual.read(|cx| {
        assert_eq!(f.view.read(cx).tab().path, f.path);
        assert!(f.view.read(cx).tab().selected.contains(&f.expected));
    });
}

#[gpui::test]
fn selected_folder_enter_still_opens(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, false, false);
    let p = f.point("first-file-row");
    f.click(p, Modifiers::none(), 1, false);
    f.visual.simulate_keystrokes("enter");
    f.assert_open();
}
#[gpui::test]
fn folder_symlink_double_click_opens(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, false, true);
    f.double(Modifiers::none(), true, false);
    f.assert_open();
}
#[gpui::test]
fn new_command_opens_create_folder_dialog(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, false, false);
    f.menu_click("command-New", "menu-new-folder");
    f.visual.read(|cx| {
        assert!(matches!(
            f.view.read(cx).modal,
            Some(Modal::Create {
                directory: true,
                ..
            })
        ))
    });
}
#[gpui::test]
fn view_menu_switches_to_large_icons(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, false, false);
    f.menu_click("command-View", "menu-large-icons");
    f.visual.read(|cx| assert!(f.view.read(cx).settings.grid));
}
#[gpui::test]
fn sort_menu_changes_sort_column(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, false, false);
    f.menu_click("command-Sort", "menu-sort-modified");
    f.visual
        .read(|cx| assert_eq!(f.view.read(cx).sort, Sort::Modified));
}

#[gpui::test]
fn already_selected_list_folder_opens_on_double_click(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, false, false);
    f.select_then_finish_sequence();
    f.double(Modifiers::none(), true, false);
    f.assert_open();
}
#[gpui::test]
fn already_selected_grid_folder_opens_on_double_click(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, true, false);
    f.select_then_finish_sequence();
    f.double(Modifiers::none(), true, false);
    f.assert_open();
}
#[gpui::test]
fn already_selected_folder_opens_with_synthetic_double_click(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, false, false);
    f.select_then_finish_sequence();
    f.double(Modifiers::none(), false, false);
    f.assert_open();
}
#[gpui::test]
fn already_selected_folder_symlink_opens_on_double_click(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, false, true);
    f.select_then_finish_sequence();
    f.double(Modifiers::none(), true, false);
    f.assert_open();
}
#[gpui::test]
fn selected_folder_double_click_wins_over_selection_toggle(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, false, false);
    f.select_then_finish_sequence();
    f.double(
        Modifiers {
            platform: true,
            ..Modifiers::none()
        },
        true,
        false,
    );
    f.assert_open();
}

#[gpui::test]
fn selected_folder_double_click_opens_with_shift_held(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, false, false);
    f.select_then_finish_sequence();
    f.double(
        Modifiers {
            shift: true,
            ..Modifiers::none()
        },
        true,
        false,
    );
    f.assert_open();
}
#[gpui::test]
fn double_click_opens_clicked_folder_from_multiple_selection(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, false, false);
    let other = f.path.join("other");
    std::fs::create_dir(&other).unwrap();
    let view = f.view.clone();
    let selected = f.expected.clone();
    f.visual.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.tab_mut()
                .entries
                .push(Entry::read(other.clone()).unwrap());
            view.visible = vec![0, 1];
            view.tab_mut().selected.extend([selected, other]);
            cx.notify();
        })
    });
    f.visual.run_until_parked();
    f.double(Modifiers::none(), true, false);
    f.assert_open();
}

#[gpui::test]
fn column_drag_updates_width_and_restores_it_after_navigation(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, false, false);
    let view = f.view.clone();
    let old = f.visual.read(|cx| f.view.read(cx).columns[0]);
    let handle_bounds = f.visual.debug_bounds("column-resize-0").unwrap();
    let handle = point(handle_bounds.left() + px(3.), handle_bounds.top() + px(10.));
    f.visual
        .simulate_mouse_move(handle, None, Modifiers::default());
    f.visual
        .simulate_mouse_down(handle, MouseButton::Left, Modifiers::default());
    let end = handle + point(px(60.), px(0.));
    f.visual
        .simulate_mouse_move(end, Some(MouseButton::Left), Modifiers::default());
    f.visual
        .simulate_mouse_up(end, MouseButton::Left, Modifiers::default());
    f.visual
        .read(|cx| assert_eq!(f.view.read(cx).columns[0], old + 60.));
    let original = f.path.clone();
    let elsewhere = f.expected.clone();
    f.visual.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.navigate(elsewhere, cx);
            assert_eq!(view.columns[0], 260.);
            view.navigate(original, cx);
            assert_eq!(view.columns[0], old + 60.);
        })
    });
}
#[gpui::test]
fn batch_rename_displays_preview_before_any_file_is_changed(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, false, false);
    let view = f.view.clone();
    let source = f.path.join("report.txt");
    std::fs::write(&source, "original").unwrap();
    f.visual.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.tabs[0].entries = vec![Entry::read(source.clone()).unwrap()];
            view.rebuild(cx);
            view.select(0, Modifiers::default(), cx);
            view.perform(super::Action::BatchRename, window, cx);
        })
    });
    assert!(f.visual.debug_bounds("rename-preview").is_some());
    assert!(source.exists());
    assert!(!f.path.join("report 001.txt").exists());
    f.visual.simulate_keystrokes("escape");
    assert!(source.exists());
}
#[gpui::test]
fn conflict_buttons_send_choice_with_apply_to_all(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, false, false);
    let view = f.view.clone();
    let (tx, rx) = std::sync::mpsc::channel();
    f.visual.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.conflict = Some(super::Conflict {
                source: f.path.join("source"),
                target: f.path.join("target"),
                reply: tx,
                all: false,
            });
            cx.notify();
        })
    });
    let all = f.point("conflict-all");
    f.click(all, Modifiers::default(), 1, false);
    let choice = f.point("conflict-Keep Both");
    f.click(choice, Modifiers::default(), 1, false);
    let result = rx.recv_timeout(std::time::Duration::from_secs(1)).unwrap();
    assert_eq!(result.action, crate::jobs::ConflictAction::KeepBoth);
    assert!(result.all);
}
#[gpui::test]
fn queued_transfer_starts_only_after_current_job_completes(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, false, false);
    let view = f.view.clone();
    let source = f.path.join("source.txt");
    std::fs::write(&source, "queued").unwrap();
    let target = f.expected.join("source.txt");
    let (tx, rx) = std::sync::mpsc::channel();
    f.visual.update(|_, cx| {
        view.update(cx, |view, cx| {
            let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let control = std::sync::Arc::new(crate::jobs::Control::new(cancel.clone(), true));
            view.running = Some(super::Running {
                size_paths: vec![],
                cancel,
                control,
                rx,
                label: "Held operation".into(),
                bytes: 0,
                worker: None,
                cut_clipboard_version: None,
            });
            view.start(
                crate::jobs::Job::Transfer {
                    paths: vec![source.clone()],
                    destination: f.expected.clone(),
                    cut: false,
                },
                "Queued transfer",
                cx,
            );
            assert_eq!(view.queue.len(), 1);
        })
    });
    assert!(!target.exists());
    tx.send(crate::jobs::JobEvent::Done {
        changes: vec![],
        errors: vec![],
        summary: "Completed".into(),
        remaining_undo: None,
        remaining_cut: None,
        retry: None,
    })
    .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while !target.exists() {
        f.visual
            .update(|_, cx| view.update(cx, |view, cx| view.poll(cx)));
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert_eq!(std::fs::read_to_string(target).unwrap(), "queued");
}
#[gpui::test]
fn workspace_creates_independent_panes_and_keeps_peer_navigation_independent(
    cx: &mut TestAppContext,
) {
    let window = cx.add_window(|window, cx| super::Workspace::new(window, cx));
    let view = window.root(cx).unwrap();
    let mut visual = VisualTestContext::from_window(*window, cx);
    visual.run_until_parked();
    visual.update(|window, cx| {
        view.update(cx, |workspace, cx| {
            if !workspace.split {
                workspace.toggle(window, cx);
            }
            let left = workspace.left.clone();
            let right = workspace.right.as_ref().unwrap().clone();
            let original = left.read(cx).tab().path.clone();
            right.update(cx, |right, cx| {
                right.navigate(PathBuf::from("/private/tmp"), cx)
            });
            assert_eq!(left.read(cx).tab().path, original);
            assert!(left.read(cx).other.is_some());
            assert!(right.read(cx).other.is_some());
        })
    });
}
#[gpui::test]
fn search_filters_apply_to_local_metadata_and_recursive_results_are_not_name_filtered_again(
    cx: &mut TestAppContext,
) {
    let mut f = Fixture::new(cx, false, false);
    let view = f.view.clone();
    let a = f.path.join("report.txt");
    let b = f.path.join("photo.jpg");
    std::fs::write(&a, "invoice paid").unwrap();
    std::fs::write(&b, "image").unwrap();
    f.visual.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.tabs[0].entries = vec![Entry::read(a.clone()).unwrap(), Entry::read(b).unwrap()];
            view.tab_mut().query = "ext:txt max:1KB".into();
            view.rebuild(cx);
            assert_eq!(view.visible.len(), 1);
            view.tab_mut().recursive = true;
            view.tab_mut().query = "content:\"invoice paid\"".into();
            view.tab_mut().entries = vec![Entry::read(a).unwrap()];
            view.rebuild(cx);
            assert_eq!(view.visible.len(), 1);
        })
    });
}

#[gpui::test]
fn workspace_tools_menu_transfers_to_other_pane_without_changing_source(cx: &mut TestAppContext) {
    let root = std::env::temp_dir().join(format!(
        "explorer-workspace-copy-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, AtomicOrdering::Relaxed)
    ));
    let source = root.join("source");
    let dest = root.join("dest");
    std::fs::create_dir_all(&source).unwrap();
    std::fs::create_dir_all(&dest).unwrap();
    let file = source.join("example.txt");
    std::fs::write(&file, "from left pane").unwrap();
    let window = cx.add_window(|window, cx| super::Workspace::new(window, cx));
    let view = window.root(cx).unwrap();
    let mut visual = VisualTestContext::from_window(*window, cx);
    visual.run_until_parked();
    visual.update(|window, cx| {
        view.update(cx, |workspace, cx| {
            if !workspace.split {
                workspace.toggle(window, cx);
            }
            workspace.left.update(cx, |left, cx| {
                left.tabs = vec![Tab::new(765001, source.clone())];
                left.active = 0;
                left.tab_mut().entries = vec![Entry::read(file.clone()).unwrap()];
                left.tab_mut().selected.insert(file.clone());
                left.rebuild(cx);
                left.focus.focus(window);
            });
            workspace.right.as_ref().unwrap().update(cx, |right, cx| {
                right.tabs = vec![Tab::new(765002, dest.clone())];
                right.active = 0;
                right.rebuild(cx);
            });
        })
    });
    visual.run_until_parked();
    let tools = visual.debug_bounds("workspace-tools").unwrap();
    let tools_point = point(tools.left() + px(5.), tools.top() + px(5.));
    visual.simulate_mouse_down(tools_point, MouseButton::Left, Modifiers::default());
    visual.simulate_mouse_up(tools_point, MouseButton::Left, Modifiers::default());
    let b = visual.debug_bounds("copy-other").unwrap();
    let point = point(b.left() + px(5.), b.top() + px(5.));
    visual.simulate_mouse_down(point, MouseButton::Left, Modifiers::default());
    visual.simulate_mouse_up(point, MouseButton::Left, Modifiers::default());
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    loop {
        let done = visual.update(|_, cx| {
            let left = view.read(cx).left.clone();
            left.update(cx, |left, cx| left.poll(cx));
            left.read(cx).running.is_none() && dest.join("example.txt").exists()
        });
        if done {
            break;
        }
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert_eq!(
        std::fs::read_to_string(dest.join("example.txt")).unwrap(),
        "from left pane"
    );
    assert!(file.exists());
    std::fs::remove_dir_all(root).unwrap();
}

#[gpui::test]
fn busy_quit_is_cancelled_with_visible_transfer_window_and_can_be_retried(cx: &mut TestAppContext) {
    use crate::editor_quit::testing as quit;
    let mut f = Fixture::new(cx, false, false);
    let view = f.view.clone();
    let (_tx, rx) = std::sync::mpsc::channel();
    f.visual.update(|_, cx| {
        quit::install(cx);
        view.update(cx, |view, _| {
            let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let control = std::sync::Arc::new(crate::jobs::Control::new(cancel.clone(), true));
            view.running = Some(super::Running {
                size_paths: vec![],
                cancel,
                control,
                rx,
                label: "Paused transfer".into(),
                bytes: 0,
                worker: None,
                cut_clipboard_version: None,
            });
        });
    });
    assert_eq!(quit::request(), 0);
    quit::drain();
    assert_eq!(quit::terminated(), 0);
    assert!(quit::idle());
    assert_eq!(quit::revealed().len(), 1);
    f.visual.read(|cx| {
        let view = f.view.read(cx);
        assert!(view.queue_visible);
        assert!(view.notice.as_ref().unwrap().0.contains("Finish or cancel"));
    });
    f.visual
        .update(|_, cx| view.update(cx, |view, _| view.running = None));
    quit::request();
    quit::drain();
    assert_eq!(quit::terminated(), 1);
}

#[gpui::test]
fn closing_workspace_with_transfers_keeps_window_responsive_until_work_is_done(
    cx: &mut TestAppContext,
) {
    let window = cx.add_window(|window, cx| super::Workspace::new(window, cx));
    let view = window.root(cx).unwrap();
    let mut visual = VisualTestContext::from_window(*window, cx);
    let (_tx, rx) = std::sync::mpsc::channel();
    visual.update(|_, cx| {
        view.update(cx, |workspace, cx| {
            workspace.left.update(cx, |left, _| {
                let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
                let control = std::sync::Arc::new(crate::jobs::Control::new(cancel.clone(), true));
                left.running = Some(super::Running {
                    size_paths: vec![],
                    cancel,
                    control,
                    rx,
                    label: "Working".into(),
                    bytes: 0,
                    worker: None,
                    cut_clipboard_version: None,
                });
            });
            assert!(!workspace.allow_close(cx));
            assert!(workspace.left.read(cx).queue_visible);
            workspace.left.update(cx, |left, _| left.running = None);
            assert!(workspace.allow_close(cx));
        })
    });
}
#[gpui::test]
fn unexpected_view_release_cancels_without_joining_a_blocked_worker_on_ui_thread(
    cx: &mut TestAppContext,
) {
    let mut f = Fixture::new(cx, false, false);
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || {
        let _ = release_rx.recv_timeout(std::time::Duration::from_secs(5));
        let _ = done_tx.send(());
    });
    let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let observed = cancel.clone();
    let (_tx, rx) = std::sync::mpsc::channel();
    f.visual.update(|window, cx| {
        let entity = cx.new(|cx| {
            let mut view = Explorer::new(window, cx);
            let control = std::sync::Arc::new(crate::jobs::Control::new(cancel.clone(), true));
            view.running = Some(super::Running {
                size_paths: vec![],
                cancel,
                control,
                rx,
                label: "Blocked I/O".into(),
                bytes: 0,
                worker: Some(worker),
                cut_clipboard_version: None,
            });
            view
        });
        drop(entity);
    });
    assert!(observed.load(std::sync::atomic::Ordering::Relaxed));
    assert!(
        matches!(
            done_rx.try_recv(),
            Err(std::sync::mpsc::TryRecvError::Empty)
        ),
        "view destruction waited for the blocked worker"
    );
    release_tx.send(()).unwrap();
    done_rx
        .recv_timeout(std::time::Duration::from_secs(1))
        .unwrap();
}

#[gpui::test]
fn workspace_tools_are_beside_theme_and_comparison_is_only_inside_menu(cx: &mut TestAppContext) {
    let window = cx.add_window(|window, cx| super::Workspace::new(window, cx));
    let view = window.root(cx).unwrap();
    let mut visual = VisualTestContext::from_window(*window, cx);
    visual.run_until_parked();
    let header = visual.debug_bounds("workspace-header").unwrap();
    let tools = visual.debug_bounds("workspace-tools").unwrap();
    let theme = visual.debug_bounds("workspace-theme").unwrap();
    assert_eq!(header.size.height, px(36.));
    assert!(tools.right() <= theme.left());
    assert!(visual.debug_bounds("compare-folders").is_none());
    assert!(visual.debug_bounds("workspace-split").is_none());
    let p = point(tools.left() + px(5.), tools.top() + px(5.));
    visual.simulate_mouse_down(p, MouseButton::Left, Modifiers::default());
    visual.simulate_mouse_up(p, MouseButton::Left, Modifiers::default());
    assert!(visual.debug_bounds("compare-folders").is_some());
    // A second click closes the same dropdown, without the outside-click handler reopening it.
    visual.simulate_mouse_down(p, MouseButton::Left, Modifiers::default());
    visual.simulate_mouse_up(p, MouseButton::Left, Modifiers::default());
    // GPUI 0.2.2 retains debug_bounds entries after their elements disappear.
    assert!(!visual.read(|cx| view.read(cx).tools_open));
    visual.simulate_click(p, Modifiers::default());
    assert!(visual.read(|cx| view.read(cx).tools_open));
    visual.simulate_click(
        point(header.left() + px(100.), header.top() + px(10.)),
        Modifiers::default(),
    );
    assert!(!visual.read(|cx| view.read(cx).tools_open));
    visual.simulate_click(p, Modifiers::default());
    visual.simulate_keystrokes("escape");
    assert!(!visual.read(|cx| view.read(cx).tools_open));
}
#[gpui::test]
fn workspace_tools_switch_panes_and_theme_stays_available_in_original_header(
    cx: &mut TestAppContext,
) {
    let window = cx.add_window(|window, cx| super::Workspace::new(window, cx));
    let view = window.root(cx).unwrap();
    let mut visual = VisualTestContext::from_window(*window, cx);
    visual.run_until_parked();
    let initial = visual.read(|cx| view.read(cx).split);
    let tools = visual.debug_bounds("workspace-tools").unwrap();
    let p = point(tools.left() + px(5.), tools.top() + px(5.));
    visual.simulate_mouse_down(p, MouseButton::Left, Modifiers::default());
    visual.simulate_mouse_up(p, MouseButton::Left, Modifiers::default());
    let item = visual.debug_bounds("workspace-split").unwrap();
    let p = point(item.left() + px(10.), item.top() + px(10.));
    visual.simulate_mouse_down(p, MouseButton::Left, Modifiers::default());
    visual.simulate_mouse_up(p, MouseButton::Left, Modifiers::default());
    assert_ne!(visual.read(|cx| view.read(cx).split), initial);
    let before = visual.read(|cx| view.read(cx).left.read(cx).settings.dark);
    let theme = visual.debug_bounds("workspace-theme").unwrap();
    let p = point(theme.left() + px(5.), theme.top() + px(5.));
    visual.simulate_mouse_down(p, MouseButton::Left, Modifiers::default());
    visual.simulate_mouse_up(p, MouseButton::Left, Modifiers::default());
    assert_ne!(
        visual.read(|cx| view.read(cx).left.read(cx).settings.dark),
        before
    );
    assert_eq!(
        visual.debug_bounds("workspace-header").unwrap().size.height,
        px(36.)
    );
}
#[gpui::test]
fn legacy_view_menu_keeps_theme_and_view_items_without_workspace_commands(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, false, false);
    let p = f.point("command-View");
    f.click(p, Modifiers::default(), 1, false);
    assert!(f.visual.debug_bounds("menu-large-icons").is_some());
    assert!(f.visual.debug_bounds("menu-theme").is_some());
    assert!(f.visual.debug_bounds("compare-folders").is_none());
    assert!(f.visual.debug_bounds("workspace-split").is_none());
}

#[gpui::test]
fn copy_as_path_menu_copies_symlink_location_and_clears_cut_state(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, false, true);
    let view = f.view.clone();
    f.visual.update(|_, cx| {
        view.update(cx, |view, _| {
            view.clipboard = vec![f.expected.clone()];
            view.cut = true;
            view.clipboard_version = 42;
        })
    });
    let row = f.point("first-file-row");
    f.visual
        .simulate_mouse_down(row, MouseButton::Right, Modifiers::default());
    let item = f.point("menu-copy-path");
    f.click(item, Modifiers::default(), 1, false);
    assert_eq!(
        f.visual
            .update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text())),
        Some(f.expected.to_str().unwrap().to_owned())
    );
    f.visual.read(|cx| {
        let view = view.read(cx);
        assert!(view.clipboard.is_empty());
        assert!(!view.cut);
        assert_eq!(view.clipboard_version, -1);
        assert!(view.menu.is_none());
    });
}

#[gpui::test]
fn copy_as_path_shortcut_copies_multiple_files_as_plain_text_in_display_order(
    cx: &mut TestAppContext,
) {
    let mut f = Fixture::new(cx, false, false);
    let entries = file_entries(&f.path, &["hello world.txt", "café 'quoted'.json"]);
    let expected = format!(
        "{}\n{}",
        entries[0].path.display(),
        entries[1].path.display()
    );
    let view = f.view.clone();
    f.visual.update(|window, cx| {
        view.update(cx, |view, _| {
            view.tab_mut().selected = entries.iter().map(|entry| entry.path.clone()).collect();
            view.tab_mut().entries = entries;
            view.visible = vec![0, 1];
            view.focus.focus(window);
        })
    });
    f.visual.simulate_keystrokes("alt-cmd-c");
    assert_eq!(
        f.visual
            .update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text())),
        Some(expected)
    );
}

#[gpui::test]
fn copy_as_path_background_menu_uses_current_folder_with_selection(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, false, false);
    f.select_then_finish_sequence();
    let area = f.visual.debug_bounds("files-area").unwrap();
    let empty = point(area.left() + px(20.), area.bottom() - px(20.));
    f.visual
        .simulate_mouse_down(empty, MouseButton::Right, Modifiers::default());
    let item = f.point("menu-copy-path");
    f.click(item, Modifiers::default(), 1, false);
    assert_eq!(
        f.visual
            .update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text())),
        Some(f.path.to_str().unwrap().to_owned())
    );
}

#[gpui::test]
fn completed_folder_deletion_keeps_unrelated_calculated_sizes(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, false, false);
    let sibling = f.path.join("keep");
    std::fs::create_dir(&sibling).unwrap();
    std::fs::write(sibling.join("data"), [0; 1234]).unwrap();
    std::fs::write(f.expected.join("delete-data"), [0; 20]).unwrap();
    let view = f.view.clone();
    f.visual.update(|_, cx| {
        view.update(cx, |view, _| {
            view.request_sizes(
                vec![f.expected.clone(), sibling.clone(), f.path.clone()],
                true,
            );
        })
    });
    f.finish_sizes();
    let moved = f.path.join("deleted");
    std::fs::rename(&f.expected, &moved).unwrap();
    let change = explorer::fs::Change::moved(f.expected.clone(), moved).unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    f.visual.update(|_, cx| {
        view.update(cx, |view, _| {
            let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            view.running = Some(super::Running {
                size_paths: vec![f.expected.clone()],
                control: std::sync::Arc::new(crate::jobs::Control::new(cancel.clone(), true)),
                cancel,
                rx,
                label: "Deleting folder".into(),
                bytes: 0,
                worker: None,
                cut_clipboard_version: None,
            });
        })
    });
    tx.send(crate::jobs::JobEvent::Done {
        changes: vec![change],
        errors: vec![],
        summary: "Deleted".into(),
        remaining_undo: None,
        remaining_cut: None,
        retry: None,
    })
    .unwrap();
    f.visual.update(|_, cx| view.update(cx, |view, cx| {
        view.poll(cx);
        assert!(matches!(view.folder_sizes.get(&sibling), Some(super::SizeValue::Ready(size)) if size.bytes == 1234));
        assert!(!view.folder_sizes.contains_key(&f.expected));
        assert!(!view.folder_sizes.contains_key(&f.path));
    }));
}
#[gpui::test]
fn nested_changes_invalidate_only_the_affected_folder_and_ancestors(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, false, false);
    let sibling = f.path.join("keep");
    std::fs::create_dir(&sibling).unwrap();
    let view = f.view.clone();
    f.visual.update(|_, cx| {
        view.update(cx, |view, _| {
            view.request_sizes(
                vec![f.expected.clone(), sibling.clone(), f.path.clone()],
                true,
            );
        })
    });
    f.finish_sizes();
    f.visual.update(|_, cx| {
        view.update(cx, |view, _| {
            let old_generation = view.size_generation;
            view.invalidate_sizes(&[f.expected.join("new-file")]);
            assert!(!view.folder_sizes.contains_key(&f.expected));
            assert!(!view.folder_sizes.contains_key(&f.path));
            assert!(view.folder_sizes.contains_key(&sibling));
            assert!(view.size_generation > old_generation);
        })
    });
}
#[gpui::test]
fn duplicate_finder_opens_from_tools_within_the_existing_application(cx: &mut TestAppContext) {
    let window = cx.add_window(|window, cx| super::Workspace::new(window, cx));
    let workspace = window.root(cx).unwrap();
    let mut visual = VisualTestContext::from_window(*window, cx);
    visual.run_until_parked();
    let tools = visual.debug_bounds("workspace-tools").unwrap();
    visual.simulate_click(tools.center(), Modifiers::default());
    let item = visual.debug_bounds("find-duplicates").unwrap();
    visual.simulate_click(item.center(), Modifiers::default());
    let left = visual.read(|cx| workspace.read(cx).left.clone());
    let duplicate_id = visual.read(|cx| {
        assert_eq!(cx.windows().len(), 1);
        let left = left.read(cx);
        assert_eq!(left.tabs.len(), 2);
        assert!(left.tab().duplicates.is_some());
        assert_eq!(
            left.settings.tabs.len(),
            1,
            "Tool tabs must not become saved folder tabs"
        );
        left.tab().id
    });
    // The ordinary folder tab stays available, and returning preserves the tool entity.
    let first_id = visual.read(|cx| left.read(cx).tabs[0].id);
    let first = visual
        .debug_bounds(Box::leak(format!("folder-tab-{first_id}").into_boxed_str()))
        .unwrap();
    visual.simulate_click(first.center(), Modifiers::default());
    visual.read(|cx| assert!(left.read(cx).tab().duplicates.is_none()));
    let duplicate = visual
        .debug_bounds(Box::leak(
            format!("folder-tab-{duplicate_id}").into_boxed_str(),
        ))
        .unwrap();
    visual.simulate_click(duplicate.center(), Modifiers::default());
    assert!(visual.debug_bounds("duplicates-scan").is_some());
    visual.simulate_keystrokes("cmd-w");
    visual.read(|cx| {
        assert_eq!(cx.windows().len(), 1);
        assert_eq!(left.read(cx).tabs.len(), 1);
        assert!(left.read(cx).tab().duplicates.is_none());
    });
}
#[gpui::test]
fn command_palette_and_storage_analyzer_tab_open_cleanly(cx: &mut TestAppContext) {
    let window = cx.add_window(|window, cx| super::Workspace::new(window, cx));
    let workspace = window.root(cx).unwrap();
    let mut visual = VisualTestContext::from_window(*window, cx);
    visual.run_until_parked();
    let left = visual.read(|cx| workspace.read(cx).left.clone());
    visual.simulate_keystrokes("cmd-k");
    assert!(visual.debug_bounds("command-palette-input").is_some());
    assert!(visual.debug_bounds("palette-item-0").is_some());
    visual.simulate_keystrokes("escape");
    // GPUI 0.2.2 can retain debug bounds after an element disappears.
    visual.read(|cx| assert!(left.read(cx).modal.is_none()));

    let tools = visual.debug_bounds("workspace-tools").unwrap();
    visual.simulate_click(tools.center(), Modifiers::default());
    let item = visual.debug_bounds("find-large-folders").unwrap();
    visual.simulate_click(item.center(), Modifiers::default());
    visual.read(|cx| {
        let left = left.read(cx);
        assert_eq!(left.tabs.len(), 2);
        assert!(left.tab().storage.is_some());
        assert_eq!(left.settings.tabs.len(), 1);
    });
    assert!(visual.debug_bounds("storage-depth-10").is_some());
    visual.simulate_keystrokes("cmd-w");
    visual.read(|cx| {
        assert_eq!(left.read(cx).tabs.len(), 1);
        assert!(left.read(cx).tab().storage.is_none());
    });
}

fn scroll_fixture(cx: &mut TestAppContext) -> Fixture {
    let mut f = Fixture::new(cx, false, false);
    let names: Vec<_> = (0..240).map(|i| format!("file-{i:03}.txt")).collect();
    let refs: Vec<_> = names.iter().map(String::as_str).collect();
    let entries = file_entries(&f.path, &refs);
    let view = f.view.clone();
    f.visual.simulate_resize(gpui::size(px(1020.), px(640.)));
    f.visual.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.settings.preview = false;
            view.columns = [400., 300., 160., 140.];
            view.tab_mut().entries = entries;
            view.rebuild(cx);
            view.focus.focus(window);
        })
    });
    f.visual.run_until_parked();
    f
}
fn wheel(f: &mut Fixture, delta: gpui::ScrollDelta) {
    let bounds = f.visual.debug_bounds("files-area").unwrap();
    let position = point(bounds.left() + px(80.), bounds.top() + px(100.));
    f.visual
        .simulate_mouse_move(position, None, Modifiers::default());
    f.visual.simulate_event(gpui::ScrollWheelEvent {
        position,
        delta,
        ..Default::default()
    });
    f.visual.run_until_parked();
}
#[gpui::test]
fn vertical_scrolling_at_list_bottom_does_not_move_columns_sideways(cx: &mut TestAppContext) {
    let mut f = scroll_fixture(cx);
    let area = f.visual.debug_bounds("files-area").unwrap();
    wheel(
        &mut f,
        gpui::ScrollDelta::Pixels(point(px(0.), px(-20000.))),
    );
    for _ in 0..3 {
        wheel(&mut f, gpui::ScrollDelta::Pixels(point(px(0.), px(-120.))));
    }
    assert_eq!(f.visual.debug_bounds("files-area").unwrap(), area);
    f.visual.read(|cx| {
        let view = f.view.read(cx);
        assert!(
            view.scroll.0.borrow().base_handle.offset().y < px(-6000.),
            "The list must actually reach the bottom: area={area:?}, offset={:?}, top={}",
            view.files_horizontal_scroll.offset(),
            view.scroll.logical_scroll_top_index()
        );
        assert_eq!(
            view.files_horizontal_scroll.offset().x,
            px(0.),
            "Vertical overscroll became horizontal scrolling"
        );
        assert_eq!(view.files_horizontal_scroll.offset().y, px(0.));
    });
}
#[gpui::test]
fn horizontal_file_list_gestures_do_not_scroll_rows_vertically(cx: &mut TestAppContext) {
    let mut f = scroll_fixture(cx);
    let top = f
        .visual
        .read(|cx| f.view.read(cx).scroll.0.borrow().base_handle.offset().y);
    wheel(&mut f, gpui::ScrollDelta::Pixels(point(px(-160.), px(0.))));
    f.visual.read(|cx| {
        let view = f.view.read(cx);
        assert!(
            view.files_horizontal_scroll.offset().x < px(0.),
            "Wide columns must remain horizontally scrollable"
        );
        assert_eq!(
            view.scroll.0.borrow().base_handle.offset().y,
            top,
            "Horizontal movement became vertical scrolling"
        );
    });
}

fn type_select_fixture(cx: &mut TestAppContext, grid: bool, names: &[&str]) -> Fixture {
    let mut f = Fixture::new(cx, grid, false);
    let entries = file_entries(&f.path, names);
    let view = f.view.clone();
    f.visual.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.tab_mut().entries = entries;
            view.rebuild(cx);
            view.focus.focus(window);
        })
    });
    f.visual.run_until_parked();
    f
}
#[gpui::test]
fn letters_select_names_repeated_letters_cycle_and_escape_keeps_the_match(cx: &mut TestAppContext) {
    let mut f = type_select_fixture(
        cx,
        false,
        &["alpha.txt", "alpine.txt", "beta.txt", "bravo.txt"],
    );
    f.visual.simulate_keystrokes("a l p i");
    f.visual.read(|cx| {
        let view = f.view.read(cx);
        assert_eq!(view.selected(), [f.path.join("alpine.txt")]);
        assert_eq!(view.type_ahead.prefix(), "alpi");
        assert_eq!(view.visible.len(), 4);
        assert!(
            view.tab().query.is_empty(),
            "Type-to-select must not filter the listing"
        );
    });
    f.visual.simulate_keystrokes("escape");
    f.visual.read(|cx| {
        let view = f.view.read(cx);
        assert_eq!(view.selected(), [f.path.join("alpine.txt")]);
        assert!(view.type_ahead.prefix().is_empty());
    });
    f.visual.simulate_keystrokes("b b");
    f.visual
        .read(|cx| assert_eq!(f.view.read(cx).selected(), [f.path.join("bravo.txt")]));
}
#[gpui::test]
fn normal_search_input_keeps_typing_text_instead_of_selecting_files(cx: &mut TestAppContext) {
    let mut f = type_select_fixture(cx, false, &["alpha.txt", "beta.txt"]);
    f.visual.simulate_keystrokes("a");
    f.visual.simulate_keystrokes("cmd-f");
    f.visual.simulate_input("beta");
    f.visual.read(|cx| {
        let view = f.view.read(cx);
        assert_eq!(view.search.read(cx).value(), "beta");
        assert_eq!(view.tab().query, "beta");
        assert_eq!(view.visible.len(), 1);
        assert!(view.type_ahead.prefix().is_empty());
    });
}
#[gpui::test]
fn typing_selects_and_reveals_offscreen_grid_items(cx: &mut TestAppContext) {
    let names: Vec<_> = (0..80)
        .map(|i| format!("file-{i:03}.txt"))
        .chain(std::iter::once("zebra.txt".into()))
        .collect();
    let refs: Vec<_> = names.iter().map(String::as_str).collect();
    let mut f = type_select_fixture(cx, true, &refs);
    f.visual.simulate_resize(gpui::size(px(1020.), px(640.)));
    f.visual.simulate_keystrokes("z");
    f.visual.run_until_parked();
    f.visual.read(|cx| {
        let view = f.view.read(cx);
        assert_eq!(view.selected(), [f.path.join("zebra.txt")]);
        assert!(
            view.scroll.0.borrow().base_handle.offset().y < px(0.),
            "The selected grid row must scroll into view"
        );
        assert!(view.tab().query.is_empty());
        assert_eq!(view.visible.len(), 81);
    });
}

#[gpui::test]
fn every_view_keeps_selected_folder_double_click_working(cx: &mut TestAppContext) {
    for action in [
        super::Action::List,
        super::Action::Grid,
        super::Action::ExtraLargeIcons,
        super::Action::MediumIcons,
        super::Action::SmallIcons,
        super::Action::SimpleList,
        super::Action::Tiles,
        super::Action::Content,
        super::Action::Compact,
    ] {
        let mut f = Fixture::new(cx, false, false);
        let view = f.view.clone();
        f.visual
            .update(|window, cx| view.update(cx, |v, cx| v.perform(action, window, cx)));
        f.visual.run_until_parked();
        f.select_then_finish_sequence();
        f.double(Modifiers::none(), true, false);
        f.assert_open();
    }
}
#[gpui::test]
fn grouped_icons_collapse_and_type_to_select_reopens_group(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, false, false);
    let view = f.view.clone();
    let path = f.path.clone();
    f.visual.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.tab_mut()
                .entries
                .extend(file_entries(&path, &["report.txt", "data.json"]));
            v.perform(super::Action::Grid, window, cx);
            v.perform(super::Action::GroupKind, window, cx);
            assert_eq!(v.visible.len(), 3);
            assert_eq!(v.display_rows.len(), 6);
        })
    });
    f.visual.run_until_parked();
    let position = f.point("group-header-0");
    f.click(position, Modifiers::none(), 1, false);
    f.visual
        .read(|cx| assert_eq!(f.view.read(cx).collapsed.len(), 1));
    f.visual.simulate_keystrokes("f");
    f.visual.read(|cx| {
        let v = f.view.read(cx);
        assert!(v.collapsed.is_empty());
        assert!(v.tab().selected.contains(&f.expected));
    });
    f.visual.simulate_keystrokes("enter");
    f.assert_open();
}
#[gpui::test]
fn reversing_groups_preserves_sort_inside_each_group(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, false, false);
    let view = f.view.clone();
    let path = f.path.clone();
    f.visual.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.tab_mut().entries = file_entries(&path, &["b.txt", "a.txt", "b.json", "a.json"]);
            v.rebuild(cx);
            v.perform(super::Action::GroupKind, window, cx);
            let names = |v: &Explorer| {
                v.visible
                    .iter()
                    .map(|&i| v.tab().entries[i].name.clone())
                    .collect::<Vec<_>>()
            };
            assert_eq!(names(v), ["a.json", "b.json", "a.txt", "b.txt"]);
            v.perform(super::Action::GroupDirection, window, cx);
            assert_eq!(names(v), ["a.txt", "b.txt", "a.json", "b.json"]);
        })
    });
}
#[gpui::test]
fn column_chooser_toggles_reorders_and_restores_folder_layout(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, false, false);
    let view = f.view.clone();
    f.visual.update(|window, cx| {
        view.update(cx, |v, cx| v.perform(super::Action::Columns, window, cx))
    });
    f.visual.run_until_parked();
    let p = f.point("toggle-column-4");
    f.click(p, Modifiers::none(), 1, false);
    let p = f.point("toggle-column-2");
    f.click(p, Modifiers::none(), 1, false);
    let p = f.point("toggle-column-0");
    f.click(p, Modifiers::none(), 1, false);
    let p = f.point("column-up-4");
    f.click(p, Modifiers::none(), 1, false);
    f.visual.update(|window, cx| {
        view.update(cx, |v, cx| {
            assert_eq!(
                v.presentation.order,
                [
                    Column::Name,
                    Column::Modified,
                    Column::Created,
                    Column::Size
                ]
            );
            v.submit_modal(window, cx);
            v.perform(super::Action::GroupExtension, window, cx);
        })
    });
    f.visual.run_until_parked();
    let bounds = f.visual.debug_bounds("column-resize-4").unwrap();
    let start = point(bounds.left() + px(3.), bounds.top() + px(10.));
    f.visual
        .simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
    f.visual.simulate_mouse_move(
        start + point(px(40.), px(0.)),
        Some(MouseButton::Left),
        Modifiers::none(),
    );
    f.visual.simulate_mouse_up(
        start + point(px(40.), px(0.)),
        MouseButton::Left,
        Modifiers::none(),
    );
    let original = f.path.clone();
    let child = f.expected.clone();
    f.visual.update(|_, cx| {
        view.update(cx, |v, cx| {
            assert_eq!(v.presentation.widths[0], 200);
            let old = v.presentation.clone();
            v.navigate(child, cx);
            v.navigate(original, cx);
            assert_eq!(v.presentation, old);
        })
    });
}
#[gpui::test]
fn new_view_and_group_controls_are_reachable_from_view_menu(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, false, false);
    let position = f.point("command-View");
    f.click(position, Modifiers::none(), 1, false);
    let selector: &'static str =
        Box::leak(format!("menu-action-{}", super::Action::GroupMenu as usize).into_boxed_str());
    let bounds = f.visual.debug_bounds(selector).unwrap();
    f.click(bounds.center(), Modifiers::none(), 1, false);
    let selector: &'static str = Box::leak(
        format!("menu-action-{}", super::Action::GroupExtension as usize).into_boxed_str(),
    );
    let bounds = f.visual.debug_bounds(selector).unwrap();
    f.click(bounds.center(), Modifiers::none(), 1, false);
    f.visual
        .read(|cx| assert_eq!(f.view.read(cx).presentation.group, Group::Extension));
    let position = f.point("command-View");
    f.click(position, Modifiers::none(), 1, false);
    let selector: &'static str =
        Box::leak(format!("menu-action-{}", super::Action::Tiles as usize).into_boxed_str());
    let bounds = f.visual.debug_bounds(selector).unwrap();
    f.click(bounds.center(), Modifiers::none(), 1, false);
    f.visual
        .read(|cx| assert_eq!(f.view.read(cx).view(), View::Tiles));
}
#[gpui::test]
fn open_with_dialog_lists_apps_and_another_application_picker(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, false, false);
    let view = f.view.clone();
    let path = f.path.join("file.txt");
    f.visual.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.show_modal(
                Modal::OpenWith {
                    paths: vec![path],
                    applications: vec![crate::native::Application {
                        path: PathBuf::from("/Applications/Example.app"),
                        name: "Example".into(),
                    }],
                },
                "",
                window,
                cx,
            )
        })
    });
    f.visual.run_until_parked();
    assert!(f.visual.debug_bounds("open-with-app-0").is_some());
    assert!(f.visual.debug_bounds("open-with-other").is_some());
    f.visual.simulate_keystrokes("escape");
    f.visual.read(|cx| assert!(f.view.read(cx).modal.is_none()));
}
#[gpui::test]
fn opening_archive_reuses_an_explorer_tab_and_new_tab_uses_containing_folder(
    cx: &mut TestAppContext,
) {
    let mut f = Fixture::new(cx, false, false);
    let path = f.path.join("archive.zip");
    std::fs::write(&path, b"invalid archive").unwrap();
    let entry = Entry::read(path.clone()).unwrap();
    let view = f.view.clone();
    let parent = f.path.clone();
    f.visual.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.open_entry(&entry, window, cx);
            assert_eq!(v.tabs.len(), 2);
            assert!(v.tab().archive.is_some());
            assert_eq!(v.tab().path, path);
            v.open_entry(&entry, window, cx);
            assert_eq!(v.tabs.len(), 2);
            v.perform(super::Action::NewTab, window, cx);
            assert_eq!(v.tab().path, parent);
            assert!(!v.tab().is_tool());
        })
    });
}

#[gpui::test]
fn grouped_list_keeps_scroll_on_refresh_and_vertical_overscroll_stays_in_pane(
    cx: &mut TestAppContext,
) {
    let mut f = scroll_fixture(cx);
    let view = f.view.clone();
    f.visual.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.perform(super::Action::GroupExtension, window, cx)
        })
    });
    f.visual.run_until_parked();
    let area = f.visual.debug_bounds("files-area").unwrap();
    wheel(
        &mut f,
        gpui::ScrollDelta::Pixels(point(px(0.), px(-20000.))),
    );
    for _ in 0..30 {
        wheel(
            &mut f,
            gpui::ScrollDelta::Pixels(point(px(0.), px(-20000.))),
        );
    }
    let top = f
        .visual
        .read(|cx| f.view.read(cx).grouped_scroll.logical_scroll_top().item_ix);
    assert!(
        top > 220,
        "grouped list must actually scroll: top={top}, area={area:?}"
    );
    f.visual
        .update(|_, cx| view.update(cx, |v, cx| v.rebuild(cx)));
    f.visual.run_until_parked();
    f.visual.read(|cx| {
        assert_eq!(
            f.view.read(cx).grouped_scroll.logical_scroll_top().item_ix,
            top
        )
    });
    for _ in 0..3 {
        wheel(&mut f, gpui::ScrollDelta::Pixels(point(px(0.), px(-120.))));
    }
    assert_eq!(f.visual.debug_bounds("files-area").unwrap(), area);
    f.visual
        .read(|cx| assert_eq!(f.view.read(cx).files_horizontal_scroll.offset().x, px(0.)));
}
#[gpui::test]
fn changing_view_invalidates_group_row_heights(cx: &mut TestAppContext) {
    let mut f = scroll_fixture(cx);
    let view = f.view.clone();
    f.visual.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.perform(super::Action::GroupExtension, window, cx)
        })
    });
    f.visual.run_until_parked();
    f.visual.update(|window, cx| {
        view.update(cx, |v, cx| v.perform(super::Action::Compact, window, cx))
    });
    f.visual.run_until_parked();
    let bounds = f.visual.debug_bounds("first-file-row").unwrap();
    assert_eq!(bounds.size.height, px(25.));
}

#[gpui::test]
fn grouped_type_to_select_reveals_a_previously_unmeasured_last_row(cx: &mut TestAppContext) {
    let mut f = scroll_fixture(cx);
    let view = f.view.clone();
    let path = f.path.clone();
    f.visual.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.tab_mut()
                .entries
                .extend(file_entries(&path, &["zebra.txt"]));
            v.perform(super::Action::GroupExtension, window, cx);
        })
    });
    f.visual.run_until_parked();
    f.visual.simulate_keystrokes("z");
    f.visual.read(|cx| {
        let v = f.view.read(cx);
        assert!(v.tab().selected.contains(&f.path.join("zebra.txt")));
        assert!(v.grouped_scroll.logical_scroll_top().item_ix > 220);
    });
}

#[gpui::test]
fn screenshot_shortcut_opens_and_reuses_a_tool_tab(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, false, false);
    f.visual.simulate_keystrokes("alt-cmd-s");
    f.visual.read(|cx| {
        let v = f.view.read(cx);
        assert_eq!(v.tabs.len(), 2);
        assert!(v.tab().screenshots.is_some());
        assert_eq!(v.settings.tabs, [f.path.clone()]);
    });
    assert!(f.visual.debug_bounds("screenshots-tool").is_some());
    f.visual.simulate_keystrokes("alt-cmd-s");
    f.visual
        .read(|cx| assert_eq!(f.view.read(cx).tabs.len(), 2));
    f.visual.simulate_keystrokes("cmd-t");
    f.visual.read(|cx| {
        let v = f.view.read(cx);
        assert!(!v.tab().is_tool());
        assert_eq!(v.tab().path, f.path);
    });
}
#[gpui::test]
fn screenshot_command_is_discoverable_in_the_palette(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, false, false);
    let view = f.view.clone();
    f.visual.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.perform(super::Action::CommandPalette, window, cx);
            v.palette_query
                .update(cx, |input, cx| input.set("screenshots", cx));
            let results = v.palette_items(cx);
            assert!(results.iter().any(|r| matches!(
                r.target,
                super::PaletteTarget::Action(super::Action::Screenshots)
            )));
        })
    });
}

#[gpui::test]
fn batch_match_buttons_control_repeated_zeros_in_the_live_preview(cx: &mut TestAppContext) {
    use explorer::batch::MatchScope;
    let mut f = Fixture::new(cx, false, false);
    let view = f.view.clone();
    let source = f.path.join("0001200.txt");
    std::fs::write(&source, b"original").unwrap();
    f.visual.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.tab_mut().entries = vec![Entry::read(source.clone()).unwrap()];
            v.rebuild(cx);
            v.select(0, Modifiers::none(), cx);
            v.perform(super::Action::BatchRename, window, cx);
            v.batch_find.update(cx, |input, cx| input.set("00", cx));
            cx.notify();
        })
    });
    for (selector, scope, expected) in [
        ("batch-match-first", MatchScope::First, "01200.txt"),
        ("batch-match-last", MatchScope::Last, "00012.txt"),
        ("batch-match-all", MatchScope::All, "012.txt"),
        ("batch-match-beginning", MatchScope::Prefix, "01200.txt"),
        ("batch-match-end", MatchScope::Suffix, "00012.txt"),
    ] {
        let p = f.point(selector);
        f.click(p, Modifiers::none(), 1, false);
        f.visual.read(|cx| {
            let v = f.view.read(cx);
            assert_eq!(v.batch_scope, scope);
            let plan = v.batch_plan(cx).unwrap();
            assert_eq!(plan.len(), 1);
            assert_eq!(plan[0].to, f.path.join(expected));
        });
        assert!(source.exists());
        assert!(!f.path.join(expected).exists());
        assert!(f.visual.debug_bounds("rename-preview").is_some());
    }
}
#[gpui::test]
fn batch_dialog_defaults_to_one_match_without_numbering_and_resets_stale_rules(
    cx: &mut TestAppContext,
) {
    use explorer::batch::MatchScope;
    let mut f = Fixture::new(cx, false, false);
    let view = f.view.clone();
    f.visual.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.select(0, Modifiers::none(), cx);
            v.perform(super::Action::BatchRename, window, cx);
            assert_eq!(v.batch_scope, MatchScope::First);
            assert_eq!(v.batch_pattern.read(cx).value(), "{name}{ext}");
            assert!(v.batch_plan(cx).unwrap().is_empty());
            v.batch_find.update(cx, |input, cx| input.set("00", cx));
            v.batch_replace.update(cx, |input, cx| input.set("X", cx));
            v.batch_scope = MatchScope::All;
            v.close_modal(window, cx);
            v.perform(super::Action::BatchRename, window, cx);
            assert_eq!(v.batch_scope, MatchScope::First);
            assert!(v.batch_find.read(cx).value().is_empty());
            assert!(v.batch_replace.read(cx).value().is_empty());
            assert!(v.batch_plan(cx).unwrap().is_empty());
        })
    });
}
#[gpui::test]
fn applying_default_first_match_renames_to_the_previewed_name(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, false, false);
    let view = f.view.clone();
    let source = f.path.join("0001200.txt");
    let target = f.path.join("01200.txt");
    std::fs::write(&source, b"original").unwrap();
    f.visual.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.tab_mut().entries = vec![Entry::read(source.clone()).unwrap()];
            v.rebuild(cx);
            v.select(0, Modifiers::none(), cx);
            v.perform(super::Action::BatchRename, window, cx);
            v.batch_find.update(cx, |input, cx| input.set("00", cx));
            assert_eq!(v.batch_plan(cx).unwrap()[0].to, target);
            v.submit_modal(window, cx);
            assert!(v.modal.is_none());
        })
    });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    loop {
        let done = f.visual.update(|_, cx| {
            view.update(cx, |v, cx| {
                v.poll(cx);
                v.running.is_none()
            })
        });
        if done {
            break;
        }
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    assert!(!source.exists());
    assert_eq!(std::fs::read(target).unwrap(), b"original");
    assert!(!f.path.join("012.txt").exists());
    assert!(!f.path.join("01200 001.txt").exists());
}

#[gpui::test]
fn builtin_terminal_context_menu_opens_independent_tabs_in_selected_folder(
    cx: &mut TestAppContext,
) {
    let mut f = Fixture::new(cx, false, false);
    f.select_then_finish_sequence();
    for _ in 0..2 {
        let view = f.view.clone();
        f.visual
            .update(|window, cx| view.update(cx, |v, cx| v.switch_tab(0, window, cx)));
        let p = f.point("first-file-row");
        f.visual
            .simulate_mouse_down(p, MouseButton::Right, Modifiers::none());
        let p = f.point("menu-builtin-terminal");
        f.click(p, Modifiers::none(), 1, false);
        assert!(f.visual.debug_bounds("builtin-terminal").is_some());
    }
    cx.read(|cx| {
        assert_eq!(cx.windows().len(), 1);
        let v = f.view.read(cx);
        let terminals: Vec<_> = v.tabs.iter().filter_map(|t| t.terminal.as_ref()).collect();
        assert_eq!(terminals.len(), 2);
        assert_ne!(terminals[0].entity_id(), terminals[1].entity_id());
        for t in terminals {
            assert_eq!(
                t.read(cx).directory(),
                std::fs::canonicalize(&f.expected).unwrap()
            );
        }
    });
}
#[gpui::test]
fn builtin_terminal_background_menu_uses_current_folder_even_with_a_selection(
    cx: &mut TestAppContext,
) {
    let mut f = Fixture::new(cx, false, false);
    f.select_then_finish_sequence();
    let b = f.visual.debug_bounds("files-area").unwrap();
    f.visual.simulate_mouse_down(
        point(b.right() - px(10.), b.bottom() - px(10.)),
        MouseButton::Right,
        Modifiers::none(),
    );
    let p = f.point("menu-builtin-terminal");
    f.click(p, Modifiers::none(), 1, false);
    cx.read(|cx| {
        assert_eq!(cx.windows().len(), 1);
        let v = f.view.read(cx);
        assert_eq!(v.tabs.len(), 2);
        assert_eq!(
            v.tab().terminal.as_ref().unwrap().read(cx).directory(),
            std::fs::canonicalize(&f.path).unwrap()
        );
    });
}
#[gpui::test]
fn terminal_tabs_preserve_shell_state_and_close_only_the_confirmed_tab(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, false, false);
    let view = f.view.clone();
    let (first, first_id, second) = f.visual.update(|window,cx| view.update(cx, |v,cx| {
        v.perform(super::Action::BuiltinTerminal, window,cx);
        let first = v.tab().terminal.clone().unwrap();
        let id = v.tab().id;
        first.update(cx, |t,cx| t.test_send("export EXPLORER_TAB_TEST=retained; printf 'FIRST_%s\\n' \"$EXPLORER_TAB_TEST\"\r",cx));
        v.perform(super::Action::NewTab, window,cx);
        let second = v.tab().terminal.clone().unwrap();
        second.update(cx, |t,cx| t.test_send("printf 'SECOND_%s\\n' \"${EXPLORER_TAB_TEST:-isolated}\"\r",cx));
        (first,id,second)
    }));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    loop {
        let ready = f.visual.update(|window, cx| {
            first.update(cx, |t, cx| t.test_poll(window, cx));
            second.update(cx, |t, cx| t.test_poll(window, cx));
            first.read(cx).test_text().contains("FIRST_retained")
                && second.read(cx).test_text().contains("SECOND_isolated")
        });
        if ready {
            break;
        }
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    f.visual.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.close_tab(first_id, window, cx);
            assert_eq!(v.tabs.len(), 3);
            first.update(cx, |t, cx| t.test_cancel(cx));
        })
    });
    f.visual.update(|window, cx| {
        view.update(cx, |v, cx| {
            assert!(first.read(cx).running());
            v.close_tab(first_id, window, cx);
            first.update(cx, |t, cx| t.test_end(cx));
            v.switch_tab(2, window, cx);
        })
    });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while f.visual.read(|cx| f.view.read(cx).tabs.len()) == 3 {
        f.visual
            .update(|window, cx| first.update(cx, |t, cx| t.test_poll(window, cx)));
        f.visual.run_until_parked();
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    cx.read(|cx| {
        assert_eq!(cx.windows().len(), 1);
        assert_eq!(view.read(cx).tab().terminal.as_ref().unwrap(), &second);
        assert!(second.read(cx).running());
    });
}
#[gpui::test]
fn terminal_new_controls_add_tabs_and_closing_tabs_keeps_folder(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, false, false);
    let view = f.view.clone();
    f.visual.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.perform(super::Action::BuiltinTerminal, window, cx)
        })
    });
    f.visual.simulate_keystrokes("cmd-t");
    f.visual.read(|cx| assert_eq!(view.read(cx).tabs.len(), 3));
    f.visual.simulate_keystrokes("cmd-w");
    let cancel = f.point("terminal-cancel-close");
    f.click(cancel, Modifiers::none(), 1, false);
    f.visual.read(|cx| assert_eq!(view.read(cx).tabs.len(), 3));
    let p = f.point("terminal-new-tab");
    f.click(p, Modifiers::none(), 1, false);
    f.visual.read(|cx| assert_eq!(view.read(cx).tabs.len(), 4));
    f.visual.update(|window, cx| {
        view.update(cx, |v, cx| {
            while v.tabs.len() > 1 {
                let id = v.tab().id;
                v.remove_tab(id, window, cx);
            }
            assert!(v.tab().terminal.is_none());
        })
    });
    cx.read(|cx| assert_eq!(cx.windows().len(), 1));
}
#[gpui::test]
fn workspace_close_reviews_terminal_tabs_and_cancel_keeps_sessions(cx: &mut TestAppContext) {
    let window = cx.add_window(|window, cx| super::Workspace::new(window, cx));
    let root = window.root(cx).unwrap();
    let mut visual = VisualTestContext::from_window(*window, cx);
    visual.update(|window, cx| {
        root.update(cx, |w, cx| {
            w.left.update(cx, |v, cx| {
                v.perform(super::Action::BuiltinTerminal, window, cx)
            });
            assert!(!w.request_close(window, cx));
            assert!(w.closing);
            let t = w.left.read(cx).tab().terminal.clone().unwrap();
            t.update(cx, |t, cx| t.test_cancel(cx));
        })
    });
    visual.run_until_parked();
    visual.read(|cx| {
        assert!(!root.read(cx).closing);
    });
    visual.update(|window, cx| {
        root.update(cx, |w, cx| {
            assert!(!w.request_close(window, cx));
            let t = w.left.read(cx).tab().terminal.clone().unwrap();
            t.update(cx, |t, cx| t.test_end(cx));
        })
    });
    let t = visual.read(|cx| root.read(cx).left.read(cx).tab().terminal.clone().unwrap());
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while cx.read(|cx| !cx.windows().is_empty()) {
        if t.read_with(cx, |t, _| t.running()) {
            visual.update(|window, cx| t.update(cx, |t, cx| t.test_poll(window, cx)));
        }
        visual.run_until_parked();
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
}

#[gpui::test]
fn embedded_terminal_quit_review_reveals_hidden_pane_and_cancel_preserves_sessions(
    cx: &mut TestAppContext,
) {
    let window = cx.add_window(|window, cx| super::Workspace::new(window, cx));
    let root = window.root(cx).unwrap();
    let mut visual = VisualTestContext::from_window(*window, cx);
    visual.update(|window, cx| {
        root.update(cx, |w, cx| {
            if !w.split {
                w.toggle(window, cx);
            }
            w.right.as_ref().unwrap().update(cx, |v, cx| {
                v.perform(super::Action::BuiltinTerminal, window, cx)
            });
            w.toggle(window, cx);
            assert!(!w.split);
        })
    });
    cx.update(|cx| assert!(crate::terminal_window::review_quit(cx).is_some()));
    visual.run_until_parked();
    visual.read(|cx| {
        let w = root.read(cx);
        assert!(w.split);
        assert!(
            w.right
                .as_ref()
                .unwrap()
                .read(cx)
                .tab()
                .terminal
                .as_ref()
                .unwrap()
                .read(cx)
                .running()
        );
    });
    assert!(visual.debug_bounds("terminal-cancel-close").is_some());
    cx.update(crate::terminal_window::clear_quit_prompts);
    visual.run_until_parked();
    visual.read(|cx| {
        assert!(
            root.read(cx)
                .terminal_sessions(cx)
                .iter()
                .all(|t| t.read(cx).can_move())
        )
    });
    visual.update(|window, _| window.remove_window());
}

#[gpui::test]
fn application_quit_reviews_every_embedded_terminal_before_termination(cx: &mut TestAppContext) {
    use crate::editor_quit::testing as quit;
    let mut f = Fixture::new(cx, false, false);
    let view = f.view.clone();
    f.visual.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.perform(super::Action::BuiltinTerminal, window, cx);
            v.perform(super::Action::NewTab, window, cx);
        })
    });
    cx.update(|cx| quit::install(cx));
    assert_eq!(quit::request(), 0);
    quit::drain();
    let first = f
        .visual
        .read(|cx| view.read(cx).tab().terminal.clone().unwrap());
    f.visual
        .update(|_, cx| first.update(cx, |t, cx| t.test_cancel(cx)));
    quit::drain();
    assert!(quit::idle());
    assert_eq!(quit::request(), 0);
    quit::drain();
    for _ in 0..2 {
        assert_eq!(quit::terminated(), 0);
        let terminal = f
            .visual
            .read(|cx| view.read(cx).tab().terminal.clone().unwrap());
        assert!(f.visual.read(|cx| terminal.read(cx).running()));
        f.visual
            .update(|_, cx| terminal.update(cx, |t, cx| t.test_end(cx)));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while f.visual.read(|cx| terminal.read(cx).running()) {
            f.visual
                .update(|window, cx| terminal.update(cx, |t, cx| t.test_poll(window, cx)));
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        quit::drain();
    }
    assert_eq!(quit::terminated(), 1);
    cx.read(|cx| assert_eq!(cx.windows().len(), 1));
}

#[gpui::test]
fn tab_shortcuts_work_from_text_inputs_and_keep_view_shortcuts(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, false, false);
    let view = f.view.clone();
    f.visual.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.new_tab(f.path.clone(), window, cx);
            v.new_tab(f.path.clone(), window, cx);
        })
    });
    f.visual.simulate_keystrokes("cmd-l");
    f.visual.simulate_keystrokes("ctrl-tab");
    f.visual.read(|cx| assert_eq!(view.read(cx).active, 0));
    f.visual.simulate_keystrokes("ctrl-shift-tab");
    f.visual.read(|cx| assert_eq!(view.read(cx).active, 2));
    f.visual.simulate_keystrokes("cmd-shift-[");
    f.visual.read(|cx| assert_eq!(view.read(cx).active, 1));
    f.visual.simulate_keystrokes("cmd-shift-]");
    f.visual.read(|cx| assert_eq!(view.read(cx).active, 2));
    f.visual.simulate_keystrokes("alt-cmd-1");
    f.visual.simulate_keystrokes("cmd-2");
    f.visual.read(|cx| {
        assert_eq!(view.read(cx).active, 0);
        assert!(view.read(cx).settings.grid);
    });
    f.visual.simulate_keystrokes("alt-cmd-2");
    f.visual.read(|cx| assert_eq!(view.read(cx).active, 1));
    f.visual.simulate_keystrokes("alt-cmd-9");
    f.visual.simulate_keystrokes("alt-cmd-8");
    f.visual.read(|cx| assert_eq!(view.read(cx).active, 2));
    f.visual
        .update(|window, cx| view.update(cx, |v, cx| v.perform(super::Action::Help, window, cx)));
    f.visual.simulate_keystrokes("ctrl-tab");
    f.visual.read(|cx| {
        assert_eq!(view.read(cx).active, 2);
        assert!(view.read(cx).modal.is_some());
    });
}

fn wait_terminal_output(
    f: &mut Fixture,
    terminal: &Entity<crate::terminal_window::TerminalWindow>,
    text: &str,
) {
    let end = std::time::Instant::now() + std::time::Duration::from_secs(3);
    loop {
        f.visual
            .update(|window, cx| terminal.update(cx, |t, cx| t.test_poll(window, cx)));
        if f.visual
            .read(|cx| terminal.read(cx).test_text().contains(text))
        {
            break;
        }
        assert!(
            std::time::Instant::now() < end,
            "Missing {text}: {}",
            f.visual.read(|cx| terminal.read(cx).test_text())
        );
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
}
#[gpui::test]
fn terminal_tab_shortcuts_do_not_reach_the_shell_and_sessions_have_distinct_titles(
    cx: &mut TestAppContext,
) {
    let mut f = Fixture::new(cx, false, false);
    let view = f.view.clone();
    let (a,b)=f.visual.update(|window,cx|view.update(cx,|v,cx|{
        v.perform(super::Action::BuiltinTerminal,window,cx);
        let a=v.tab().terminal.clone().unwrap();
        v.perform(super::Action::NewTab,window,cx);
        let b=v.tab().terminal.clone().unwrap();
        assert_ne!(a.read(cx).session_id(),b.read(cx).session_id());
        assert_ne!(v.tabs[1].title(cx),v.tabs[2].title(cx));
        assert_eq!(a.read(cx).directory(),b.read(cx).directory());
        v.switch_tab(1,window,cx);
        a.update(cx,|t,cx|t.test_send("printf 'READY_%s\\n' SHORTCUT; read -r value; printf 'INPUT_%s\\n' \"$value\"\r",cx));
        (a,b)
    }));
    wait_terminal_output(&mut f, &a, "READY_SHORTCUT");
    f.visual.simulate_keystrokes("ctrl-tab");
    f.visual.read(|cx| assert_eq!(view.read(cx).active, 2));
    f.visual.simulate_keystrokes("ctrl-shift-tab");
    f.visual.read(|cx| assert_eq!(view.read(cx).active, 1));
    f.visual.simulate_keystrokes("cmd-shift-]");
    f.visual.simulate_keystrokes("cmd-shift-[");
    f.visual
        .update(|_, cx| a.update(cx, |t, cx| t.test_send("OK\r", cx)));
    wait_terminal_output(&mut f, &a, "INPUT_OK");
    f.visual.simulate_keystrokes("tab shift-tab");
    f.visual.read(|cx| assert_eq!(view.read(cx).active, 1));
    f.visual.simulate_keystrokes("alt-cmd-9");
    f.visual
        .update(|window, cx| assert!(b.read(cx).focus_handle().is_focused(window)));
    f.visual.read(|cx| assert_eq!(view.read(cx).active, 2));
}
#[gpui::test]
fn tabs_menu_scrolls_to_overflow_tabs_and_closes_on_selection_escape_or_tools(
    cx: &mut TestAppContext,
) {
    let window = cx.add_window(|window, cx| super::Workspace::new(window, cx));
    let root = window.root(cx).unwrap();
    let mut visual = VisualTestContext::from_window(*window, cx);
    visual.update(|window, cx| {
        root.update(cx, |w, cx| {
            if w.split {
                w.toggle(window, cx);
            }
            w.left.update(cx, |v, cx| {
                v.tabs = (0..14)
                    .map(|i| Tab::new(100 + i, explorer::session::home()))
                    .collect();
                v.active = 0;
                v.next_tab = 114;
                v.focus.focus(window);
                cx.notify();
            });
        })
    });
    visual.run_until_parked();
    let button = visual.debug_bounds("workspace-tabs").unwrap();
    let tools = visual.debug_bounds("workspace-tools").unwrap();
    assert!(button.left() >= tools.right());
    visual.simulate_click(button.center(), Modifiers::none());
    let menu = visual.debug_bounds("workspace-tabs-menu").unwrap();
    visual.simulate_mouse_move(menu.center(), None, Modifiers::none());
    visual.simulate_event(gpui::ScrollWheelEvent {
        position: menu.center(),
        delta: gpui::ScrollDelta::Pixels(point(px(0.), px(-2000.))),
        ..Default::default()
    });
    visual.run_until_parked();
    visual.read(|cx| assert!(root.read(cx).tabs_scroll.offset().y < px(0.)));
    let last = visual.debug_bounds("workspace-tab-left-113").unwrap();
    assert!(menu.contains(&last.center()));
    visual.simulate_click(last.center(), Modifiers::none());
    visual.read(|cx| {
        let w = root.read(cx);
        assert!(!w.tabs_open);
        assert_eq!(w.left.read(cx).active, 13);
    });
    visual.simulate_click(button.center(), Modifiers::none());
    visual.simulate_keystrokes("ctrl-tab");
    visual.read(|cx| {
        assert!(!root.read(cx).tabs_open);
        assert_eq!(root.read(cx).left.read(cx).active, 0);
    });
    visual.simulate_click(button.center(), Modifiers::none());
    visual.simulate_keystrokes("escape");
    visual.read(|cx| assert!(!root.read(cx).tabs_open));
    visual.simulate_click(button.center(), Modifiers::none());
    visual.simulate_click(tools.center(), Modifiers::none());
    visual.read(|cx| {
        assert!(root.read(cx).tools_open);
        assert!(!root.read(cx).tabs_open);
    });
    visual.update(|window, _| window.remove_window());
}
#[gpui::test]
fn tab_shortcuts_and_tabs_menu_target_the_correct_split_pane(cx: &mut TestAppContext) {
    let window = cx.add_window(|window, cx| super::Workspace::new(window, cx));
    let root = window.root(cx).unwrap();
    let mut visual = VisualTestContext::from_window(*window, cx);
    visual.update(|window, cx| {
        root.update(cx, |w, cx| {
            if !w.split {
                w.toggle(window, cx);
            }
            w.right.as_ref().unwrap().update(cx, |v, cx| {
                v.new_tab(explorer::session::home(), window, cx);
            });
        })
    });
    visual.simulate_keystrokes("ctrl-tab");
    visual.read(|cx| {
        let w = root.read(cx);
        assert_eq!(w.right.as_ref().unwrap().read(cx).active, 0);
        assert_eq!(w.left.read(cx).active, 0);
    });
    let button = visual.debug_bounds("workspace-tabs").unwrap();
    visual.simulate_click(button.center(), Modifiers::none());
    let right = visual.debug_bounds("workspace-tab-right-1000001").unwrap();
    visual.simulate_click(right.center(), Modifiers::none());
    visual.read(|cx| {
        let w = root.read(cx);
        assert_eq!(w.right.as_ref().unwrap().read(cx).active, 1);
        assert_eq!(w.left.read(cx).active, 0);
    });
    visual.update(|window, _| window.remove_window());
}

#[gpui::test]
fn cd_updates_tab_metadata_and_new_terminal_targets_without_changing_other_sessions(
    cx: &mut TestAppContext,
) {
    let mut f = Fixture::new(cx, false, false);
    let view = f.view.clone();
    let (a, b) = f.visual.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.perform(super::Action::BuiltinTerminal, window, cx);
            let a = v.tab().terminal.clone().unwrap();
            v.perform(super::Action::NewTab, window, cx);
            let b = v.tab().terminal.clone().unwrap();
            v.switch_tab(1, window, cx);
            a.update(cx, |t, cx| {
                t.test_send("cd folder && printf 'CD_%s\\n' READY\r", cx)
            });
            (a, b)
        })
    });
    let id = f.visual.read(|cx| a.read(cx).session_id());
    wait_terminal_output(&mut f, &a, "CD_READY");
    let expected = std::fs::canonicalize(&f.expected).unwrap();
    let end = std::time::Instant::now() + std::time::Duration::from_secs(3);
    loop {
        f.visual
            .update(|window, cx| a.update(cx, |t, cx| t.test_poll(window, cx)));
        f.visual.run_until_parked();
        if f.visual.read(|cx| view.read(cx).tabs[1].path == expected) {
            break;
        }
        assert!(std::time::Instant::now() < end);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    f.visual.read(|cx| {
        assert!(view.read(cx).tabs[1].title(cx).contains("folder"));
        assert_eq!(a.read(cx).session_id(), id);
        assert_eq!(
            b.read(cx).directory(),
            std::fs::canonicalize(&f.path).unwrap()
        );
    });
    for control in ["cmd-t", "cmd-n", "button"] {
        f.visual
            .update(|window, cx| view.update(cx, |v, cx| v.switch_tab(1, window, cx)));
        if control == "button" {
            let p = f.point("terminal-new-tab");
            f.click(p, Modifiers::none(), 1, false);
        } else {
            f.visual.simulate_keystrokes(control);
        }
        f.visual.read(|cx| {
            let v = view.read(cx);
            let new = v.tab().terminal.as_ref().unwrap().read(cx);
            assert_eq!(new.directory(), expected);
            assert_ne!(new.session_id(), id);
        });
    }
}

#[gpui::test]
fn end_all_on_window_close_stops_hidden_pane_sessions_and_preserves_other_windows(
    cx: &mut TestAppContext,
) {
    let window = cx.add_window(|window, cx| super::Workspace::new(window, cx));
    let root = window.root(cx).unwrap();
    let mut visual = VisualTestContext::from_window(*window, cx);
    let terminals = visual.update(|window, cx| {
        root.update(cx, |w, cx| {
            if !w.split {
                w.toggle(window, cx);
            }
            w.left.update(cx, |v, cx| {
                v.perform(super::Action::BuiltinTerminal, window, cx);
                v.perform(super::Action::NewTab, window, cx);
            });
            w.right.as_ref().unwrap().update(cx, |v, cx| {
                v.perform(super::Action::BuiltinTerminal, window, cx)
            });
            w.toggle(window, cx);
            assert!(!w.split);
            w.terminal_sessions(cx)
        })
    });
    let other_window = cx.add_window(|window, cx| super::Workspace::new(window, cx));
    let other_root = other_window.root(cx).unwrap();
    let mut other_visual = VisualTestContext::from_window(*other_window, cx);
    let other = other_visual.update(|window, cx| {
        other_root.update(cx, |w, cx| {
            w.left.update(cx, |v, cx| {
                v.perform(super::Action::BuiltinTerminal, window, cx)
            });
            w.terminal_sessions(cx).pop().unwrap()
        })
    });
    visual.update(|window, cx| root.update(cx, |w, cx| assert!(!w.request_close(window, cx))));
    let cancel = visual.debug_bounds("terminal-cancel-close").unwrap();
    visual.simulate_click(cancel.center(), Modifiers::none());
    visual.read(|cx| {
        let w = root.read(cx);
        assert!(!w.closing);
        assert!(!w.ending_all);
        assert!(terminals.iter().all(|t| t.read(cx).running()));
    });
    visual.update(|window, cx| root.update(cx, |w, cx| assert!(!w.request_close(window, cx))));
    let all = visual.debug_bounds("terminal-end-all").unwrap();
    visual.simulate_click(all.center(), Modifiers::none());
    let end = std::time::Instant::now() + std::time::Duration::from_secs(4);
    while cx.read(|cx| cx.windows().len()) == 2 {
        visual.update(|window, cx| {
            for terminal in &terminals {
                terminal.update(cx, |t, cx| t.test_poll(window, cx));
            }
        });
        visual.run_until_parked();
        assert!(std::time::Instant::now() < end);
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    cx.read(|cx| assert!(terminals.iter().all(|t| !t.read(cx).running())));
    other_visual
        .update(|_, cx| other.update(cx, |t, cx| t.test_send("printf 'OTHER_%s\\n' ALIVE\r", cx)));
    loop {
        other_visual.update(|window, cx| other.update(cx, |t, cx| t.test_poll(window, cx)));
        if other_visual.read(|cx| other.read(cx).test_text().contains("OTHER_ALIVE")) {
            break;
        }
        assert!(std::time::Instant::now() < end);
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    other_visual.read(|cx| assert!(other.read(cx).running()));
    other_visual.update(|window, _| window.remove_window());
}
#[gpui::test]
fn quit_end_all_stops_sessions_across_windows_after_one_confirmation(cx: &mut TestAppContext) {
    use crate::editor_quit::testing as quit;
    let window = cx.add_window(|window, cx| super::Workspace::new(window, cx));
    let root = window.root(cx).unwrap();
    let mut visual = VisualTestContext::from_window(*window, cx);
    let terminals = visual.update(|window, cx| {
        root.update(cx, |w, cx| {
            if !w.split {
                w.toggle(window, cx);
            }
            w.left.update(cx, |v, cx| {
                v.perform(super::Action::BuiltinTerminal, window, cx);
                v.perform(super::Action::NewTab, window, cx);
            });
            w.right.as_ref().unwrap().update(cx, |v, cx| {
                v.perform(super::Action::BuiltinTerminal, window, cx)
            });
            w.toggle(window, cx);
            w.terminal_sessions(cx)
        })
    });
    let other_window = cx.add_window(|window, cx| super::Workspace::new(window, cx));
    let other_root = other_window.root(cx).unwrap();
    let mut other_visual = VisualTestContext::from_window(*other_window, cx);
    let other = other_visual.update(|window, cx| {
        other_root.update(cx, |w, cx| {
            w.left.update(cx, |v, cx| {
                v.perform(super::Action::BuiltinTerminal, window, cx)
            });
            w.terminal_sessions(cx)
        })
    });
    cx.update(|cx| quit::install(cx));
    assert_eq!(quit::request(), 0);
    quit::drain();
    visual.run_until_parked();
    other_visual.run_until_parked();
    if let Some(all) = visual.debug_bounds("terminal-end-all") {
        visual.simulate_click(all.center(), Modifiers::none());
    } else {
        let all = other_visual.debug_bounds("terminal-end-all").unwrap();
        other_visual.simulate_click(all.center(), Modifiers::none());
    }
    quit::drain();
    // A late callback from a stale Cancel button cannot undo an accepted shutdown.
    visual.update(|_, cx| terminals[0].update(cx, |t, cx| t.test_cancel(cx)));
    quit::drain();
    assert!(crate::editor_quit::ending_all_terminals());
    assert_eq!(
        quit::terminated(),
        0,
        "UI must wait for child cleanup before terminating"
    );
    let end = std::time::Instant::now() + std::time::Duration::from_secs(4);
    while quit::terminated() == 0 {
        visual.update(|window, cx| {
            for terminal in &terminals {
                terminal.update(cx, |t, cx| t.test_poll(window, cx));
            }
        });
        other_visual.update(|window, cx| {
            for terminal in &other {
                terminal.update(cx, |t, cx| t.test_poll(window, cx));
            }
        });
        quit::drain();
        assert!(std::time::Instant::now() < end);
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    cx.read(|cx| {
        assert!(
            terminals
                .iter()
                .chain(other.iter())
                .all(|t| !t.read(cx).running())
        )
    });
    assert_eq!(quit::terminated(), 1);
    visual.update(|window, _| window.remove_window());
    other_visual.update(|window, _| window.remove_window());
}
#[gpui::test]
fn end_all_window_close_rechecks_transfer_blockers_before_stopping_shells(cx: &mut TestAppContext) {
    let window = cx.add_window(|window, cx| super::Workspace::new(window, cx));
    let root = window.root(cx).unwrap();
    let mut visual = VisualTestContext::from_window(*window, cx);
    let terminal = visual.update(|window, cx| {
        root.update(cx, |w, cx| {
            w.left.update(cx, |v, cx| {
                v.perform(super::Action::BuiltinTerminal, window, cx)
            });
            w.left
                .update(cx, |v, cx| v.perform(super::Action::CloseTab, window, cx));
            assert!(!w.request_close(window, cx));
            w.terminal_sessions(cx).pop().unwrap()
        })
    });
    let (_tx, rx) = std::sync::mpsc::channel();
    visual.update(|_, cx| {
        root.update(cx, |w, cx| {
            w.left.update(cx, |v, cx| {
                let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
                v.running = Some(super::Running {
                    size_paths: vec![],
                    cancel: cancel.clone(),
                    control: std::sync::Arc::new(crate::jobs::Control::new(cancel, true)),
                    rx,
                    label: "Working".into(),
                    bytes: 0,
                    worker: None,
                    cut_clipboard_version: None,
                });
                cx.notify();
            })
        })
    });
    visual.run_until_parked();
    let all = visual.debug_bounds("terminal-end-all").unwrap();
    visual.simulate_click(all.center(), Modifiers::none());
    visual.read(|cx| {
        let w = root.read(cx);
        assert!(!w.ending_all);
        assert!(!w.closing);
        assert!(w.left.read(cx).queue_visible);
    });
    // A live command proves the bulk action did not send close to the shell.
    visual.update(|_, cx| {
        terminal.update(cx, |t, cx| {
            t.test_send("printf 'BLOCKED_%s\\n' ALIVE\r", cx)
        })
    });
    let end = std::time::Instant::now() + std::time::Duration::from_secs(3);
    loop {
        visual.update(|window, cx| terminal.update(cx, |t, cx| t.test_poll(window, cx)));
        if visual.read(|cx| terminal.read(cx).test_text().contains("BLOCKED_ALIVE")) {
            break;
        }
        assert!(std::time::Instant::now() < end);
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    visual.update(|window, cx| {
        root.update(cx, |w, cx| w.left.update(cx, |v, _| v.running = None));
        window.remove_window();
    });
}
#[gpui::test]
fn cancelling_quit_invalidates_queued_end_all_and_next_quit_reviews_again(cx: &mut TestAppContext) {
    use crate::editor_quit::testing as quit;
    let mut f = Fixture::new(cx, false, false);
    let view = f.view.clone();
    let terminal = f.visual.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.perform(super::Action::BuiltinTerminal, window, cx);
            v.tab().terminal.clone().unwrap()
        })
    });
    cx.update(|cx| quit::install(cx));
    assert_eq!(quit::request(), 0);
    quit::drain();
    crate::editor_quit::end_all_terminals();
    assert!(crate::editor_quit::ending_all_terminals());
    crate::editor_quit::cancel_review();
    quit::drain();
    assert!(quit::idle());
    assert!(!crate::editor_quit::ending_all_terminals());
    f.visual
        .update(|window, cx| terminal.update(cx, |t, cx| t.test_poll(window, cx)));
    f.visual.read(|cx| assert!(terminal.read(cx).running()));
    assert_eq!(quit::terminated(), 0);
    assert_eq!(quit::request(), 0);
    quit::drain();
    assert!(!crate::editor_quit::ending_all_terminals());
    assert!(f.visual.debug_bounds("terminal-end-all").is_some());
    let cancel = f.point("terminal-cancel-close");
    f.click(cancel, Modifiers::none(), 1, false);
    quit::drain();
    assert!(quit::idle());
}

#[gpui::test]
fn vertical_trackpad_motion_with_sideways_drift_keeps_columns_in_place(cx: &mut TestAppContext) {
    let mut f = scroll_fixture(cx);
    let area = f.visual.debug_bounds("files-area").unwrap();
    for _ in 0..12 {
        wheel(&mut f, gpui::ScrollDelta::Pixels(point(px(-4.), px(-80.))));
    }
    f.visual.read(|cx| {
        let v = f.view.read(cx);
        assert!(v.scroll.0.borrow().base_handle.offset().y < px(0.));
        assert_eq!(
            v.files_horizontal_scroll.offset().x,
            px(0.),
            "Small trackpad X drift during a vertical scroll must not pan columns"
        );
    });
    assert_eq!(f.visual.debug_bounds("files-area").unwrap(), area);
}
#[gpui::test]
fn short_folder_vertical_overscroll_does_not_push_file_names_sideways(cx: &mut TestAppContext) {
    let mut f = scroll_fixture(cx);
    let view = f.view.clone();
    let entries = f.visual.update(|_, cx| {
        view.update(cx, |v, cx| {
            let entries = v.tab().entries[..8].to_vec();
            v.tab_mut().entries.clear();
            v.tab_mut().loading = true;
            v.rebuild(cx);
            entries
        })
    });
    for _ in 0..6 {
        wheel(&mut f, gpui::ScrollDelta::Pixels(point(px(-8.), px(-100.))));
    }
    f.visual
        .read(|cx| assert_eq!(view.read(cx).files_horizontal_scroll.offset().x, px(0.)));
    f.visual.update(|_, cx| {
        view.update(cx, |v, cx| {
            v.tab_mut().entries = entries;
            v.tab_mut().loading = false;
            v.rebuild(cx);
        })
    });
    for _ in 0..12 {
        wheel(&mut f, gpui::ScrollDelta::Pixels(point(px(-8.), px(-100.))));
    }
    f.visual.read(|cx| {
        assert_eq!(
            view.read(cx).files_horizontal_scroll.offset().x,
            px(0.),
            "A folder that already fits vertically must stay aligned during downward scroll"
        )
    });
}

#[gpui::test]
fn deliberate_horizontal_motion_ignores_small_vertical_drift_and_other_regions(
    cx: &mut TestAppContext,
) {
    let mut f = scroll_fixture(cx);
    let view = f.view.clone();
    let top = f
        .visual
        .read(|cx| view.read(cx).scroll.0.borrow().base_handle.offset().y);
    wheel(&mut f, gpui::ScrollDelta::Pixels(point(px(-140.), px(-3.))));
    let horizontal = f.visual.read(|cx| {
        let v = view.read(cx);
        assert_eq!(v.scroll.0.borrow().base_handle.offset().y, top);
        assert!(v.files_horizontal_scroll.offset().x < px(0.));
        v.files_horizontal_scroll.offset().x
    });
    wheel(&mut f, gpui::ScrollDelta::Pixels(point(px(-3.), px(-80.))));
    f.visual
        .read(|cx| assert_eq!(view.read(cx).files_horizontal_scroll.offset().x, horizontal));
    let area = f.visual.debug_bounds("files-area").unwrap();
    let outside = point(area.left() - px(15.), area.top() + px(60.));
    f.visual
        .simulate_mouse_move(outside, None, Modifiers::none());
    f.visual.simulate_event(gpui::ScrollWheelEvent {
        position: outside,
        delta: gpui::ScrollDelta::Pixels(point(px(-100.), px(0.))),
        ..Default::default()
    });
    f.visual
        .read(|cx| assert_eq!(view.read(cx).files_horizontal_scroll.offset().x, horizontal));
}
fn touch_file_scroll(f: &mut Fixture, x: f32, y: f32, phase: gpui::TouchPhase) {
    let area = f.visual.debug_bounds("files-area").unwrap();
    let position = point(area.left() + px(80.), area.top() + px(100.));
    f.visual
        .simulate_mouse_move(position, None, Modifiers::none());
    f.visual.simulate_event(gpui::ScrollWheelEvent {
        position,
        delta: gpui::ScrollDelta::Pixels(point(px(x), px(y))),
        touch_phase: phase,
        ..Default::default()
    });
    f.visual.run_until_parked();
}
#[gpui::test]
fn touch_scroll_locks_vertical_intent_through_sideways_momentum_and_resets_for_new_gesture(
    cx: &mut TestAppContext,
) {
    let mut f = scroll_fixture(cx);
    let view = f.view.clone();
    touch_file_scroll(&mut f, -0.5, 0., gpui::TouchPhase::Started);
    touch_file_scroll(&mut f, -1., -80., gpui::TouchPhase::Moved);
    touch_file_scroll(&mut f, 0., 0., gpui::TouchPhase::Ended);
    touch_file_scroll(&mut f, -3., 0., gpui::TouchPhase::Moved);
    f.visual.read(|cx| {
        let v = view.read(cx);
        assert_eq!(v.files_horizontal_scroll.offset().x, px(0.));
        assert!(v.scroll.0.borrow().base_handle.offset().y < px(0.));
    });
    let y = f
        .visual
        .read(|cx| view.read(cx).scroll.0.borrow().base_handle.offset().y);
    touch_file_scroll(&mut f, -100., -1., gpui::TouchPhase::Started);
    f.visual.read(|cx| {
        let v = view.read(cx);
        assert!(v.files_horizontal_scroll.offset().x < px(0.));
        assert_eq!(v.scroll.0.borrow().base_handle.offset().y, y);
    });
    touch_file_scroll(&mut f, 0., 0., gpui::TouchPhase::Ended);
}
#[gpui::test]
fn grouped_vertical_trackpad_drift_and_shift_wheel_use_separate_axes(cx: &mut TestAppContext) {
    let mut f = scroll_fixture(cx);
    let view = f.view.clone();
    f.visual.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.perform(super::Action::GroupExtension, window, cx)
        })
    });
    for _ in 0..8 {
        wheel(&mut f, gpui::ScrollDelta::Pixels(point(px(-5.), px(-120.))));
    }
    f.visual.read(|cx| {
        let v = view.read(cx);
        assert_eq!(v.files_horizontal_scroll.offset().x, px(0.));
        assert!(v.grouped_scroll.logical_scroll_top().item_ix > 0);
    });
    let top = f
        .visual
        .read(|cx| view.read(cx).grouped_scroll.logical_scroll_top());
    let area = f.visual.debug_bounds("files-area").unwrap();
    let position = area.center();
    let modifiers = Modifiers {
        shift: true,
        ..Modifiers::none()
    };
    f.visual.simulate_mouse_move(position, None, modifiers);
    f.visual.simulate_event(gpui::ScrollWheelEvent {
        position,
        modifiers,
        delta: gpui::ScrollDelta::Lines(point(0., -4.)),
        ..Default::default()
    });
    f.visual.read(|cx| {
        let v = view.read(cx);
        assert!(v.files_horizontal_scroll.offset().x < px(0.));
        assert_eq!(v.grouped_scroll.logical_scroll_top().item_ix, top.item_ix);
        assert_eq!(
            v.grouped_scroll.logical_scroll_top().offset_in_item,
            top.offset_in_item
        );
    });
}

fn tab_ui_click(visual: &mut VisualTestContext, selector: &'static str) {
    visual.run_until_parked();
    let bounds = visual
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} must render"));
    visual.simulate_click(bounds.center(), Modifiers::none());
    visual.run_until_parked();
}
fn tab_ui_context(visual: &mut VisualTestContext, selector: &'static str) {
    visual.run_until_parked();
    let bounds = visual.debug_bounds(selector).unwrap();
    visual.simulate_event(MouseDownEvent {
        button: MouseButton::Right,
        position: bounds.center(),
        modifiers: Modifiers::none(),
        click_count: 1,
        first_mouse: false,
    });
    visual.simulate_event(MouseUpEvent {
        button: MouseButton::Right,
        position: bounds.center(),
        modifiers: Modifiers::none(),
        click_count: 1,
    });
    visual.run_until_parked();
}
#[gpui::test]
fn creation_menu_can_open_either_tab_type_when_only_a_terminal_exists(cx: &mut TestAppContext) {
    let path = std::env::temp_dir().canonicalize().unwrap();
    let handle = cx.add_window(|window, cx| {
        super::Workspace::with_initial(Some((path.clone(), true)), window, cx)
    });
    let root = handle.root(cx).unwrap();
    let mut visual = VisualTestContext::from_window(*handle, cx);
    let terminal = visual.read(|cx| {
        let pane = root.read(cx).left.read(cx);
        assert_eq!(pane.tabs.len(), 1);
        pane.tab().terminal.clone().unwrap()
    });
    tab_ui_click(&mut visual, "new-tab-options");
    assert!(visual.debug_bounds("create-terminal-tab").is_some());
    tab_ui_click(&mut visual, "create-folder-tab");
    visual.read(|cx| {
        let pane = root.read(cx).left.read(cx);
        assert_eq!(pane.tabs.len(), 2);
        assert!(!pane.tab().is_tool());
        assert_eq!(pane.tab().path, path);
        assert!(terminal.read(cx).running());
    });
    tab_ui_click(&mut visual, "new-tab-options");
    tab_ui_click(&mut visual, "create-terminal-tab");
    visual.read(|cx| {
        let pane = root.read(cx).left.read(cx);
        assert_eq!(pane.tabs.len(), 3);
        let new = pane.tab().terminal.as_ref().unwrap();
        assert_ne!(new.read(cx).session_id(), terminal.read(cx).session_id());
        assert_eq!(new.read(cx).current_directory(), path);
    });
    visual.update(|window, _| window.remove_window());
}
#[gpui::test]
fn explicit_new_windows_have_one_requested_tab_and_repeat_window_follows_active_type(
    cx: &mut TestAppContext,
) {
    let path = std::env::temp_dir().canonicalize().unwrap();
    let handle = cx.add_window(|window, cx| {
        super::Workspace::with_initial(Some((path.clone(), true)), window, cx)
    });
    let root = handle.root(cx).unwrap();
    let mut visual = VisualTestContext::from_window(*handle, cx);
    tab_ui_click(&mut visual, "new-tab-options");
    tab_ui_click(&mut visual, "create-folder-window");
    let folder_handle = cx.read(|cx| {
        cx.windows()
            .into_iter()
            .find(|h| h.window_id() != handle.window_id())
            .unwrap()
            .downcast::<super::Workspace>()
            .unwrap()
    });
    let folder = folder_handle.entity(cx).unwrap();
    cx.read(|cx| {
        let workspace = folder.read(cx);
        let pane = workspace.left.read(cx);
        assert!(!workspace.split);
        assert_eq!(pane.tabs.len(), 1);
        assert!(!pane.tab().is_tool());
        assert_eq!(pane.tab().path, path);
    });
    visual.update(|window, cx| {
        root.read(cx)
            .left
            .clone()
            .update(cx, |p, cx| p.perform(super::Action::NewWindow, window, cx))
    });
    cx.read(|cx| {
        assert_eq!(cx.windows().len(), 3);
        let sessions = cx
            .windows()
            .iter()
            .filter_map(|h| h.downcast::<super::Workspace>())
            .filter_map(|h| h.read(cx).ok())
            .flat_map(|w| w.terminal_sessions(cx))
            .map(|t| t.read(cx).session_id())
            .collect::<Vec<_>>();
        assert_eq!(sessions.len(), 2);
        assert_ne!(sessions[0], sessions[1]);
    });
    // Closing the folder window's last tab closes that window, not every terminal window.
    folder_handle
        .update(cx, |w, window, cx| {
            w.left
                .update(cx, |p, cx| p.perform(super::Action::CloseTab, window, cx))
        })
        .unwrap();
    cx.read(|cx| assert_eq!(cx.windows().len(), 2));
    cx.update(|cx| {
        for h in cx.windows() {
            h.update(cx, |_, w, _| w.remove_window()).unwrap();
        }
    });
}
#[gpui::test]
fn tab_context_reorders_without_changing_selection_and_moves_session_between_panes(
    cx: &mut TestAppContext,
) {
    let handle = cx.add_window(|window, cx| {
        super::Workspace::with_initial(Some((std::env::temp_dir(), false)), window, cx)
    });
    let root = handle.root(cx).unwrap();
    let mut visual = VisualTestContext::from_window(*handle, cx);
    let (terminal, id, active) = visual.update(|window, cx| {
        root.update(cx, |w, cx| {
            w.left.update(cx, |p, cx| {
                p.perform(super::Action::TerminalTab, window, cx);
                let terminal = p.tab().terminal.clone().unwrap();
                let id = p.tab().id;
                p.perform(super::Action::FolderTab, window, cx);
                (terminal, id, p.tab().id)
            })
        })
    });
    let selector: &'static str = Box::leak(format!("folder-tab-{id}").into_boxed_str());
    tab_ui_context(&mut visual, selector);
    tab_ui_click(&mut visual, "tab-move-left");
    visual.read(|cx| {
        let p = root.read(cx).left.read(cx);
        assert_eq!(p.tabs[0].id, id);
        assert_eq!(p.tab().id, active);
    });
    tab_ui_context(&mut visual, selector);
    tab_ui_click(&mut visual, "tab-move-pane");
    visual.read(|cx| {
        let w = root.read(cx);
        assert!(w.split);
        assert!(w.left.read(cx).tabs.iter().all(|t| t.terminal.is_none()));
        assert_eq!(
            w.right
                .as_ref()
                .unwrap()
                .read(cx)
                .tab()
                .terminal
                .as_ref()
                .unwrap(),
            &terminal
        );
        assert!(terminal.read(cx).running());
    });
    // A pending close review must not be moved away from the reviewing host.
    visual.update(|window, cx| {
        root.update(cx, |w, cx| {
            assert!(!w.request_close(window, cx));
            let right = w.right.clone().unwrap();
            let id = right.read(cx).tab().id;
            assert!(!right.read(cx).can_move_tab(id, cx));
        })
    });
    visual.simulate_keystrokes("escape");
    visual.update(|window, _| window.remove_window());
}
#[gpui::test]
fn moved_terminal_keeps_environment_and_polls_after_source_window_closes(cx: &mut TestAppContext) {
    let handle = cx.add_window(|window, cx| {
        super::Workspace::with_initial(Some((std::env::temp_dir(), true)), window, cx)
    });
    let root = handle.root(cx).unwrap();
    let mut visual = VisualTestContext::from_window(*handle, cx);
    let (source, id, terminal) = visual.read(|cx| {
        let pane = root.read(cx).left.clone();
        let tab = pane.read(cx).tab();
        (pane.clone(), tab.id, tab.terminal.clone().unwrap())
    });
    visual.update(|_, cx| {
        terminal.update(cx, |t, cx| {
            t.test_send("export EXPLORER_MOVE_TEST=preserved\r", cx)
        })
    });
    let destination = cx.add_window(|window, cx| {
        super::Workspace::with_initial(Some((std::env::temp_dir(), false)), window, cx)
    });
    destination
        .update(cx, |w, window, cx| {
            w.left
                .update(cx, |p, cx| p.perform(super::Action::FolderTab, window, cx))
        })
        .unwrap();
    let target = destination.root(cx).unwrap();
    let mut other_visual = VisualTestContext::from_window(*destination, cx);
    let session = visual.read(|cx| terminal.read(cx).session_id());
    visual.update(|window, cx| {
        root.update(cx, |w, cx| {
            w.run_tab_command(
                super::TabCommand::Window(destination, false),
                source.clone(),
                Some(id),
                window,
                cx,
            )
        })
    });
    visual.read(|cx| {
        assert!(root.read(cx).terminal_sessions(cx).is_empty());
        assert!(root.read(cx).left.read(cx).tabs.len() >= 1);
        assert_eq!(
            target
                .read(cx)
                .left
                .read(cx)
                .tab()
                .terminal
                .as_ref()
                .unwrap(),
            &terminal
        );
        assert_eq!(terminal.read(cx).session_id(), session);
    });
    visual.update(|window, cx| {
        root.update(cx, |w, cx| {
            assert!(w.request_close(window, cx));
            window.remove_window();
        })
    });
    other_visual.update(|_, cx| {
        terminal.update(cx, |t, cx| {
            t.test_send("cd /; printf 'MOVED_%s\\n' \"$EXPLORER_MOVE_TEST\"\r", cx)
        })
    });
    // Exercise the migrated production polling task, without manually polling the terminal.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(4);
    loop {
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(25));
        other_visual.run_until_parked();
        if other_visual.read(|cx| {
            terminal.read(cx).test_text().contains("MOVED_preserved")
                && target.read(cx).left.read(cx).tab().path == PathBuf::from("/")
        }) {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "terminal polling must survive source-window removal"
        );
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    other_visual.simulate_keystrokes("cmd-w");
    let end = other_visual.debug_bounds("terminal-confirm-close").unwrap();
    assert!(
        other_visual.debug_bounds("terminal-cancel-close").is_some(),
        "close events must route to the destination"
    );
    other_visual.simulate_click(end.center(), Modifiers::none());
    while other_visual.read(|cx| terminal.read(cx).running()) {
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(25));
        other_visual.run_until_parked();
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    other_visual.read(|cx| {
        let pane = target.read(cx).left.read(cx);
        assert_eq!(pane.tabs.len(), 2);
        assert!(pane.tabs.iter().all(|t| t.terminal.is_none()));
    });
    other_visual.update(|window, _| window.remove_window());
}
#[gpui::test]
fn moving_only_folder_to_new_window_preserves_history_search_and_selection(
    cx: &mut TestAppContext,
) {
    let path = std::env::temp_dir().join(format!(
        "explorer-tab-move-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, AtomicOrdering::Relaxed)
    ));
    std::fs::create_dir_all(&path).unwrap();
    let path = path.canonicalize().unwrap();
    let file = path.join("keep.txt");
    std::fs::write(&file, b"move state").unwrap();
    let handle = cx.add_window(|window, cx| {
        super::Workspace::with_initial(Some((path.clone(), false)), window, cx)
    });
    let root = handle.root(cx).unwrap();
    let mut visual = VisualTestContext::from_window(*handle, cx);
    visual.update(|_, cx| {
        root.read(cx).left.clone().update(cx, |p, _| {
            let tab = p.tab_mut();
            tab.entries = vec![Entry::read(file.clone()).unwrap()];
            tab.history = vec![std::env::temp_dir(), path.clone()];
            tab.position = 1;
            tab.query = "keep".into();
            tab.selected.insert(file.clone());
            tab.cursor = Some(file.clone());
        })
    });
    tab_ui_context(&mut visual, "folder-tab-0");
    tab_ui_click(&mut visual, "tab-move-new-window");
    let destination = cx.read(|cx| {
        cx.windows()
            .into_iter()
            .find(|h| h.window_id() != handle.window_id())
            .unwrap()
            .downcast::<super::Workspace>()
            .unwrap()
    });
    cx.read(|cx| {
        let workspace = destination.read(cx).unwrap();
        let pane = workspace.left.read(cx);
        assert_eq!(pane.tabs.len(), 1);
        assert_eq!(pane.tab().path, path);
        assert_eq!(pane.tab().history, vec![std::env::temp_dir(), path.clone()]);
        assert_eq!(pane.tab().position, 1);
        assert_eq!(pane.tab().query, "keep");
        assert!(pane.tab().selected.contains(&file));
        assert_eq!(pane.tab().cursor.as_ref(), Some(&file));
        assert!(
            root.read(cx)
                .left
                .read(cx)
                .tabs
                .iter()
                .all(|t| t.path != path)
        );
    });
    cx.update(|cx| {
        for h in cx.windows() {
            h.update(cx, |_, w, _| w.remove_window()).unwrap();
        }
    });
    std::fs::remove_dir_all(path).unwrap();
}
#[gpui::test]
fn move_rejects_full_or_closed_destination_without_losing_source_tab(cx: &mut TestAppContext) {
    let handle = cx.add_window(|window, cx| {
        super::Workspace::with_initial(Some((std::env::temp_dir(), true)), window, cx)
    });
    let root = handle.root(cx).unwrap();
    let mut visual = VisualTestContext::from_window(*handle, cx);
    let (source, id) = visual.read(|cx| {
        (
            root.read(cx).left.clone(),
            root.read(cx).left.read(cx).tab().id,
        )
    });
    let destination = cx.add_window(|window, cx| {
        super::Workspace::with_initial(Some((std::env::temp_dir(), false)), window, cx)
    });
    destination
        .update(cx, |w, _, cx| {
            w.left.update(cx, |p, _| {
                while p.tabs.len() < 64 {
                    p.tabs.push(Tab::new(p.next_tab, std::env::temp_dir()));
                    p.next_tab += 1;
                }
            })
        })
        .unwrap();
    visual.update(|window, cx| {
        root.update(cx, |w, cx| {
            w.run_tab_command(
                super::TabCommand::Window(destination, false),
                source.clone(),
                Some(id),
                window,
                cx,
            )
        })
    });
    visual.read(|cx| {
        assert_eq!(source.read(cx).tabs.len(), 1);
        assert!(
            source
                .read(cx)
                .tab()
                .terminal
                .as_ref()
                .unwrap()
                .read(cx)
                .running()
        );
    });
    destination
        .update(cx, |_, window, _| window.remove_window())
        .unwrap();
    visual.update(|window, cx| {
        root.update(cx, |w, cx| {
            w.run_tab_command(
                super::TabCommand::Window(destination, false),
                source.clone(),
                Some(id),
                window,
                cx,
            )
        })
    });
    visual.read(|cx| assert_eq!(source.read(cx).tabs.len(), 1));
    visual.update(|window, _| window.remove_window());
}

#[gpui::test]
fn moved_tool_subscriptions_work_after_the_original_window_closes(cx: &mut TestAppContext) {
    let path = std::env::temp_dir().canonicalize().unwrap();
    let source_window = cx.add_window(|window, cx| {
        super::Workspace::with_initial(Some((path.clone(), false)), window, cx)
    });
    let source_root = source_window.root(cx).unwrap();
    let mut source_visual = VisualTestContext::from_window(*source_window, cx);
    let (source, screenshots_id, screenshots, duplicates_id, duplicates) =
        source_visual.update(|window, cx| {
            let source = source_root.read(cx).left.clone();
            source.update(cx, |pane, cx| {
                pane.perform(super::Action::Screenshots, window, cx);
                let screenshots_id = pane.tab().id;
                let screenshots = pane.tab().screenshots.clone().unwrap();
                pane.perform(super::Action::Duplicates, window, cx);
                (
                    source.clone(),
                    screenshots_id,
                    screenshots,
                    pane.tab().id,
                    pane.tab().duplicates.clone().unwrap(),
                )
            })
        });
    let destination = cx.add_window(|window, cx| {
        super::Workspace::with_initial(Some((path.clone(), false)), window, cx)
    });
    let root = destination.root(cx).unwrap();
    let mut visual = VisualTestContext::from_window(*destination, cx);
    for id in [screenshots_id, duplicates_id] {
        source_visual.update(|window, cx| {
            source_root.update(cx, |w, cx| {
                w.run_tab_command(
                    super::TabCommand::Window(destination, false),
                    source.clone(),
                    Some(id),
                    window,
                    cx,
                )
            })
        });
    }
    source_visual.update(|window, cx| {
        source_root.update(cx, |w, cx| {
            assert!(w.request_close(window, cx));
            window.remove_window();
        })
    });
    visual.update(|_, cx| {
        screenshots.update(cx, |_, cx| {
            cx.emit(crate::screenshot_window::ScreenshotEvent::OpenFolder(
                path.clone(),
            ))
        })
    });
    visual.read(|cx| {
        let pane = root.read(cx).left.read(cx);
        assert_eq!(pane.tabs.len(), 4);
        assert_eq!(pane.tab().path, path);
        assert!(!pane.tab().is_tool());
    });
    visual.update(|window, cx| {
        root.read(cx).left.clone().update(cx, |pane, cx| {
            let index = pane
                .tabs
                .iter()
                .position(|t| t.duplicates.as_ref() == Some(&duplicates))
                .unwrap();
            pane.switch_tab(index, window, cx);
        })
    });
    visual.run_until_parked();
    visual.simulate_keystrokes("cmd-f");
    visual.simulate_input("anything");
    visual.simulate_keystrokes("enter");
    visual.update(|window, cx| {
        assert!(
            gpui::Focusable::focus_handle(duplicates.read(cx), cx).is_focused(window),
            "the moved filter's Submit handler must focus the destination tool"
        )
    });
    visual.update(|window, _| window.remove_window());
}

#[gpui::test]
fn tabs_list_can_review_a_hidden_pane_terminal_without_losing_its_session(cx: &mut TestAppContext) {
    let handle = cx.add_window(|window, cx| {
        super::Workspace::with_initial(Some((std::env::temp_dir(), false)), window, cx)
    });
    let root = handle.root(cx).unwrap();
    let mut visual = VisualTestContext::from_window(*handle, cx);
    let (id, terminal) = visual.update(|window, cx| {
        root.update(cx, |w, cx| {
            w.toggle(window, cx);
            let (id, terminal) = w.right.as_ref().unwrap().update(cx, |pane, cx| {
                pane.perform(super::Action::TerminalTab, window, cx);
                (pane.tab().id, pane.tab().terminal.clone().unwrap())
            });
            w.toggle(window, cx);
            (id, terminal)
        })
    });
    tab_ui_click(&mut visual, "workspace-tabs");
    let selector: &'static str = Box::leak(format!("workspace-tab-right-{id}").into_boxed_str());
    tab_ui_context(&mut visual, selector);
    tab_ui_click(&mut visual, "tab-menu-close");
    visual.read(|cx| {
        assert!(root.read(cx).split);
        assert!(terminal.read(cx).running());
        assert!(!terminal.read(cx).can_move());
    });
    tab_ui_click(&mut visual, "terminal-cancel-close");
    visual.read(|cx| assert!(terminal.read(cx).can_move() && terminal.read(cx).running()));
    visual.update(|window, _| window.remove_window());
}
