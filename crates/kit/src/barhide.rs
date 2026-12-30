//! When the menu bar, and the notch with it, is out of sight. Stored as `menubar_mode` (when)
//! and `menubar_hide` (what: the menu "bar", or "all" of it with the notch). Before there was a
//! mode, `menubar_hide` alone hid it over an empty desktop, and still does.

pub const MODE: &str = "menubar_mode";
pub const WHAT: &str = "menubar_hide";
/// The bar's left and right on a solid piece like the notch.
pub const SOLID: &str = "menubar_solid";
/// The choices in Settings: the stored value and its name.
pub const MODES: [(&str, &str); 4] = [("on", "Always shown"), ("autohide", "Auto-hide"), ("smart", "Hide when windows are open"), ("empty", "Hide on an empty desktop")];

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Mode {
    #[default]
    On,
    Autohide,
    Smart,
    Empty,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Hide {
    pub mode: Mode,
    /// The notch hides too.
    pub notch: bool,
}

impl Hide {
    pub fn new(mode: &str, what: &str) -> Self {
        let mode = match mode {
            "on" => Mode::On,
            "autohide" => Mode::Autohide,
            "smart" => Mode::Smart,
            "empty" => Mode::Empty,
            _ if matches!(what, "bar" | "all") => Mode::Empty,
            _ => Mode::On,
        };
        Hide { mode, notch: what != "bar" }
    }

    pub fn read(t: &toml::Table) -> Self {
        Self::new(&crate::prefs::text(t, MODE, ""), &crate::prefs::text(t, WHAT, "off"))
    }

    /// The mode as it's stored.
    pub fn value(self) -> &'static str {
        MODES[self.mode as usize].0
    }

    /// Whether windows get the bar's room: nothing stays there beside them. `one`: the notch and
    /// the bar are one piece.
    pub fn frees(self, one: bool) -> bool {
        matches!(self.mode, Mode::Autohide | Mode::Smart) && (self.notch || one)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_choice_made_before_there_were_modes_still_hides_over_an_empty_desktop() {
        assert_eq!(Hide::new("", "off").mode, Mode::On);
        assert_eq!(Hide::new("", "bar"), Hide { mode: Mode::Empty, notch: false });
        assert_eq!(Hide::new("", "all"), Hide { mode: Mode::Empty, notch: true });
        // A mode, once chosen, decides.
        assert_eq!(Hide::new("on", "all").mode, Mode::On);
        assert_eq!(Hide::new("smart", "off"), Hide { mode: Mode::Smart, notch: true });
    }

    #[test]
    fn every_choice_is_read_back_as_itself() {
        for (value, _) in MODES {
            assert_eq!(Hide::new(value, "all").value(), value);
        }
    }

    #[test]
    fn windows_get_the_room_only_when_nothing_is_left_in_it() {
        assert!(Hide::new("autohide", "all").frees(false) && Hide::new("smart", "all").frees(false));
        assert!(!Hide::new("autohide", "bar").frees(false) && Hide::new("autohide", "bar").frees(true));
        assert!(!Hide::new("empty", "all").frees(false) && !Hide::new("on", "all").frees(true));
    }
}
