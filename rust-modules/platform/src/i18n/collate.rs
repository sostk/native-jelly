//! Name collation through the television's own ICU.
//!
//! Every supported firmware ships ICU (`libicui18n` 50 on 1.2.0 up to 74 on 11.2.0, per
//! `tools/fwcompat.py --inventory libicu`), and each exports the five `ucol_*` functions used here
//! under its version suffix (`ucol_open_62`). Loading it at run time costs the package nothing and
//! gives every UI language CLDR's collation for it, with no per-language code. The library and its
//! symbols are found by version: the SONAME `libicui18n.so.N` that opens fixes the `_N` suffix.
//! Where no ICU opens, or the language's collator does not, names compare case-insensitively by
//! code point, the order these lists had before.
use std::cmp::Ordering;
use std::ffi::{c_char, c_int, c_void, CString};
use std::sync::{Mutex, OnceLock};

use nj_base::dynlib::Handle;

type UCollator = c_void;
pub(super) type UErrorCode = c_int;

/// `UColAttribute` / `UColAttributeValue` / `UCollationStrength`, stable across ICU releases.
const UCOL_NUMERIC_COLLATION: c_int = 7;
const UCOL_ON: c_int = 17;
const UCOL_PRIMARY: c_int = 0;

pub(super) struct Icu {
    handle: Handle,
    /// what this ICU appends to every symbol name
    suffix: String,
    version: u32,
    open: unsafe extern "C" fn(*const c_char, *mut UErrorCode) -> *mut UCollator,
    close: unsafe extern "C" fn(*mut UCollator),
    set_strength: unsafe extern "C" fn(*mut UCollator, c_int),
    set_attribute: unsafe extern "C" fn(*mut UCollator, c_int, c_int, *mut UErrorCode),
    strcoll_utf8:
        unsafe extern "C" fn(*mut UCollator, *const c_char, i32, *const c_char, i32, *mut UErrorCode) -> c_int,
}

impl Icu {
    /// The address of the C function `name` in this ICU.
    pub(super) fn sym(&self, name: &str) -> Option<*mut c_void> {
        sym(&self.handle, name, &self.suffix)
    }
}

fn sym(handle: &Handle, name: &str, suffix: &str) -> Option<*mut c_void> {
    // A null address is refused here: transmuting it into a fn pointer would be UB.
    handle.sym(&format!("{name}{suffix}")).filter(|p| !p.is_null())
}

/// The newest ICU this process can open, once. Versions are tried from the top down so a firmware
/// newer than the inventories still resolves; macOS (the desktop simulator) carries ICU as
/// `libicucore` with unsuffixed symbols.
pub(super) fn icu() -> Option<&'static Icu> {
    static ICU: OnceLock<Option<Icu>> = OnceLock::new();
    ICU.get_or_init(|| {
        let mut candidates: Vec<(String, String, u32)> = (50..=99)
            .rev()
            .map(|n| (format!("libicui18n.so.{n}"), format!("_{n}"), n))
            .collect();
        if cfg!(target_os = "macos") {
            candidates.push(("libicucore.A.dylib".into(), String::new(), 0));
        }
        let icu = candidates.iter().find_map(|(soname, suffix, version)| {
            let (handle, _) = Handle::open(&[soname.as_str()])?;
            let sym = |name: &str| sym(&handle, name, suffix);
            // SAFETY: the five signatures are ICU's C API (`ucol.h`), unchanged since ICU 50.
            unsafe {
                Some(Icu {
                    handle,
                    suffix: suffix.clone(),
                    version: *version,
                    open: std::mem::transmute(sym("ucol_open")?),
                    close: std::mem::transmute(sym("ucol_close")?),
                    set_strength: std::mem::transmute(sym("ucol_setStrength")?),
                    set_attribute: std::mem::transmute(sym("ucol_setAttribute")?),
                    strcoll_utf8: std::mem::transmute(sym("ucol_strcollUTF8")?),
                })
            }
        });
        nj_base::eventlog::log(&match &icu {
            Some(icu) => format!("collation: system ICU {}", icu.version),
            None => "collation: no system ICU; names compare by code point".into(),
        });
        icu
    })
    .as_ref()
}

/// One language's collator: CLDR's default collation for the ICU locale, numbers compared by
/// value (`Episode 2` before `Episode 10`), case and accents ignored (primary strength).
pub(super) struct Collation(Option<(&'static Icu, Mutex<Collator>)>);

struct Collator(*mut UCollator);
// SAFETY: the pointer is only used under the `Mutex`, and closed once, on drop.
unsafe impl Send for Collator {}

impl Drop for Collator {
    fn drop(&mut self) {
        if let Some(icu) = icu() {
            unsafe { (icu.close)(self.0) };
        }
    }
}

impl Collation {
    /// `locale` is an ICU locale ID (`zh`, `zh_Hant`, `ru`, `root`).
    pub(super) fn new(locale: &str) -> Self {
        let Some(icu) = icu() else { return Self(None) };
        let Ok(id) = CString::new(locale) else { return Self(None) };
        let mut status: UErrorCode = 0;
        let ptr = unsafe { (icu.open)(id.as_ptr(), &mut status) };
        // A positive UErrorCode is a failure; negative ones are warnings (a fallback locale).
        if ptr.is_null() || status > 0 {
            return Self(None);
        }
        let collator = Collator(ptr);
        unsafe {
            (icu.set_strength)(ptr, UCOL_PRIMARY);
            (icu.set_attribute)(ptr, UCOL_NUMERIC_COLLATION, UCOL_ON, &mut status);
        }
        if status > 0 {
            return Self(None);
        }
        Self(Some((icu, Mutex::new(collator))))
    }

    /// Whether the system collator is in use, rather than the code-point fallback.
    pub(super) fn is_system(&self) -> bool {
        self.0.is_some()
    }

    pub(super) fn compare(&self, a: &str, b: &str) -> Ordering {
        let fallback = || a.to_lowercase().cmp(&b.to_lowercase());
        let Some((icu, collator)) = &self.0 else { return fallback() };
        let (Ok(la), Ok(lb)) = (i32::try_from(a.len()), i32::try_from(b.len())) else { return fallback() };
        let collator = collator.lock().unwrap_or_else(|e| e.into_inner());
        let mut status: UErrorCode = 0;
        let r = unsafe {
            (icu.strcoll_utf8)(collator.0, a.as_ptr().cast(), la, b.as_ptr().cast(), lb, &mut status)
        };
        if status > 0 {
            return fallback();
        }
        r.cmp(&0)
    }
}
