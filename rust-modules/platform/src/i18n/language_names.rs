//! What a language is called in the interface language, asked of the television's own ICU: the file
//! and the server name languages by code or in English.
use std::ffi::{c_int, CString};

use super::collate::{icu, Icu};

/// ICU's answer when it has no name in the language asked for: it wrote the code itself, or the name
/// in the process's own language.
const U_USING_DEFAULT_WARNING: c_int = -127;

/// The name of the language `tag` (`fr`, `pt-br`, `zh-hant`) in `locale`, an ICU locale ID, with a
/// capital like the interface's other names. Give the ISO 639-1 code where a language has one: ICU
/// before 72 does not know `fre` or `ger`.
pub(super) fn name(tag: &str, locale: &str) -> Option<String> {
    name_from(icu(), tag, locale)
}

/// [`name`] from `icu`, or from a television where none opens.
pub(super) fn name_from(icu: Option<&Icu>, tag: &str, locale: &str) -> Option<String> {
    // ICU calls the empty tag an unknown language.
    let display_name = icu.filter(|_| !tag.is_empty())?.display_name?;
    let (tag, locale) = (CString::new(tag).ok()?, CString::new(locale).ok()?);
    let mut buffer = [0u16; 128];
    let mut status = 0;
    // SAFETY: both strings end in NUL, and ICU writes no more than the length it is given.
    let len = unsafe {
        display_name(tag.as_ptr(), locale.as_ptr(), buffer.as_mut_ptr(), buffer.len() as i32, &mut status)
    };
    // A positive status is a failure; a negative one a warning, such as a name found in the parent
    // locale's data.
    if status > 0 || status == U_USING_DEFAULT_WARNING {
        return None;
    }
    let name = String::from_utf16(buffer.get(..usize::try_from(len).ok()?)?).ok()?;
    let mut chars = name.chars();
    Some(chars.next()?.to_uppercase().chain(chars).collect())
}
