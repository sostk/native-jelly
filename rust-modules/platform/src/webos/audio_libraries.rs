//! The set's audio libraries and converter device, as the GStreamer audio routes need them
//! (`tv::audio_libraries`, for `devcaps::readiness`). LG's audio libraries and libpf are read as
//! files, never `dlopen`ed (that would run their constructors, and `dlsym` would find the app's own
//! exports of the same names first); the converter device is tested with `access(2)`, never opened.

/// What the files say: libaabase defines `module_appsrc_push_event` and libaudcommon the
/// `aud_event_value_*` functions, libpf calls `gst_pipeline_new` through its PLT, and
/// `/dev/lg/audio_uimc` is writable.
pub fn probe() -> crate::tv::AudioLibraries {
    let defines = |lib: &str, names: &[&str]| {
        read_lib(lib).is_some_and(|elf| names.iter().all(|n| lookup(&elf, n) == Some(Sym::Defined)))
    };
    crate::tv::AudioLibraries {
        lg_events: defines("libaabase.so.1", &["module_appsrc_push_event"])
            && defines(
                "libaudcommon.so.1",
                &["aud_event_value_get_bool", "aud_event_value_set_bool", "aud_event_value_get_int", "aud_event_value_set_int"],
            ),
        libpf_hook: read_lib("libpf-1.0.so.1").is_some_and(|elf| lookup(&elf, "gst_pipeline_new") == Some(Sym::Undefined)),
        converter: std::ffi::CString::new("/dev/lg/audio_uimc")
            .map(|p| unsafe { libc::access(p.as_ptr(), libc::W_OK) } == 0)
            .unwrap_or(false),
    }
}

fn read_lib(name: &str) -> Option<Vec<u8>> {
    ["/usr/lib/", "/lib/"].iter().find_map(|dir| std::fs::read(format!("{dir}{name}")).ok())
}

/// How a 32-bit ELF's dynamic symbol table holds a name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Sym {
    Absent,
    /// Imported (`st_shndx == SHN_UNDEF`): the library calls it through its PLT.
    Undefined,
    Defined,
}

const SHT_DYNSYM: u32 = 11;

fn u16_at(b: &[u8], at: usize) -> Option<usize> {
    Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?) as usize)
}
fn u32_at(b: &[u8], at: usize) -> Option<usize> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?) as usize)
}

/// `name` in a little-endian ELF32 file's `.dynsym`. `None` when the bytes are not such a file
/// or its tables do not fit inside it.
pub(crate) fn lookup(elf: &[u8], name: &str) -> Option<Sym> {
    if elf.get(..6)? != b"\x7fELF\x01\x01" {
        return None;
    }
    let (shoff, shentsize, shnum) = (u32_at(elf, 32)?, u16_at(elf, 46)?, u16_at(elf, 48)?);
    // The whole section header table inside the file, each header at least as long as ELF32's.
    if shentsize < 40 || shoff.checked_add(shnum.checked_mul(shentsize)?)? > elf.len() {
        return None;
    }
    let section = |i: usize| -> Option<(u32, usize, usize, usize)> {
        let at = shoff.checked_add(i.checked_mul(shentsize)?)?;
        Some((u32_at(elf, at + 4)? as u32, u32_at(elf, at + 16)?, u32_at(elf, at + 20)?, u32_at(elf, at + 24)?))
    };
    let (_, off, size, link) = (0..shnum).filter_map(section).find(|s| s.0 == SHT_DYNSYM)?;
    let (_, str_off, str_size, _) = section(link)?;
    let strtab = elf.get(str_off..str_off.checked_add(str_size)?)?;
    let syms = elf.get(off..off.checked_add(size)?)?;
    for sym in syms.chunks_exact(16) {
        let at = u32_at(sym, 0)?;
        let Some(rest) = strtab.get(at..) else { continue };
        let end = rest.iter().position(|&c| c == 0).unwrap_or(rest.len());
        if &rest[..end] == name.as_bytes() {
            return Some(if u16_at(sym, 14)? == 0 { Sym::Undefined } else { Sym::Defined });
        }
    }
    Some(Sym::Absent)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A minimal ELF32 LE with a `.dynsym` of `(name, defined)` entries and its `.dynstr`.
    fn elf(syms: &[(&str, bool)]) -> Vec<u8> {
        let mut strtab = vec![0u8];
        let mut symtab = vec![0u8; 16]; // the null symbol
        for (name, defined) in syms {
            let at = strtab.len() as u32;
            strtab.extend_from_slice(name.as_bytes());
            strtab.push(0);
            let mut s = [0u8; 16];
            s[0..4].copy_from_slice(&at.to_le_bytes());
            s[14..16].copy_from_slice(&(if *defined { 9u16 } else { 0 }).to_le_bytes());
            symtab.extend_from_slice(&s);
        }
        let mut out = vec![0u8; 52];
        out[..6].copy_from_slice(b"\x7fELF\x01\x01");
        let sym_off = out.len();
        out.extend_from_slice(&symtab);
        let str_off = out.len();
        out.extend_from_slice(&strtab);
        let shoff = out.len();
        let shdr = |kind: u32, off: usize, size: usize, link: u32| {
            let mut h = [0u8; 40];
            h[4..8].copy_from_slice(&kind.to_le_bytes());
            h[16..20].copy_from_slice(&(off as u32).to_le_bytes());
            h[20..24].copy_from_slice(&(size as u32).to_le_bytes());
            h[24..28].copy_from_slice(&link.to_le_bytes());
            h
        };
        let headers = [shdr(0, 0, 0, 0), shdr(SHT_DYNSYM, sym_off, symtab.len(), 2), shdr(3, str_off, strtab.len(), 0)];
        for h in headers {
            out.extend_from_slice(&h);
        }
        out[32..36].copy_from_slice(&(shoff as u32).to_le_bytes());
        out[46..48].copy_from_slice(&40u16.to_le_bytes());
        out[48..50].copy_from_slice(&3u16.to_le_bytes());
        out
    }

    #[test]
    fn a_dynamic_symbol_reads_as_imported_defined_or_absent() {
        let lib = elf(&[("gst_pipeline_new", false), ("module_appsrc_push_event", true)]);
        assert_eq!(lookup(&lib, "gst_pipeline_new"), Some(Sym::Undefined));
        assert_eq!(lookup(&lib, "module_appsrc_push_event"), Some(Sym::Defined));
        assert_eq!(lookup(&lib, "gst_pipeline"), Some(Sym::Absent), "a prefix is not the name");
    }

    #[test]
    fn bytes_that_are_not_a_whole_elf32_read_as_none() {
        assert_eq!(lookup(b"not an elf", "x"), None);
        let mut lib = elf(&[("x", true)]);
        lib[4] = 2; // ELF64
        assert_eq!(lookup(&lib, "x"), None);
        let lib = elf(&[("x", true)]);
        assert_eq!(lookup(&lib[..lib.len() - 1], "x"), None, "a cut section table");
    }
}
