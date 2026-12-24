//! The faces every subtitle renderer starts with, and the order it adds them (plan D6).
//!
//! libass here runs with no font provider: it finds a face by FAMILY NAME among the faces handed
//! to `plx_ass_add_font`, and anything those faces lack falls to the default path (the CJK file,
//! with no coverage check). So Thai, Devanagari, Arabic, Han and the other scripts of the account
//! language picker are reachable only because a face named for them is in the library:
//!
//!   * `appfont.ttf`, `appfont-bold.ttf` - Inter, the family the synthesized subtitle style names
//!     (`text_ass::STYLE_FONT`). Bold also answers to the family **"PlxSubs"** (a name record under
//!     Windows langID 0x0407), as cut upstream in PlxNative.
//!   * `fonts/subs/NotoSans<Script>-Bold.ttf` - one per script, cut by `tools/cut-noto-subs.py`,
//!     listed in `fonts/subs/manifest.json`. Each answers to "PlxSubs" and "Inter" as well as to its
//!     own name, and carries no Latin, digit or punctuation codepoint Inter Bold has.
//!   * `appfont-cjk.ttc` - the five regional faces of Noto Sans CJK, each under its own name. The
//!     same Han codepoint has another form in each, so the one [`han_face`] chooses also answers to
//!     "Inter" ([`answer_to_inter`]). The default path cannot choose: libass opens it at face 0,
//!     the Korean forms.
//!
//! **The order is load-bearing.** libass breaks a tie between equally good members of a family by
//! the order they were added, and takes the first member for code 0 without a coverage check, so
//! both Inter faces go in before every Noto face: Latin, digits and punctuation can never be drawn
//! by a Noto face. The CJK collection comes next, then the Noto faces in manifest order.
//!
//! **Read at create.** The files are read from disk each time a renderer is created, handed to
//! libass (`ass_add_font` copies the bytes) and dropped. Nothing here is a process-lifetime copy:
//! the resident cost is libass's one copy per live renderer.

use super::Fault;
use nj_gfx::text::CjkFace;
use serde::Deserialize;
use std::path::{Path, PathBuf};

/// Inter Regular, then Inter Bold.
const INTER: [&str; 2] = ["appfont.ttf", "appfont-bold.ttf"];
/// Where the Noto faces and their manifest sit, under the app directory.
const SUBS_DIR: &str = "fonts/subs";
const MANIFEST: &str = "manifest.json";

#[derive(Deserialize)]
struct Manifest {
    faces: Vec<Entry>,
}

#[derive(Deserialize)]
struct Entry {
    file: String,
}

/// Every bundled face, in the order the renderer adds it. A missing or unreadable manifest is
/// `FontsUnavailable`, like a missing Inter: a package without them is broken, and subtitles that
/// silently lose a script are worse than a subtitle error that says why.
pub(super) fn bundled(asset_dir: &Path) -> Result<Vec<PathBuf>, Fault> {
    let dir = asset_dir.join(SUBS_DIR);
    let manifest: Manifest = std::fs::read(dir.join(MANIFEST))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .ok_or(Fault::FontsUnavailable)?;
    if manifest.faces.is_empty() {
        return Err(Fault::FontsUnavailable);
    }
    let mut files: Vec<PathBuf> = INTER.iter().map(|name| asset_dir.join(name)).collect();
    for entry in manifest.faces {
        // A bare file name: the manifest is payload, but a path out of the directory is never right.
        let plain = !entry.file.is_empty()
            && entry.file.ends_with(".ttf")
            && !entry.file.contains(['/', '\\', '\0'])
            && !entry.file.starts_with('.');
        if !plain {
            return Err(Fault::FontsUnavailable);
        }
        files.push(dir.join(entry.file));
    }
    Ok(files)
}

/// The regional face that draws the Han characters of a subtitle track. The face the interface's
/// language settings name (`ui`, `app::boot::cjk_face`) decides whatever the track says; when they
/// name none, the track's own `language` does, and without a usable one the interface's default
/// stays.
pub(crate) fn han_face(ui: Option<CjkFace>, language: &str) -> CjkFace {
    ui.or_else(|| CjkFace::of_language(language)).unwrap_or_default()
}

/// Windows language ID of the "Inter" alias, the one `tools/plxsubs_names.py` gives the Noto faces.
const LANG_INTER: u16 = 0x040C;

/// Let one face of the CJK collection answer to the family "Inter" as well as to its own name, the
/// way the per-script faces do. libass then finds it by coverage for every Han character that Inter
/// or an authored font lacks. The face gets a second `name` table, with one more family record, at
/// the end of the file; `None` when the bytes are not such a collection.
pub(super) fn answer_to_inter(collection: &mut Vec<u8>, face: CjkFace) -> Option<()> {
    fn be16(b: &[u8], at: usize) -> Option<usize> {
        Some(u16::from_be_bytes(b.get(at..)?.get(..2)?.try_into().ok()?).into())
    }
    fn be32(b: &[u8], at: usize) -> Option<usize> {
        usize::try_from(u32::from_be_bytes(b.get(at..)?.get(..4)?.try_into().ok()?)).ok()
    }
    let tables = be32(collection, 12 + 4 * face as usize)?;
    let entry = (0..be16(collection, tables + 4)?)
        .map(|i| tables + 12 + 16 * i)
        .find(|&at| collection.get(at..at + 4) == Some(b"name"))?;
    let names = collection.get(be32(collection, entry + 8)?..)?.get(..be32(collection, entry + 12)?)?;
    let (count, strings) = (be16(names, 2)?, be16(names, 4)?);
    let (records, rest) = names.get(6..)?.split_at_checked(12 * count)?;
    let be = |fields: &[u16]| -> Vec<u8> { fields.iter().flat_map(|f| f.to_be_bytes()).collect() };
    let family = be(&"Inter".encode_utf16().collect::<Vec<_>>());
    let text = u16::try_from(names.len().checked_sub(strings)?).ok()?;
    let table = [
        be(&[0, count as u16 + 1, strings as u16 + 12]).as_slice(),
        records,
        // Windows, Unicode BMP, language, family name, then the length and place of its string.
        &be(&[3, 1, LANG_INTER, 1, family.len() as u16, text]),
        rest,
        &family,
    ]
    .concat();
    let place = [collection.len(), table.len()].map(|n| (n as u32).to_be_bytes()).concat();
    collection[entry + 8..entry + 16].copy_from_slice(&place);
    // Exact, or the vector would double the 22 MB it holds.
    collection.reserve_exact(table.len());
    collection.extend(table);
    Some(())
}

#[cfg(test)]
mod tests;
