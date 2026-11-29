//! Pointer activation is keyed by path, independent of virtualized row indices.
use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

struct Press {
    tab: usize,
    path: PathBuf,
    time: Instant,
}
struct PointerPress {
    origin: (f32, f32),
    dragging: bool,
}

pub struct RowClicks {
    last: Option<Press>,
    down: Option<Press>,
    pointer: Option<PointerPress>,
    activated_press: Option<(usize, PathBuf)>,
    interval: Duration,
}
impl Default for RowClicks {
    fn default() -> Self {
        Self::new(Duration::from_millis(500))
    }
}
impl RowClicks {
    /// Keep a usable app activation window when macOS is configured for very
    /// fast double-clicks; preserve slower accessibility preferences.
    pub fn for_system(interval: Duration) -> Self {
        Self::new(interval.max(Duration::from_millis(500)))
    }
    pub fn interval(&self) -> Duration {
        self.interval
    }
    pub fn new(interval: Duration) -> Self {
        Self {
            last: None,
            down: None,
            pointer: None,
            activated_press: None,
            interval,
        }
    }
    pub fn clear(&mut self) {
        self.last = None;
        self.down = None;
        self.pointer = None;
        self.activated_press = None;
    }
    pub fn release(&mut self) {
        self.pointer = None;
    }
    pub fn is_interacting(&self, now: Instant) -> bool {
        self.pointer.is_some()
            || self
                .down
                .as_ref()
                .is_some_and(|last| now.saturating_duration_since(last.time) <= self.interval)
            || self
                .last
                .as_ref()
                .is_some_and(|last| now.saturating_duration_since(last.time) <= self.interval)
    }
    /// GPUI starts a drag after only two pixels. Suppress that default until the
    /// pointer has moved eight pixels, then cancel the click sequence.
    pub fn suppress_drag_motion(&mut self, position: (f32, f32)) -> bool {
        let Some(pointer) = self.pointer.as_mut() else {
            return false;
        };
        if self.activated_press.is_some() {
            return true;
        }
        if pointer.dragging {
            return false;
        }
        if (position.0 - pointer.origin.0).hypot(position.1 - pointer.origin.1) < 8.0 {
            return true;
        }
        pointer.dragging = true;
        self.last = None;
        self.down = None;
        false
    }
    pub fn begin_press(&mut self, position: (f32, f32)) {
        self.activated_press = None;
        self.pointer = Some(PointerPress {
            origin: position,
            dragging: false,
        });
    }
    /// Cocoa identifies a native double-click on the second down event. Open
    /// immediately so a drag, focus change, or lost up event cannot swallow it.
    pub fn native_press(&mut self, tab: usize, path: &Path, count: usize) -> bool {
        let same_item = self
            .last
            .as_ref()
            .is_none_or(|last| last.tab == tab && last.path == path);
        if count < 2 || count % 2 != 0 || !same_item {
            return false;
        }
        self.last = None;
        self.down = None;
        self.activated_press = Some((tab, path.to_path_buf()));
        true
    }
    /// Count presses independently of GPUI's completed-click/drag state. Some
    /// synthetic input reports every native click count as one.
    pub fn press(&mut self, tab: usize, path: &Path, now: Instant, count: usize) -> bool {
        let timed = self.down.as_ref().is_some_and(|last| {
            last.tab == tab
                && last.path == path
                && now.saturating_duration_since(last.time) <= self.interval
        });
        let same_press_target = self
            .down
            .as_ref()
            .is_none_or(|last| last.tab == tab && last.path == path);
        if (same_press_target && self.native_press(tab, path, count)) || timed {
            self.last = None;
            self.down = None;
            self.activated_press = Some((tab, path.to_path_buf()));
            true
        } else {
            self.down = Some(Press {
                tab,
                path: path.to_path_buf(),
                time: now,
            });
            false
        }
    }
    pub fn consume_native_release(&mut self, tab: usize, path: &Path) -> bool {
        let consumed = self
            .activated_press
            .take()
            .is_some_and(|(pressed_tab, pressed_path)| pressed_tab == tab && pressed_path == path);
        if consumed {
            self.release();
        }
        consumed
    }
    /// Completed clicks select rows and provide a fallback for synthetic input.
    /// A release after native press activation must never open the item twice.
    pub fn complete(&mut self, tab: usize, path: &Path, now: Instant, native_count: usize) -> bool {
        self.release();
        if self.consume_native_release(tab, path) {
            return false;
        }
        let same_item = self
            .last
            .as_ref()
            .is_some_and(|last| last.tab == tab && last.path == path);
        let native_double = native_count == 2 && (self.last.is_none() || same_item);
        let timed_double = same_item
            && self
                .last
                .as_ref()
                .is_some_and(|last| now.saturating_duration_since(last.time) <= self.interval);
        if native_double || timed_double {
            self.clear();
            return true;
        }
        self.last = Some(Press {
            tab,
            path: path.to_path_buf(),
            time: now,
        });
        false
    }
}

