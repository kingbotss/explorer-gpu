use super::{Pending, TerminalWindow};
use explorer::terminal::pty::Session;
use gpui::{Entity, EntityInputHandler, Modifiers, TestAppContext, VisualTestContext, point, px};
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
    view: Entity<TerminalWindow>,
    visual: VisualTestContext,
}
impl Fixture {
    fn new(cx: &mut TestAppContext) -> Self {
        let root = std::env::temp_dir().join(format!(
            "explorer-terminal-ui-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&root).unwrap();
        let mut cmd = Command::new("/bin/sh");
        cmd.args(["-i"])
            .env("ENV", "/dev/null")
            .env("HISTFILE", "/dev/null")
            .env_remove("BASH_ENV")
            .env("PS1", "TEST> ");
        let session = Session::spawn_program(&root, 100, 30, cmd).unwrap();
        let window = cx.add_window(|window, cx| TerminalWindow::new(session, window, cx));
        let view = window.root(cx).unwrap();
        let visual = VisualTestContext::from_window(*window, cx);
        let mut f = Self { root, view, visual };
        f.visual.run_until_parked();
        f.wait_text("TEST>");
        f
    }
    fn text(&self) -> String {
        self.visual.read(|cx| {
            let s = &self.view.read(cx).screen;
            (0..s.total_lines())
                .filter_map(|i| s.line(i))
                .map(|l| l.text())
                .collect::<Vec<_>>()
                .join("\n")
        })
    }
    fn wait_text(&mut self, text: &str) {
        let end = Instant::now() + Duration::from_secs(3);
        let view = self.view.clone();
        loop {
            self.visual
                .update(|window, cx| view.update(cx, |v, cx| v.poll(window, cx)));
            if self.text().contains(text) {
                break;
            }
            assert!(Instant::now() < end, "Missing {text:?}: {}", self.text());
            std::thread::sleep(Duration::from_millis(2));
        }
        self.visual.run_until_parked();
    }
    fn input(&mut self, text: &str) {
        let view = self.view.clone();
        self.visual.update(|window, cx| {
            view.update(cx, |v, cx| v.replace_text_in_range(None, text, window, cx))
        });
    }
    fn click(&mut self, selector: &'static str) {
        let p = self.visual.debug_bounds(selector).unwrap().center();
        self.visual.simulate_click(p, Modifiers::none());
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            self.visual.update(|window, _| window.remove_window());
        }
        let _ = std::fs::remove_dir_all(&self.root);
    }
}
#[gpui::test]
fn terminal_real_input_executes_a_command_and_shell_exit_keeps_output_readable(
    cx: &mut TestAppContext,
) {
    let mut f = Fixture::new(cx);
    f.input("printf 'BUILTIN_%s\\n' OK");
    f.visual.simulate_keystrokes("enter");
    f.wait_text("BUILTIN_OK");
    f.input("exit");
    f.visual.simulate_keystrokes("enter");
    let view = f.view.clone();
    let end = Instant::now() + Duration::from_secs(3);
    loop {
        let done = f.visual.update(|window, cx| {
            view.update(cx, |v, cx| {
                v.poll(window, cx);
                !v.alive
            })
        });
        if done {
            break;
        }
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(f.text().contains("BUILTIN_OK"));
}
#[gpui::test]
fn terminal_selection_copies_and_clipboard_paste_reaches_the_shell(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx);
    let view = f.view.clone();
    f.visual.update(|_, cx| {
        view.update(cx, |v, cx| {
            v.selection = Some(((0, 0), (v.screen.total_lines() - 1, v.screen.cols)));
            v.copy(cx);
        })
    });
    assert!(
        f.visual
            .read_from_clipboard()
            .unwrap()
            .text()
            .unwrap()
            .contains("TEST>")
    );
    f.visual.write_to_clipboard(gpui::ClipboardItem::new_string(
        "printf 'PASTE_%s\\n' OK".into(),
    ));
    f.click("terminal-paste");
    f.visual.simulate_keystrokes("enter");
    f.wait_text("PASTE_OK");
}
#[gpui::test]
fn terminal_ime_preedit_is_not_sent_until_committed(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx);
    let view = f.view.clone();
    f.visual.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.replace_and_mark_text_in_range(None, "猫", Some(1..1), window, cx)
        })
    });
    f.visual
        .read(|cx| assert_eq!(f.view.read(cx).composition.value, "猫"));
    assert!(!f.text().contains('猫'));
    f.visual.update(|window, cx| {
        view.update(cx, |v, cx| v.replace_text_in_range(None, "猫", window, cx))
    });
    f.wait_text("猫");
    f.visual
        .read(|cx| assert!(f.view.read(cx).composition.value.is_empty()));
}
#[gpui::test]
fn terminal_close_can_be_cancelled_without_ending_the_session(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx);
    f.visual.simulate_keystrokes("cmd-w");
    f.visual.read(|cx| {
        let v = f.view.read(cx);
        assert!(v.pending == Some(Pending::Close));
        assert!(v.alive);
    });
    assert!(
        f.visual.debug_bounds("terminal-end-all").is_none(),
        "Closing one tab must not offer to end unrelated sessions"
    );
    f.click("terminal-cancel-close");
    f.visual.read(|cx| {
        let v = f.view.read(cx);
        assert!(v.pending.is_none());
        assert!(v.alive);
    });
    f.input("printf 'STILL_%s\\n' RUNNING");
    f.visual.simulate_keystrokes("enter");
    f.wait_text("STILL_RUNNING");
}
#[gpui::test]
fn terminal_quit_review_preserves_session_when_cancelled(cx: &mut TestAppContext) {
    let f = Fixture::new(cx);
    cx.update(|cx| assert!(super::review_quit(cx).is_some()));
    f.visual
        .read(|cx| assert!(f.view.read(cx).pending == Some(Pending::Quit)));
    cx.update(|cx| super::clear_quit_prompts(cx));
    f.visual.read(|cx| {
        let v = f.view.read(cx);
        assert!(v.pending.is_none());
        assert!(v.alive);
    });
}
#[gpui::test]
fn terminal_scrollback_and_resize_stay_in_the_terminal_surface(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx);
    let view = f.view.clone();
    f.visual.update(|_, cx| {
        view.update(cx, |v, cx| {
            for _ in 0..150 {
                v.screen.feed(b"history\r\n");
            }
            cx.notify();
        })
    });
    f.visual.run_until_parked();
    let bounds = f.visual.debug_bounds("terminal-surface").unwrap();
    let pos = point(bounds.left() + px(40.), bounds.top() + px(60.));
    f.visual.simulate_mouse_move(pos, None, Modifiers::none());
    f.visual.simulate_event(gpui::ScrollWheelEvent {
        position: pos,
        delta: gpui::ScrollDelta::Lines(point(0., 5.)),
        ..Default::default()
    });
    f.visual.read(|cx| assert!(f.view.read(cx).offset > 0));
    f.visual.simulate_resize(gpui::size(px(760.), px(480.)));
    f.visual.read(|cx| {
        let v = f.view.read(cx);
        assert!(v.screen.cols < 100);
        assert!(v.screen.rows < 30);
    });
}

