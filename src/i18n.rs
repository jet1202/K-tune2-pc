//! UI language (Japanese / English).
//!
//! The Slint UI is written in Japanese and translated with `@tr()` and the bundled
//! `translations/en/LC_MESSAGES/k-tune.po`. Messages built in Rust use [`tr!`].

use std::sync::atomic::{AtomicBool, Ordering};

static EN: AtomicBool = AtomicBool::new(false);

/// True when the UI is in English.
pub fn en() -> bool {
    EN.load(Ordering::Relaxed)
}

/// `hl` for YouTube requests, so shelf titles, view counts etc. match the UI.
pub fn hl() -> &'static str {
    if en() {
        "en"
    } else {
        "ja"
    }
}

pub fn accept_language() -> &'static str {
    if en() {
        "en,ja;q=0.8"
    } else {
        "ja,en;q=0.8"
    }
}

/// Setting value: 0 = follow the system, 1 = Japanese, 2 = English.
pub fn resolve(setting: i32) -> bool {
    match setting {
        1 => false,
        2 => true,
        _ => !system_is_japanese(),
    }
}

/// Switches the language of the Rust messages and of the Slint UI (needs a component to exist).
pub fn apply(setting: i32) {
    let en = resolve(setting);
    EN.store(en, Ordering::Relaxed);
    let _ = slint::select_bundled_translation(if en { "en" } else { "" });
}

#[cfg(windows)]
fn system_is_japanese() -> bool {
    #[link(name = "kernel32")]
    extern "system" {
        fn GetUserDefaultUILanguage() -> u16;
    }
    // SAFETY: no arguments, just returns the LANGID.
    let id = unsafe { GetUserDefaultUILanguage() };
    id & 0x3ff == 0x11 // LANG_JAPANESE
}

#[cfg(not(windows))]
fn system_is_japanese() -> bool {
    ["LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .find_map(|v| std::env::var(v).ok().filter(|s| !s.is_empty()))
        .is_some_and(|s| s.starts_with("ja"))
}

/// A message in both languages: `tr!("{n} 曲", "{n} songs")`. Both are format strings and can use
/// the same captured variables (or the same positional arguments).
#[macro_export]
macro_rules! tr {
    ($ja:literal, $en:literal $(, $a:expr)* $(,)?) => {
        if $crate::i18n::en() { format!($en $(, $a)*) } else { format!($ja $(, $a)*) }
    };
}
