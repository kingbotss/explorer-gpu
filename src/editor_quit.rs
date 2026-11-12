//! Rust AppKit delegate hook: GPUI's normal quit cannot cancel unsaved edits.
#![allow(unexpected_cfgs)] // objc 0.2 macros reference the historical cargo-clippy feature.
use gpui::{AnyWindowHandle, App, AsyncApp, WindowId};
use objc::{
    msg_send,
    runtime::{BOOL, Class, NO, Object, Sel, YES},
    sel, sel_impl,
};
use std::{cell::RefCell, ffi::c_char, io};
struct State {
    app: Option<AsyncApp>,
    installed: bool,
    reviewing: bool,
    ignored: Vec<WindowId>,
}
thread_local! {static STATE:RefCell<State>=const{RefCell::new(State{app:None,installed:false,reviewing:false,ignored:Vec::new()})};}
unsafe extern "C" {
    fn class_addMethod(
        class: *const Class,
        selector: Sel,
        implementation: unsafe extern "C" fn(&Object, Sel, *mut Object) -> usize,
        types: *const c_char,
    ) -> BOOL;
}
pub fn install(cx: &App) -> io::Result<()> {
    if STATE.with(|state| state.borrow().installed) {
        return Ok(());
    }
    unsafe {
        let class =
            Class::get("NSApplication").ok_or_else(|| io::Error::other("AppKit is unavailable"))?;
        let app: *mut Object = msg_send![class, sharedApplication];
        let delegate: *mut Object = msg_send![app, delegate];
        if delegate.is_null()
            || class_addMethod(
                (*delegate).class(),
                sel!(applicationShouldTerminate:),
                should_terminate,
                c"Q@:@".as_ptr(),
            ) == NO
        {
            return Err(io::Error::other(
                "The editor could not install its unsaved-changes handler.",
            ));
        }
    }
    STATE.with(|state| {
        let mut state = state.borrow_mut();
        state.app = Some(cx.to_async());
        state.installed = true;
    });
    Ok(())
}
unsafe extern "C" fn should_terminate(
    _delegate: &Object,
    _selector: Sel,
    _app: *mut Object,
) -> usize {
    // Always defer the review until Cocoa and GPUI have unwound their callbacks.
    // NSTerminateLater = 2; YES/NO are sent through the normal AppKit reply.
    let _ = std::panic::catch_unwind(|| {
        STATE.with(|state| {
            let mut state = state.borrow_mut();
            if state.reviewing {
                return;
            }
            state.reviewing = true;
            state.ignored.clear();
            if let Some(app) = state.app.clone() {
                let executor = app.foreground_executor().clone();
                executor
                    .spawn(async move {
                        let _ = app.update(continue_review);
                    })
                    .detach();
            }
        })
    });
    2
}
pub fn continue_review(cx: &mut App) {
    let ignored = STATE.with(|state| state.borrow().ignored.clone());
    if crate::editor_window::review_quit(cx, &ignored) {
        reply(true);
    }
}
pub fn discard_and_continue(window: AnyWindowHandle, cx: &mut App) {
    STATE.with(|state| state.borrow_mut().ignored.push(window.window_id()));
    cx.defer(continue_review);
}
pub fn cancel_review() {
    reply(false);
}
fn reply(quit: bool) {
    STATE.with(|state| {
        let mut state = state.borrow_mut();
        state.reviewing = false;
        state.ignored.clear();
    });
    unsafe {
        let app: *mut Object = msg_send![Class::get("NSApplication").unwrap(), sharedApplication];
        let _: () = msg_send![app,replyToApplicationShouldTerminate:if quit{YES}else{NO}];
    }
}
