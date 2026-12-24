//! Names in Latin letters, through the transliterator of the television's own ICU.
//!
//! The library is the one [`super::collate`] opens. Its three `utrans_*` functions are resolved
//! here, so an ICU without them still collates. The rules a script needs are in ICU's data, which
//! a firmware may have trimmed: a name then comes back unchanged, or nothing opens at all.
use std::ffi::{c_int, c_void};
use std::sync::OnceLock;

use super::collate::{icu, UErrorCode};

/// The general rule, for every script: the one a Jellyfin server romanizes sort names with
/// (`Jellyfin.Extensions`, `StringExtensions.cs`).
const RULE: &str = "Any-Latin; Latin-ASCII; Lower; NFD; [:Nonspacing Mark:] Remove; [:Punctuation:] Remove;";

const UTRANS_FORWARD: c_int = 0;

type OpenFn = unsafe extern "C" fn(*const u16, i32, c_int, *const u16, i32, *mut c_void, *mut UErrorCode) -> *mut c_void;
type CloseFn = unsafe extern "C" fn(*mut c_void);
type ApplyFn = unsafe extern "C" fn(*const c_void, *mut u16, *mut i32, i32, i32, *mut i32, *mut UErrorCode);

struct Functions {
    open: OpenFn,
    close: CloseFn,
    apply: ApplyFn,
}

fn functions() -> Option<&'static Functions> {
    static FUNCTIONS: OnceLock<Option<Functions>> = OnceLock::new();
    FUNCTIONS.get_or_init(|| {
        let icu = icu()?;
        // SAFETY: the three signatures are ICU's C API (`utrans.h`), unchanged since ICU 50.
        unsafe {
            Some(Functions {
                open: std::mem::transmute::<*mut c_void, OpenFn>(icu.sym("utrans_openU")?),
                close: std::mem::transmute::<*mut c_void, CloseFn>(icu.sym("utrans_close")?),
                apply: std::mem::transmute::<*mut c_void, ApplyFn>(icu.sym("utrans_transUChars")?),
            })
        }
    })
    .as_ref()
}

pub(super) struct Romanizer {
    functions: &'static Functions,
    transliterator: *mut c_void,
}

impl Drop for Romanizer {
    fn drop(&mut self) {
        unsafe { (self.functions.close)(self.transliterator) };
    }
}

impl Romanizer {
    /// By `own`, a language's rule for its own alphabet, then by the general one for the rest.
    /// `own` knows Й and Ў only as one character each, so a name sent as letter and mark is
    /// composed (`NFC`) first; the general rule reads both forms alike.
    /// ICU refuses the two together when it lacks `own`: the general one then reads everything.
    pub(super) fn new(own: Option<&str>) -> Option<Self> {
        own.and_then(|own| Self::open(&format!("NFC; {own}; {RULE}"))).or_else(|| Self::open(RULE))
    }

    pub(super) fn open(rule: &str) -> Option<Self> {
        let functions = functions()?;
        let rule: Vec<u16> = rule.encode_utf16().collect();
        let mut status: UErrorCode = 0;
        let transliterator = unsafe {
            (functions.open)(rule.as_ptr(), rule.len() as i32, UTRANS_FORWARD, std::ptr::null(), 0,
                std::ptr::null_mut(), &mut status)
        };
        if transliterator.is_null() {
            return None;
        }
        let romanizer = Self { functions, transliterator };
        (status <= 0).then_some(romanizer)
    }

    /// `text`, a few characters long, in lower-case ASCII as far as ICU has rules for it. None
    /// where it fails, which includes a result longer than the buffer.
    pub(super) fn romanize(&self, text: &str) -> Option<String> {
        let mut buffer = [0u16; 256];
        let mut length = 0;
        for unit in text.encode_utf16() {
            *buffer.get_mut(length)? = unit;
            length += 1;
        }
        let mut length = length as i32;
        let mut limit = length;
        let mut status: UErrorCode = 0;
        unsafe {
            (self.functions.apply)(self.transliterator, buffer.as_mut_ptr(), &mut length,
                buffer.len() as i32, 0, &mut limit, &mut status)
        };
        if status > 0 {
            return None;
        }
        Some(String::from_utf16_lossy(buffer.get(..usize::try_from(length).ok()?)?))
    }
}