/// Finder-style name selection without changing the folder's search filter.
#[derive(Default)]
pub struct TypeAhead {
    prefix: String,
    last: Option<Instant>,
}
impl TypeAhead {
    const INTERVAL: Duration = Duration::from_secs(1);
    pub fn prefix(&self) -> &str {
        &self.prefix
    }
    pub fn clear(&mut self) {
        self.prefix.clear();
        self.last = None;
    }
    pub fn expire(&mut self, now: Instant) -> bool {
        if self
            .last
            .is_some_and(|last| now.saturating_duration_since(last) >= Self::INTERVAL)
        {
            self.clear();
            true
        } else {
            false
        }
    }
    pub fn search(
        &mut self,
        text: &str,
        names: &[&str],
        current: Option<usize>,
        now: Instant,
    ) -> Option<usize> {
        if names.is_empty()
            || text.chars().count() != 1
            || text.chars().any(|c| c.is_control() || c.is_whitespace())
        {
            return None;
        }
        let key = text.to_lowercase();
        let continuing = self
            .last
            .is_some_and(|last| now.saturating_duration_since(last) < Self::INTERVAL);
        let extend = continuing && self.prefix != key;
        if extend {
            self.prefix.push_str(&key);
        } else {
            self.prefix = key;
        }
        self.last = Some(now);
        let current = current.filter(|&i| i < names.len());
        let start = if extend {
            current.unwrap_or(0)
        } else {
            current.map_or(0, |i| (i + 1) % names.len())
        };
        (start..names.len())
            .chain(0..start)
            .find(|&i| names[i].to_lowercase().starts_with(&self.prefix))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn path() -> &'static Path {
        Path::new("/tmp/folder")
    }
    #[test]
    fn captured_press_pairs_cannot_cross_paths_or_tabs_when_releases_are_lost() {
        let mut clicks = RowClicks::default();
        let now = Instant::now();
        assert!(!clicks.press(1, path(), now, 1));
        assert!(!clicks.press(1, Path::new("/tmp/other"), now, 2));
        assert!(!clicks.press(2, Path::new("/tmp/other"), now, 2));
        assert!(clicks.press(2, Path::new("/tmp/other"), now, 1));
    }
    #[test]
    fn native_press_is_consumed_before_release_and_triple_click() {
        let mut clicks = RowClicks::default();
        let now = Instant::now();
        clicks.begin_press((20., 20.));
        assert!(!clicks.native_press(1, path(), 1));
        assert!(!clicks.complete(1, path(), now, 1));
        clicks.begin_press((20., 20.));
        assert!(clicks.native_press(1, path(), 2));
        assert!(
            clicks.suppress_drag_motion((50., 50.)),
            "opening cannot also start a drag"
        );
        assert!(!clicks.complete(1, path(), now, 2));
        clicks.begin_press((20., 20.));
        assert!(!clicks.native_press(1, path(), 3));
        assert!(!clicks.complete(1, path(), now, 3));
        clicks.begin_press((20., 20.));
        assert!(clicks.native_press(1, path(), 4));
    }
    #[test]
    fn native_press_cannot_activate_a_different_row() {
        let mut clicks = RowClicks::default();
        clicks.complete(1, path(), Instant::now(), 1);
        clicks.begin_press((20., 20.));
        assert!(!clicks.native_press(1, Path::new("/tmp/other"), 2));
        assert!(!clicks.native_press(2, path(), 2));
    }
    #[test]
    fn synthetic_double_click_does_not_need_release_counts() {
        let mut clicks = RowClicks::default();
        let now = Instant::now();
        assert!(!clicks.complete(1, path(), now, 1));
        clicks.release();
        assert!(clicks.complete(1, path(), now + Duration::from_millis(180), 1));
    }
    #[test]
    fn native_double_click_survives_pointer_drift_and_delayed_delivery() {
        let mut clicks = RowClicks::default();
        let now = Instant::now();
        assert!(!clicks.complete(1, path(), now, 1));
        clicks.release();
        assert!(clicks.complete(1, path(), now + Duration::from_secs(2), 2));
    }
    #[test]
    fn native_double_click_does_not_require_first_press_to_be_delivered() {
        assert!(RowClicks::default().complete(1, path(), Instant::now(), 2));
    }
    #[test]
    fn synthetic_clicks_on_icon_then_label_activate_same_item() {
        let mut clicks = RowClicks::default();
        let now = Instant::now();
        assert!(!clicks.complete(1, path(), now, 1));
        clicks.release();
        assert!(clicks.complete(1, path(), now + Duration::from_millis(180), 1));
    }
    #[test]
    fn changing_paths_or_tabs_never_activates_another_item() {
        let mut clicks = RowClicks::default();
        let now = Instant::now();
        assert!(!clicks.complete(1, path(), now, 1));
        clicks.release();
        assert!(!clicks.complete(1, Path::new("/tmp/b"), now + Duration::from_millis(80), 2));
        clicks.release();
        assert!(!clicks.complete(2, Path::new("/tmp/b"), now + Duration::from_millis(160), 2));
    }
    #[test]
    fn slow_single_clicks_do_not_activate() {
        let mut clicks = RowClicks::default();
        let now = Instant::now();
        assert!(!clicks.complete(1, path(), now, 1));
        clicks.release();
        assert!(!clicks.complete(1, path(), now + Duration::from_millis(600), 1));
    }
    #[test]
    fn triple_click_consumes_only_one_pair() {
        let mut clicks = RowClicks::default();
        let now = Instant::now();
        assert!(!clicks.complete(1, path(), now, 1));
        clicks.release();
        assert!(clicks.complete(1, path(), now + Duration::from_millis(100), 2));
        assert!(!clicks.complete(1, path(), now + Duration::from_millis(200), 3));
    }
    #[test]
    fn clearing_navigation_state_breaks_click_pair() {
        let mut clicks = RowClicks::default();
        let now = Instant::now();
        assert!(!clicks.complete(1, path(), now, 1));
        clicks.clear();
        assert!(!clicks.complete(1, path(), now + Duration::from_millis(100), 1));
    }
    #[test]
    fn jitter_does_not_start_a_drag_but_deliberate_movement_does() {
        let mut clicks = RowClicks::default();
        let now = Instant::now();
        clicks.begin_press((20., 20.));
        assert!(clicks.suppress_drag_motion((23., 22.)));
        assert!(!clicks.suppress_drag_motion((30., 20.)));
        assert!(
            !clicks.suppress_drag_motion((21., 20.)),
            "an active drag must not stop when returning to the origin"
        );
        clicks.release();
        assert!(!clicks.complete(1, path(), now + Duration::from_millis(100), 1));
    }
    #[test]
    fn refresh_waits_for_release_and_click_interval() {
        let mut clicks = RowClicks::default();
        let now = Instant::now();
        clicks.begin_press((20., 20.));
        assert!(clicks.is_interacting(now + Duration::from_secs(2)));
        clicks.release();
        clicks.complete(1, path(), now, 1);
        assert!(clicks.is_interacting(now + Duration::from_millis(200)));
        assert!(!clicks.is_interacting(now + Duration::from_millis(600)));
        clicks.clear();
        clicks.begin_press((20., 20.));
        clicks.press(1, path(), now, 1);
        clicks.release();
        assert!(
            clicks.is_interacting(now + Duration::from_millis(200)),
            "a lost click completion must still defer refresh"
        );
        assert!(!clicks.is_interacting(now + Duration::from_millis(600)));
    }
    #[test]
    fn system_slow_double_click_preference_is_honored() {
        let mut clicks = RowClicks::for_system(Duration::from_millis(900));
        let now = Instant::now();
        clicks.complete(1, path(), now, 1);
        clicks.release();
        assert!(clicks.complete(1, path(), now + Duration::from_millis(700), 1));
    }
}

