//! What a window called itself, and whether it still does.
//!
//! The engine commits a drop to a window handle and places that handle one
//! timer tick later. Handles are recycled: if the dragged app closes in that
//! gap, `SetWindowPos` moves whatever now owns the number. A handle is
//! therefore only usable together with the identity read at the drop — the
//! class and title — re-checked immediately before the placement. The identity
//! is read at the drop rather than at drag detection so the guard covers
//! exactly that gap: a title that changes during a long drag must not cost a
//! snap.
//!
//! Pure string comparison, so the rule is unit tested on any platform; the
//! Win32 reads that feed it live in `win32`.

/// The class and title a window had when the drop was committed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WindowIdentity {
    /// Window class name (`GetClassNameW`). Empty when it could not be read.
    pub class: String,
    /// Window text (`GetWindowTextW`). Empty when it could not be read.
    pub title: String,
}

impl WindowIdentity {
    pub fn new(class: impl Into<String>, title: impl Into<String>) -> Self {
        Self {
            class: class.into(),
            title: title.into(),
        }
    }

    /// Whether `current` is still the window this identity was captured from.
    ///
    /// The class is the strong half: it is registered per window kind, so a
    /// recycled handle almost always belongs to a different class. Win32 class
    /// names are compared case-insensitively, and an unreadable name (empty)
    /// is not evidence either way, so it falls through to the title.
    ///
    /// The title is compared exactly, which is deliberately conservative: a
    /// window whose title changed between the drag and the placement (a page
    /// finished loading) is dropped rather than risked, because a dropped
    /// snap costs one log line and a wrong `SetWindowPos` moves a window the
    /// owner never touched.
    pub fn still_matches(&self, current: &WindowIdentity) -> bool {
        if !self.class.is_empty() && !current.class.eq_ignore_ascii_case(&self.class) {
            return false;
        }
        self.title == current.title
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_same_class_and_title_still_matches() {
        let captured = WindowIdentity::new("Chrome_WidgetWin_1", "Warp — Notes");
        assert!(captured.still_matches(&captured.clone()));
    }

    #[test]
    fn a_recycled_handle_with_another_class_does_not_match() {
        // The dragged browser closed; the number now names a console window.
        let captured = WindowIdentity::new("Chrome_WidgetWin_1", "Warp — Notes");
        let recycled = WindowIdentity::new("ConsoleWindowClass", "Warp — Notes");
        assert!(!captured.still_matches(&recycled));
    }

    #[test]
    fn the_same_class_with_another_title_does_not_match() {
        let captured = WindowIdentity::new("Notepad", "untitled - Notepad");
        let other = WindowIdentity::new("Notepad", "notes.txt - Notepad");
        assert!(!captured.still_matches(&other));
    }

    #[test]
    fn class_names_compare_case_insensitively() {
        let captured = WindowIdentity::new("chrome_widgetwin_1", "x");
        let current = WindowIdentity::new("Chrome_WidgetWin_1", "x");
        assert!(captured.still_matches(&current));
    }

    #[test]
    fn an_unreadable_class_falls_back_to_the_title() {
        // `GetClassNameW` can fail on a window that is already closing, which
        // must not be read as "a different window".
        let captured = WindowIdentity::new("", "untitled - Notepad");
        assert!(captured.still_matches(&WindowIdentity::new("", "untitled - Notepad")));
        assert!(!captured.still_matches(&WindowIdentity::new("", "other")));
    }
}
