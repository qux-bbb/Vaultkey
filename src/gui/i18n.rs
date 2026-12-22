//! Lightweight desktop localization: Simplified Chinese (default) and English.

use std::sync::atomic::{AtomicU8, Ordering};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Language {
    #[default]
    Zh,
    En,
}

impl Language {
    pub(crate) fn toggled(self) -> Self {
        match self {
            Language::Zh => Language::En,
            Language::En => Language::Zh,
        }
    }
}

static CURRENT: AtomicU8 = AtomicU8::new(0);

/// Set the process-wide UI language. The desktop app has one window, so a
/// small global is enough and lets background tasks format messages as well.
pub(crate) fn set_language(language: Language) {
    let value = match language {
        Language::Zh => 0,
        Language::En => 1,
    };
    CURRENT.store(value, Ordering::Relaxed);
}

pub(crate) fn current_language() -> Language {
    if CURRENT.load(Ordering::Relaxed) == 1 {
        Language::En
    } else {
        Language::Zh
    }
}

/// Pick the Chinese or English text for the currently active UI language.
pub(crate) fn tr(zh: &'static str, en: &'static str) -> &'static str {
    if current_language() == Language::Zh {
        zh
    } else {
        en
    }
}

/// Same as `tr` for already formatted/owned strings.
pub(crate) fn tr_string(zh: String, en: String) -> String {
    if current_language() == Language::Zh {
        zh
    } else {
        en
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn language_toggles_symmetrically() {
        assert_eq!(Language::Zh.toggled(), Language::En);
        assert_eq!(Language::En.toggled(), Language::Zh);
    }
}