#[cfg(test)]
mod type_ahead_tests {
    use super::*;
    #[test]
    fn letters_refine_names_and_repeated_letters_cycle_with_wraparound() {
        let names = ["Alpha", "Apple", "banana", "bravo"];
        let now = Instant::now();
        let mut typing = TypeAhead::default();
        assert_eq!(typing.search("a", &names, None, now), Some(0));
        assert_eq!(
            typing.search("p", &names, Some(0), now + Duration::from_millis(100)),
            Some(1)
        );
        let later = now + Duration::from_secs(2);
        assert_eq!(typing.search("b", &names, Some(1), later), Some(2));
        assert_eq!(
            typing.search("b", &names, Some(2), later + Duration::from_millis(100)),
            Some(3)
        );
        assert_eq!(
            typing.search("B", &names, Some(3), later + Duration::from_millis(200)),
            Some(2)
        );
    }
    #[test]
    fn timeout_resets_prefix_and_unmatched_text_keeps_selection_unchanged() {
        let names = ["Alpha", "Beta"];
        let now = Instant::now();
        let mut typing = TypeAhead::default();
        assert_eq!(typing.search("a", &names, None, now), Some(0));
        assert_eq!(
            typing.search("z", &names, Some(0), now + Duration::from_millis(100)),
            None
        );
        assert_eq!(typing.prefix(), "az");
        assert_eq!(
            typing.search("b", &names, Some(0), now + Duration::from_secs(2)),
            Some(1)
        );
        assert!(typing.expire(now + Duration::from_secs(3)));
        assert!(typing.prefix().is_empty());
        assert_eq!(typing.search("enter", &names, Some(1), now), None);
        assert!(typing.prefix().is_empty());
    }
    #[test]
    fn unicode_letters_are_case_insensitive_and_clear_starts_a_new_sequence() {
        let names = ["beta", "Γamma", "γ-ray"];
        let now = Instant::now();
        let mut typing = TypeAhead::default();
        assert_eq!(typing.search("Γ", &names, None, now), Some(1));
        assert_eq!(typing.search("γ", &names, Some(1), now), Some(2));
        typing.clear();
        assert_eq!(typing.search("b", &names, Some(2), now), Some(0));
    }
}
