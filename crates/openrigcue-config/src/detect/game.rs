//! Window-title rules of catalog games.

use crate::catalog::{GameInfo, WindowMatch};

/// How a catalog window name is compared with a window title.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TitleMatch {
    /// `'M'`: the title equals the name.
    Exact,
    /// `'P'`: the title starts with the name.
    Prefix,
    /// `'S'`: the title ends with the name.
    Suffix,
}

impl From<WindowMatch> for TitleMatch {
    /// The comparison named by a catalog window-match code (`'S'` is a suffix match).
    fn from(code: WindowMatch) -> Self {
        match code {
            WindowMatch::Exact => TitleMatch::Exact,
            WindowMatch::Prefix => TitleMatch::Prefix,
            WindowMatch::Suffix => TitleMatch::Suffix,
        }
    }
}

/// Window title rule of a catalog game (window name and match kind).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowRule<'a> {
    pub title: &'a str,
    pub matching: TitleMatch,
}

impl<'a> WindowRule<'a> {
    /// The rule of a catalog entry; there is no rule when either field is missing.
    pub fn of(game: &'a GameInfo) -> Option<Self> {
        Some(WindowRule { title: game.window_name.as_deref()?, matching: game.window_match?.into() })
    }

    /// Whether any non-empty title satisfies the rule (case-sensitive).
    pub fn matches_any(&self, titles: &[String]) -> bool {
        titles.iter().filter(|title| !title.is_empty()).any(|title| match self.matching {
            TitleMatch::Exact => title == self.title,
            TitleMatch::Prefix => title.starts_with(self.title),
            TitleMatch::Suffix => title.ends_with(self.title),
        })
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn rule(title: &str, matching: TitleMatch) -> WindowRule<'_> {
        WindowRule { title, matching }
    }

    fn titles(list: &[&str]) -> Vec<String> {
        list.iter().map(|title| title.to_string()).collect()
    }

    /// M exact, P prefix, S suffix, case-sensitive.
    #[test]
    fn title_rules() {
        let open = titles(&["", "rFactor v1.255", "NoLimits 2", "Live for Speed"]);
        assert!(rule("rFactor v", TitleMatch::Prefix).matches_any(&open));
        assert!(!rule("rfactor v", TitleMatch::Prefix).matches_any(&open));
        assert!(rule("Live for Speed", TitleMatch::Exact).matches_any(&open));
        assert!(!rule("Live for", TitleMatch::Exact).matches_any(&open));
        assert!(rule("2", TitleMatch::Suffix).matches_any(&open));
        assert!(!rule("NoLimits", TitleMatch::Suffix).matches_any(&open));
    }
}
