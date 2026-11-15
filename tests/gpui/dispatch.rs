use super::{Entry, Explorer, Modal, Session, Sort, Tab};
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
        .read(|cx| assert_eq!(f.view.read(cx).terminal_path(), f.expected));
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
        .read(|cx| assert_eq!(f.view.read(cx).terminal_path(), f.path));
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
