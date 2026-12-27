//! Sort keys that order text by the language of the R session. Comparing the bytes of two keys
//! gives the order of their texts.
use crate::table::Texts;

/// Follows what R says it compares with, the C runtime of the process or ICU in a language.
pub fn keys(labels: &[&str], language: &str) -> Result<Texts, String> {
    if language == "strcoll" {
        runtime(labels)
    } else {
        icu(labels, language)
    }
}

// R compares with wcscoll, which takes 20 seconds for a million texts there and contradicts itself
// on hyphens and apostrophes. Windows' own keys follow the same rules and always agree.
#[cfg(windows)]
fn runtime(labels: &[&str]) -> Result<Texts, String> {
    use std::ffi::c_int;
    use std::ptr::null;
    use std::sync::atomic::{AtomicBool, Ordering};

    const LC_COLLATE: usize = 1;
    const LCMAP_SORTKEY: u32 = 0x400;
    // wcscoll compares with this flag too.
    const SORT_STRINGSORT: u32 = 0x1000;

    unsafe extern "C" {
        // The names setlocale() chose, declared in the locale.h of the Windows SDK.
        safe fn ___lc_locale_name_func() -> *const *const u16;
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn LCMapStringEx(
            language: *const u16,
            flags: u32,
            text: *const u16,
            length: c_int,
            key: *mut u8,
            size: c_int,
            version: *const u8,
            reserved: *const u8,
            handle: isize,
        ) -> c_int;
    }

    let failed = AtomicBool::new(false);
    let keys = Texts::new(labels.len(), |i, keys| {
        // Windows refuses an empty text, whose empty key comes first.
        if labels[i].is_empty() {
            return;
        }
        let text: Vec<u16> = labels[i].encode_utf16().collect();
        let map = |key: &mut [u8]| {
            let length = c_int::try_from(text.len()).ok()?;
            let size = c_int::try_from(key.len()).ok()?;
            let flags = LCMAP_SORTKEY | SORT_STRINGSORT;
            // SAFETY: R's thread waits for this query, so the language and its name stay. Both
            // lengths match their slices. With size 0 Windows only returns the size it needs.
            let written = unsafe {
                let language = *___lc_locale_name_func().add(LC_COLLATE);
                // Windows would take its own language. R before 4.2 sets another C runtime.
                if language.is_null() {
                    return None;
                }
                let (text, key) = (text.as_ptr(), key.as_mut_ptr());
                LCMapStringEx(language, flags, text, length, key, size, null(), null(), 0)
            };
            usize::try_from(written).ok().filter(|written| *written > 0)
        };
        let start = keys.len();
        // Room for nearly every key, since asking for the size takes as long as writing it.
        keys.resize(start + 8 * text.len() + 16, 0);
        let written = map(&mut keys[start..]).or_else(|| {
            keys.resize(start + map(&mut [])?, 0);
            map(&mut keys[start..])
        });
        keys.truncate(start + written.unwrap_or_default());
        if written.is_none() {
            failed.store(true, Ordering::Relaxed);
        }
    });
    if failed.into_inner() {
        return Err("Windows could not sort this column in the language of the session.".into());
    }
    Ok(keys)
}

#[cfg(not(windows))]
fn runtime(labels: &[&str]) -> Result<Texts, String> {
    transformed(labels)
}

// R compares with strcoll there, and strxfrm gives the keys of the same order.
#[cfg(any(not(windows), test))]
pub fn transformed(labels: &[&str]) -> Result<Texts, String> {
    use std::ffi::{CString, c_char};
    use std::sync::atomic::{AtomicBool, Ordering};
    unsafe extern "C" {
        fn strxfrm(key: *mut c_char, text: *const c_char, size: usize) -> usize;
    }
    let failed = AtomicBool::new(false);
    let keys = Texts::new(labels.len(), |i, keys| {
        // A text from R has no zero byte.
        let text = CString::new(labels[i]).unwrap_or_default();
        let start = keys.len();
        let mut write = |room: usize| {
            keys.resize(start + room, 0);
            // SAFETY: The text ends with a zero byte and the key has the room given. R's thread
            // waits for this query, so the language stays. Nothing is read from a key that did
            // not fit, nor after an error, which some libraries tell by a length without end.
            unsafe { strxfrm(keys[start..].as_mut_ptr().cast(), text.as_ptr(), room) }
        };
        let mut room = 4 * labels[i].len() + 16;
        let mut length = write(room);
        if length >= room && length < isize::MAX as usize {
            // The whole key and the zero byte after it.
            room = length + 1;
            length = write(room);
        }
        if length < room {
            keys.truncate(start + length);
        } else {
            keys.truncate(start);
            failed.store(true, Ordering::Relaxed);
        }
    });
    if failed.into_inner() {
        return Err(
            "The C runtime could not sort this column in the language of the session.".into(),
        );
    }
    Ok(keys)
}

fn icu(labels: &[&str], language: &str) -> Result<Texts, String> {
    use icu_collator::{Collator, options::CollatorOptions};
    use icu_locale_core::Locale;

    // ICU says "root" for a language without rules of its own.
    let locale: Locale = match language {
        "root" => Locale::UNKNOWN,
        _ => language
            .parse()
            .map_err(|_| format!("Text columns cannot be sorted by the rules {language} yet."))?,
    };
    let collator = Collator::try_new((&locale).into(), CollatorOptions::default())
        .map_err(|error| error.to_string())?;
    Ok(Texts::new(labels.len(), |i, key| {
        let Ok(()) = collator.write_sort_key_utf8_to(labels[i].as_bytes(), key);
    }))
}
