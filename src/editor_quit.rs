//! Quit review stays in the normal event loop. Final AppKit termination runs
//! only after GPUI's App borrow has been released.
#![allow(unexpected_cfgs)] // objc 0.2's historical cargo-clippy feature.
use gpui::{AnyWindowHandle, App, AppContext, AsyncApp};
use objc::{
    msg_send,
    runtime::{BOOL, Class, NO, Object, Sel, YES},
    sel, sel_impl,
};
use std::{
    cell::RefCell,
    ffi::{c_char, c_void},
    io,
    panic::{AssertUnwindSafe, catch_unwind},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Idle,
    Reviewing,
    Approved,
}
struct State {
    app: Option<AsyncApp>,
    installed: bool,
    phase: Phase,
    generation: u64,
    queued: bool,
    end_all_terminals: bool,
}
thread_local! {static STATE:RefCell<State>=const{RefCell::new(State{app:None,installed:false,phase:Phase::Idle,generation:0,queued:false,end_all_terminals:false})};}
#[derive(Clone, Copy, Debug)]
enum MainTask {
    Review(u64),
    ClearPrompts(u64),
}
enum Review {
    Ready,
    Media,
    Editor(AnyWindowHandle),
    Terminal(AnyWindowHandle),
    Busy(AnyWindowHandle),
}
unsafe extern "C" {
    fn class_addMethod(
        class: *const Class,
        selector: Sel,
        implementation: unsafe extern "C" fn(&Object, Sel, *mut Object) -> usize,
        types: *const c_char,
    ) -> BOOL;
    static _dispatch_main_q: u8;
    fn dispatch_async_f(
        queue: *mut c_void,
        context: *mut c_void,
        callback: extern "C" fn(*mut c_void),
    );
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
                "Could not install the editor's unsaved-changes handler.",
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
    match catch_unwind(AssertUnwindSafe(request)) {
        Ok(reply) => reply,
        Err(_) => {
            abort_review("quit request panicked");
            0
        }
    }
}
fn request() -> usize {
    let outcome = STATE.with(|state| {
        let mut state = state.borrow_mut();
        if state.phase == Phase::Approved {
            state.phase = Phase::Idle;
            return 1;
        }
        if state.app.is_none() {
            return 1;
        }
        if state.phase == Phase::Idle {
            state.end_all_terminals = false;
            state.generation = state.generation.wrapping_add(1);
            state.phase = Phase::Reviewing;
        }
        0
    });
    if outcome == 0 {
        trace("quit requested; reviewing outside AppKit termination");
        schedule_review();
    }
    // NSTerminateCancel = 0, NSTerminateNow = 1. Never return NSTerminateLater:
    // AppKit must remain responsive while our in-window decisions are visible.
    outcome
}
fn schedule_review() {
    let task = STATE.with(|state| {
        let mut state = state.borrow_mut();
        if state.phase != Phase::Reviewing || state.queued {
            return None;
        }
        state.queued = true;
        Some(MainTask::Review(state.generation))
    });
    if let Some(task) = task {
        post(task);
    }
}
pub fn continue_review(_cx: &mut App) {
    schedule_review();
}
pub fn end_all_terminals() {
    let active = STATE.with(|state| {
        let mut state = state.borrow_mut();
        if state.phase != Phase::Reviewing {
            return false;
        }
        state.end_all_terminals = true;
        true
    });
    if active {
        schedule_review();
    }
}
pub fn ending_all_terminals() -> bool {
    STATE.with(|state| {
        let state = state.borrow();
        state.phase == Phase::Reviewing && state.end_all_terminals
    })
}
pub fn cancel_review() {
    let generation = reset();
    trace("quit cancelled by user");
    post(MainTask::ClearPrompts(generation));
}
fn reset() -> u64 {
    STATE.with(|state| {
        let mut state = state.borrow_mut();
        state.phase = Phase::Idle;
        state.queued = false;
        state.end_all_terminals = false;
        state.generation = state.generation.wrapping_add(1);
        state.generation
    })
}
fn abort_review(reason: &str) {
    let generation = reset();
    trace(reason);
    post(MainTask::ClearPrompts(generation));
}
fn post(task: MainTask) {
    #[cfg(test)]
    if testing::post_if_enabled(task) {
        return;
    }
    unsafe {
        dispatch_async_f(
            std::ptr::addr_of!(_dispatch_main_q).cast_mut().cast(),
            Box::into_raw(Box::new(task)).cast(),
            run_posted,
        );
    }
}
extern "C" fn run_posted(context: *mut c_void) {
    let task = *unsafe { Box::from_raw(context.cast::<MainTask>()) };
    execute_task(task);
}
fn execute_task(task: MainTask) {
    if catch_unwind(AssertUnwindSafe(|| run_task(task))).is_err() {
        match task {
            MainTask::Review(_) => abort_review("quit review panicked; cancelled safely"),
            MainTask::ClearPrompts(_) => {
                reset();
                trace("quit prompt cleanup failed; next Quit can retry");
            }
        }
    }
}
fn run_task(task: MainTask) {
    match task {
        MainTask::ClearPrompts(generation) => {
            let app = STATE.with(|state| {
                let state = state.borrow();
                (state.phase == Phase::Idle && state.generation == generation)
                    .then(|| state.app.clone())
                    .flatten()
            });
            if let Some(app) = app {
                let _ = app.update(|cx| {
                    crate::editor_window::clear_quit_prompts(cx);
                    crate::terminal_window::clear_quit_prompts(cx);
                });
            }
        }
        MainTask::Review(generation) => {
            let app = STATE.with(|state| {
                let mut state = state.borrow_mut();
                if state.phase != Phase::Reviewing || state.generation != generation {
                    return None;
                }
                state.queued = false;
                state.app.clone()
            });
            let Some(app) = app else {
                return;
            };
            // Return the decision from update BEFORE making any AppKit call that
            // can synchronously invoke GPUI's applicationWillTerminate callback.
            let result = catch_unwind(AssertUnwindSafe(|| {
                app.update(|cx| {
                    if let Some(window) = crate::app::quit_blocker(cx) {
                        crate::editor_window::clear_quit_prompts(cx);
                        crate::terminal_window::clear_quit_prompts(cx);
                        Review::Busy(window)
                    } else if let Some(window) = crate::editor_window::review_quit(cx) {
                        Review::Editor(window)
                    } else if let Some(window) = crate::terminal_window::review_quit(cx) {
                        Review::Terminal(window)
                    } else if !crate::native::prepare_media_quit() {
                        Review::Media
                    } else {
                        Review::Ready
                    }
                })
            }));
            match result {
                Ok(Ok(Review::Ready)) => approve(generation),
                Ok(Ok(Review::Media)) => {
                    // Let the worker kill/reap its decoder; keep AppKit and GPUI responsive.
                    let _ = app.update(|cx| {
                        cx.spawn(async move |cx| {
                            gpui::Timer::after(std::time::Duration::from_millis(25)).await;
                            let _ = cx.update(continue_review);
                        })
                        .detach();
                    });
                }
                Ok(Ok(Review::Editor(window))) => {
                    trace("quit awaiting an editor decision");
                    reveal(&app, window);
                }
                Ok(Ok(Review::Busy(window))) => {
                    reset();
                    trace("quit cancelled: transfers are running or queued");
                    reveal(&app, window);
                }
                Ok(Ok(Review::Terminal(window))) => {
                    trace("quit awaiting a terminal decision");
                    reveal(&app, window);
                }
                Ok(Err(_)) => {
                    trace("GPUI app released; finishing native quit");
                    approve(generation);
                }
                Err(_) => abort_review("quit review panicked; cancelled safely"),
            }
        }
    }
}
fn approve(generation: u64) {
    let approved = STATE.with(|state| {
        let mut state = state.borrow_mut();
        if state.phase != Phase::Reviewing || state.generation != generation {
            return false;
        }
        state.phase = Phase::Approved;
        state.queued = false;
        true
    });
    if !approved {
        return;
    }
    trace("quit approved; entering AppKit outside the GPUI borrow");
    #[cfg(test)]
    if testing::terminate_if_enabled() {
        return;
    }
    unsafe {
        let app: *mut Object = msg_send![Class::get("NSApplication").unwrap(), sharedApplication];
        let _: () = msg_send![app,terminate:std::ptr::null_mut::<Object>()];
    }
    // A delegate or OS dialog can cancel termination. A later Quit must retry.
    STATE.with(|state| {
        let mut state = state.borrow_mut();
        if state.phase == Phase::Approved {
            state.phase = Phase::Idle;
        }
    });
}
fn reveal(app: &AsyncApp, handle: AnyWindowHandle) {
    #[cfg(test)]
    if testing::reveal_if_enabled(handle) {
        return;
    }
    // Retain the exact NSWindow in a read-only GPUI update; activate it only
    // after that update releases App, since activation can re-enter GPUI too.
    let native = app.update(|cx| {
        cx.update_window(handle, |_, window, _| {
            use raw_window_handle::{HasWindowHandle, RawWindowHandle};
            let handle = HasWindowHandle::window_handle(window).ok()?;
            let RawWindowHandle::AppKit(native) = handle.as_raw() else {
                return None;
            };
            unsafe {
                let view = native.ns_view.as_ptr().cast::<Object>();
                let window: *mut Object = msg_send![view, window];
                if window.is_null() {
                    return None;
                }
                let retained: *mut Object = msg_send![window, retain];
                Some(retained)
            }
        })
    });
    if let Ok(Ok(Some(window))) = native {
        unsafe {
            let _: () = msg_send![window,deminiaturize:std::ptr::null_mut::<Object>()];
            let _: () = msg_send![window,makeKeyAndOrderFront:std::ptr::null_mut::<Object>()];
            let app: *mut Object =
                msg_send![Class::get("NSApplication").unwrap(), sharedApplication];
            let _: () = msg_send![app,activateIgnoringOtherApps:YES];
            let _: () = msg_send![window, release];
        }
    }
}
fn trace(message: &str) {
    #[cfg(not(test))]
    {
        use std::{io::Write, os::unix::fs::OpenOptionsExt};
        let path = explorer::session::home().join("Library/Application Support/Explorer/quit.log");
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if std::fs::metadata(&path).is_ok_and(|m| m.len() > 128 * 1024) {
            let _ = std::fs::rename(&path, path.with_file_name("quit.previous.log"));
        }
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(path)
        {
            let _ = writeln!(
                file,
                "{:?} v{} pid={} {message}",
                std::time::SystemTime::now(),
                env!("CARGO_PKG_VERSION"),
                std::process::id()
            );
        }
    }
    #[cfg(test)]
    let _ = message;
}

