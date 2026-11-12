use crate::editor_quit::{self, testing as quit};
use gpui::{Context, IntoElement, Render, TestAppContext, VisualTestContext, Window, div};
struct Blank;
impl Render for Blank {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}
fn fixture(cx: &mut TestAppContext) -> VisualTestContext {
    let window = cx.add_window(|_, _| Blank);
    let mut visual = VisualTestContext::from_window(*window, cx);
    visual.update(|_, cx| quit::install(cx));
    visual
}
#[gpui::test]
fn idle_quit_finishes_native_shutdown_after_gpui_borrow_is_released(cx: &mut TestAppContext) {
    let mut visual = fixture(cx);
    visual.update(|_, _| assert_eq!(quit::request(), 0));
    assert_eq!(quit::terminated(), 0);
    quit::drain();
    assert_eq!(quit::terminated(), 1);
    assert!(quit::idle());
    assert_eq!(quit::pending_tasks(), 0);
}
#[gpui::test]
fn repeated_quit_requests_share_one_review_and_do_not_leave_native_waiting(
    cx: &mut TestAppContext,
) {
    let _visual = fixture(cx);
    assert_eq!(quit::request(), 0);
    assert_eq!(quit::request(), 0);
    assert_eq!(quit::pending_tasks(), 1);
    quit::drain();
    assert_eq!(quit::terminated(), 1);
    assert!(quit::idle());
}
#[gpui::test]
fn cancelled_stale_review_cannot_terminate_a_later_request(cx: &mut TestAppContext) {
    let _visual = fixture(cx);
    quit::request();
    editor_quit::cancel_review();
    quit::request();
    quit::drain();
    assert_eq!(quit::terminated(), 1);
    assert!(quit::idle());
}
#[gpui::test]
fn released_gpui_app_never_leaves_a_native_deferred_quit(cx: &mut TestAppContext) {
    let _visual = fixture(cx);
    quit::disconnect();
    assert_eq!(quit::request(), 1);
    assert_eq!(quit::pending_tasks(), 0);
}
#[gpui::test]
fn failed_reentrant_review_cancels_cleanly_and_the_next_quit_works(cx: &mut TestAppContext) {
    let mut visual = fixture(cx);
    visual.update(|_, _| {
        quit::request();
        quit::drain();
    });
    assert!(quit::idle());
    assert_eq!(quit::terminated(), 0);
    assert_eq!(quit::pending_tasks(), 0);
    quit::request();
    quit::drain();
    assert_eq!(quit::terminated(), 1);
}
