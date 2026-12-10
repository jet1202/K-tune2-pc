//! UI language (Japanese / English / Arabic / Esperanto).
//!
//! The Slint UI is written in Japanese and translated with `@tr()` and the bundled
//! `translations/<lang>/LC_MESSAGES/k-tune.po`. Messages built in Rust use [`tr!`].

use std::sync::atomic::{AtomicU8, Ordering};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lang {
    Ja,
    En,
    Ar,
    Eo,
}

static LANG: AtomicU8 = AtomicU8::new(0);

pub fn lang() -> Lang {
    match LANG.load(Ordering::Relaxed) {
        1 => Lang::En,
        2 => Lang::Ar,
        3 => Lang::Eo,
        _ => Lang::Ja,
    }
}

/// True when the UI is in Japanese (number formats with 万 / 億 etc.).
pub fn ja() -> bool {
    lang() == Lang::Ja
}

/// `hl` for YouTube requests, so shelf titles, view counts etc. match the UI.
/// YouTube has no Esperanto, so English is used there.
pub fn hl() -> &'static str {
    match lang() {
        Lang::Ja => "ja",
        Lang::En | Lang::Eo => "en",
        Lang::Ar => "ar",
    }
}

pub fn accept_language() -> &'static str {
    match lang() {
        Lang::Ja => "ja,en;q=0.8",
        Lang::En => "en,ja;q=0.8",
        Lang::Ar => "ar,en;q=0.8",
        Lang::Eo => "eo,en;q=0.8",
    }
}

/// Setting value: 0 = follow the system, 1 = Japanese, 2 = English, 3 = Arabic, 4 = Esperanto.
pub fn resolve(setting: i32) -> Lang {
    match setting {
        1 => Lang::Ja,
        2 => Lang::En,
        3 => Lang::Ar,
        4 => Lang::Eo,
        _ => system_lang(),
    }
}

/// Switches the language of the Rust messages and of the Slint UI (needs a component to exist).
pub fn apply(setting: i32) {
    let lang = resolve(setting);
    LANG.store(lang as u8, Ordering::Relaxed);
    let _ = slint::select_bundled_translation(match lang {
        Lang::Ja => "",
        Lang::En => "en",
        Lang::Ar => "ar",
        Lang::Eo => "eo",
    });
}

#[cfg(windows)]
fn system_lang() -> Lang {
    #[link(name = "kernel32")]
    extern "system" {
        fn GetUserDefaultUILanguage() -> u16;
    }
    // SAFETY: no arguments, just returns the LANGID.
    let id = unsafe { GetUserDefaultUILanguage() };
    // Windows has no Esperanto display language.
    match id & 0x3ff {
        0x11 => Lang::Ja, // LANG_JAPANESE
        0x01 => Lang::Ar, // LANG_ARABIC
        _ => Lang::En,
    }
}

/// Apps started from the Finder have no `LANG`: the language list of System Settings is
/// read instead ("(\n    \"ja-JP\",\n    \"en-JP\"\n)").
#[cfg(target_os = "macos")]
fn system_lang() -> Lang {
    let out = std::process::Command::new("defaults")
        .args(["read", "-g", "AppleLanguages"])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
        .unwrap_or_default();
    let first = out
        .split(|c: char| c == '(' || c == ')' || c == ',' || c.is_whitespace())
        .map(|s| s.trim_matches('"'))
        .find(|s| !s.is_empty())
        .unwrap_or_default();
    lang_of_code(first)
}

#[cfg(not(any(windows, target_os = "macos")))]
fn system_lang() -> Lang {
    let v = ["LC_ALL", "LC_MESSAGES", "LANG"].iter().find_map(|v| std::env::var(v).ok().filter(|s| !s.is_empty())).unwrap_or_default();
    lang_of_code(&v)
}

/// "ja_JP.UTF-8" / "ja-JP" / "ar" … → the UI language (English for anything else).
#[cfg_attr(windows, allow(dead_code))]
fn lang_of_code(v: &str) -> Lang {
    if v.starts_with("ja") {
        Lang::Ja
    } else if v.starts_with("ar") {
        Lang::Ar
    } else if v.starts_with("eo") {
        Lang::Eo
    } else {
        Lang::En
    }
}

/// A message in every language: `tr!("{n} 曲", "{n} songs", "{n} أغنية", "{n} kantoj")`
/// (Japanese, English, Arabic, Esperanto). All are format strings and can use the same
/// captured variables (or the same positional arguments, each of them used in every language).
#[macro_export]
macro_rules! tr {
    ($ja:literal, $en:literal, $ar:literal, $eo:literal $(, $a:expr)* $(,)?) => {
        match $crate::i18n::lang() {
            $crate::i18n::Lang::Ja => format!($ja $(, $a)*),
            $crate::i18n::Lang::En => format!($en $(, $a)*),
            $crate::i18n::Lang::Ar => format!($ar $(, $a)*),
            $crate::i18n::Lang::Eo => format!($eo $(, $a)*),
        }
    };
}