#[cfg(test)]
#[allow(dead_code)]
pub(crate) mod testing {
    use super::*;
    use std::collections::VecDeque;
    #[derive(Default)]
    struct Host {
        tasks: VecDeque<MainTask>,
        terminated: usize,
        revealed: Vec<AnyWindowHandle>,
    }
    thread_local! {static HOST:RefCell<Option<Host>>=const{RefCell::new(None)};}
    pub fn install(cx: &App) {
        STATE.with(|state| {
            *state.borrow_mut() = State {
                app: Some(cx.to_async()),
                installed: true,
                phase: Phase::Idle,
                generation: 0,
                queued: false,
                end_all_terminals: false,
            }
        });
        HOST.with(|host| *host.borrow_mut() = Some(Host::default()));
    }
    pub fn request() -> usize {
        super::request()
    }
    pub fn run_next() -> bool {
        let task = HOST.with(|host| {
            host.borrow_mut()
                .as_mut()
                .and_then(|host| host.tasks.pop_front())
        });
        if let Some(task) = task {
            super::execute_task(task);
            true
        } else {
            false
        }
    }
    pub fn drain() {
        for _ in 0..20 {
            if !run_next() {
                return;
            }
        }
        panic!("quit tasks did not settle");
    }
    pub fn terminated() -> usize {
        HOST.with(|host| host.borrow().as_ref().unwrap().terminated)
    }
    pub fn pending_tasks() -> usize {
        HOST.with(|host| host.borrow().as_ref().unwrap().tasks.len())
    }
    pub fn revealed() -> Vec<AnyWindowHandle> {
        HOST.with(|host| host.borrow().as_ref().unwrap().revealed.clone())
    }
    pub fn idle() -> bool {
        STATE.with(|state| state.borrow().phase == Phase::Idle)
    }
    pub fn disconnect() {
        STATE.with(|state| state.borrow_mut().app = None);
    }
    pub(super) fn post_if_enabled(task: MainTask) -> bool {
        HOST.with(|host| {
            if let Some(host) = host.borrow_mut().as_mut() {
                host.tasks.push_back(task);
                true
            } else {
                false
            }
        })
    }
    pub(super) fn reveal_if_enabled(handle: AnyWindowHandle) -> bool {
        HOST.with(|host| {
            if let Some(host) = host.borrow_mut().as_mut() {
                host.revealed.push(handle);
                true
            } else {
                false
            }
        })
    }
    pub(super) fn terminate_if_enabled() -> bool {
        if !HOST.with(|host| host.borrow().is_some()) {
            return false;
        }
        assert_eq!(super::request(), 1, "final native request must be approved");
        let app = STATE.with(|state| state.borrow().app.clone());
        // Simulate GPUI's synchronous applicationWillTerminate callback. This
        // borrow panics if approval is still inside AsyncApp::update.
        if let Some(app) = app {
            app.update(|_| ()).unwrap();
        }
        HOST.with(|host| host.borrow_mut().as_mut().unwrap().terminated += 1);
        true
    }
}