#[gpui::test]
fn terminal_quit_waits_for_confirmation_and_child_cleanup_then_completes(cx: &mut TestAppContext) {
    use crate::editor_quit::testing as quit;
    let mut f = Fixture::new(cx);
    cx.update(|cx| quit::install(cx));
    assert_eq!(quit::request(), 0);
    quit::drain();
    assert_eq!(quit::terminated(), 0);
    f.visual
        .read(|cx| assert!(f.view.read(cx).pending == Some(Pending::Quit)));
    f.click("terminal-cancel-close");
    quit::drain();
    assert!(quit::idle());
    f.visual.read(|cx| assert!(f.view.read(cx).alive));
    assert_eq!(quit::request(), 0);
    quit::drain();
    f.click("terminal-confirm-close");
    let view = f.view.clone();
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let done = f.visual.update(|window, cx| {
            view.update(cx, |v, cx| {
                v.poll(window, cx);
                !v.alive
            })
        });
        if done {
            break;
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(2));
    }
    quit::drain();
    assert_eq!(quit::terminated(), 1);
}

#[gpui::test]
fn terminal_reset_while_viewing_scrollback_returns_to_live_screen(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx);
    let view = f.view.clone();
    f.visual.update(|_, cx| {
        view.update(cx, |v, cx| {
            for _ in 0..150 {
                v.screen.feed(b"history\r\n");
            }
            v.offset = 10;
            v.session
                .write(b"printf '\\033cRESET_%s\\n' DONE\r".to_vec())
                .unwrap();
            cx.notify();
        })
    });
    f.wait_text("RESET_DONE");
    f.visual.read(|cx| assert_eq!(f.view.read(cx).offset, 0));
}

impl TerminalWindow {
    pub(crate) fn test_send(&mut self, text: &str, cx: &mut gpui::Context<Self>) {
        self.send(text.as_bytes().to_vec(), cx);
    }
    pub(crate) fn test_poll(&mut self, window: &mut gpui::Window, cx: &mut gpui::Context<Self>) {
        self.poll(window, cx);
    }
    pub(crate) fn test_text(&self) -> String {
        (0..self.screen.total_lines())
            .filter_map(|i| self.screen.line(i))
            .map(|l| l.text())
            .collect::<Vec<_>>()
            .join("\n")
    }
    pub(crate) fn test_end(&mut self, cx: &mut gpui::Context<Self>) {
        self.end(cx);
    }
    pub(crate) fn test_cancel(&mut self, cx: &mut gpui::Context<Self>) {
        self.cancel(cx);
    }
}

#[gpui::test]
fn cd_updates_terminal_path_without_replacing_shell_or_losing_environment(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx);
    let target = f.root.join("folder with spaces 你好");
    std::fs::create_dir(&target).unwrap();
    let view = f.view.clone();
    let id = f.visual.read(|cx| view.read(cx).session_id());
    f.input(
        "export CWD_KEEP=retained; cd 'folder with spaces 你好'; printf 'CWD_%s\\n' \"$CWD_KEEP\"",
    );
    f.visual.simulate_keystrokes("enter");
    f.wait_text("CWD_retained");
    let expected = std::fs::canonicalize(target).unwrap();
    let end = Instant::now() + Duration::from_secs(3);
    loop {
        f.visual
            .update(|window, cx| view.update(cx, |t, cx| t.poll(window, cx)));
        if f.visual.read(|cx| view.read(cx).directory() == expected) {
            break;
        }
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(5));
    }
    f.visual.read(|cx| {
        assert_eq!(view.read(cx).session_id(), id);
        assert!(view.read(cx).running());
    });
}
