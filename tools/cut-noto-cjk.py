#!/usr/bin/env python3
"""Cut the shipped `pkg/appfont-cjk.ttc` fallback collection from the Noto Sans CJK variable OTC.

    python3 tools/cut-noto-cjk.py path/to/NotoSansCJK-VF.ttf.ttc

**One file, five regional faces.** Han characters have five default glyph forms — Korean, Japanese,
Simplified Chinese, Traditional Chinese (Taiwan) and Traditional Chinese (Hong Kong); measured on
the pinned input, Korean and Simplified differ at 9015 codepoints, Simplified and Taiwan at 8098.
Noto CJK expresses each region as a face whose `cmap` points the same codepoint at a different
glyph, and every face shares one set of outlines. SDL2_ttf has no shaper, so `locl` cannot pick a
form; opening the right FACE does (`TTF_OpenFontIndex`, present on all 14 firmware inventories),
which is how Android's `fonts.xml` selects `NotoSansCJK-Regular.ttc` faces by language. The output
keeps that sharing: the faces differ only in `cmap` and `name`, so all five cost ~0.9 MB over one.

**Face order is this file's own, KR first** ([`FACES`]). Face 0 is what a reader that does not ask
for an index gets: `fontcov`'s coverage read, and libass's `default_font` path, which is left with
the characters no face has (subtitles reach the region's face by family name,
`player/ass/fonts.rs`). The other faces keep the upstream relative order. `text.rs`'s `CjkFace`
names the same indices; change both together.

Which face the app opens follows the language settings; `cjk_face` in `app/boot.rs` states the rule.
Korean is the default when they name none, upstream's choice for an LG submission.

This is the sibling of `tools/cut-inter.py`. Inter is the app's TYPEFACE; this is the app's
**fallback face** — the second link of `text.rs`'s chain, reached only for codepoints Inter does
not carry. `pkg/appfont.ttf` covers 2853 codepoints (Latin, Cyrillic, Greek) and **zero** Hangul,
Kana or Han, so before this face existed a Korean, Japanese or Chinese library rendered as 100%
tofu and nothing in any test tier could see it. `fontcov.rs`'s host gate is what stops that
returning; this script is what makes the gate satisfiable.

**The input is PINNED, by tag, path AND sha256** (the three constants below, asserted before
anything is read). "The current release" is not a reproducible dependency: Noto CJK re-cuts its
Han glyphs between releases, and a silent re-cut would move every ideograph's design without
moving a single line of code.

Four things are deliberately NOT done here, and each one is a difference from `cut-inter.py` that
a reader will otherwise assume is an omission:

  1. **No `opsz`.** Noto Sans CJK has one axis, `wght`. There is no optical-size choice to make.

  2. **No tabular-figure freeze.** `cut-inter.py` freezes `tnum` into cmap because the HUD clock
     measures a digit template and would otherwise breathe ~5 px. Digits never reach this face:
     U+0030..U+0039 are covered by Inter, so `text.rs`'s run splitter always resolves them to
     link 1. Freezing anything here would be freezing it for a code path that cannot execute.
     (The face's own Latin — which it does carry, in full — is dead for the same reason.)

  3. **No legacy `kern` synthesis.** Same argument, plus CJK is not kerned: Noto Sans CJK's GPOS
     carries `palt`/`vpal` proportional-alternate positioning, not Latin-style pair kerning, and
     SDL2_ttf 2.0.x reads neither (see `cut-inter.py` §3 — `FT_Get_Kerning` never reads GPOS).
     Latin runs are kerned by Inter's own `kern` table, on the Inter link.

  4. **No second weight.** The `wght` 700 instance is another ~21 MB in a package that is
     currently ~5 MB, which is not a trade this app can make for a fallback face. `text.rs` opens
     THIS face for bold runs too, without synthetic emboldening — see `text.rs::link_font` for why
     smearing a 20-stroke ideograph is worse than a weight mismatch beside it.

**What IS dropped, and why it is not "narrowing the subset".** The codepoint set is untouched —
all 44810 of them ship. What goes is four tables this renderer provably cannot read:

  * `GSUB` (163 KB) and `GPOS` (78 KB) + `GDEF` — SDL2_ttf 2.0.x does no shaping and no OpenType
    feature selection at all (the device's is 2.0.14; HarfBuzz support landed in 2.0.18). Dropping
    them also makes the desktop simulator, whose SDL2_ttf may be newer, render the same thing the
    television does instead of quietly better.
  * `vhea` + `vmtx` (261 KB) — vertical writing metrics. Nothing in this app lays out vertically.
  * `BASE` (278 B), `DSIG` (8 B) — baseline tables for a shaper we do not have, and a signature
    that is invalid the moment the font is instanced.

Name IDs 0, 7, 13 and 14 (copyright, trademark, licence, licence URL) are asserted present on the
way out: OFL 1.1 §2 requires the notice to travel with the Font Software, and `pkg/OFL.txt` alone
does not discharge it. Note the Reserved Font Name in this font's own notice is **'Source'** (Noto
CJK is built from Source Han Sans), not "Noto" — so OFL §3 imposes no rename and the family name
"Noto Sans CJK KR" (and JP, SC, TC, HK) is retained, exactly as `cut-inter.py` retains "Inter".
"""
import hashlib
import sys
from pathlib import Path

import io

from fontTools.ttLib import TTFont, TTCollection
from fontTools.ttLib.tables._c_m_a_p import CmapSubtable
from fontTools.varLib import instancer

# --- the pin. Change all four together or not at all. ------------------------------------------
UPSTREAM = "https://github.com/notofonts/noto-cjk"
RELEASE_TAG = "Sans2.004"
ASSET = "Sans/Variable/OTC/NotoSansCJK-VF.ttf.ttc"
ASSET_SHA256 = "2abbfc7ff74a086cf2c1f5be6130528791cfd2c8b83466db5a1463aa63252ca7"
ASSET_BYTES = 38089916
# The `Subset/NotoSans??-VF.ttf` files in the same release are a different thing entirely — they
# are region-subsetted and DROP the Han ideographs their region does not need, which makes them
# wrong for a general fallback. The OTC carries every face over the full 44810-codepoint set.

# (output index, upstream index, region) — upstream's face order is JP, KR, SC, TC, HK. The output
# puts KR first (see the module doc) and keeps the rest in upstream order. `text.rs::CjkFace`
# mirrors the output indices.
FACES = ((0, 1, "KR"), (1, 0, "JP"), (2, 2, "SC"), (3, 3, "TC"), (4, 4, "HK"))

WGHT = 400
DROP_TABLES = ("GSUB", "GPOS", "GDEF", "BASE", "DSIG", "vhea", "vmtx")
LICENCE_NAME_IDS = {0: "copyright", 7: "trademark", 13: "licence", 14: "licence URL"}

# What the cut MUST still cover when it is done — a coarse self-check so a bad instancer upgrade
# fails here rather than in `fontcov.rs`'s gate an hour later. (start, end, minimum count).
COVERAGE_FLOOR = (
    ("Hangul syllables", 0xAC00, 0xD7A3, 11172),
    ("Hangul jamo", 0x1100, 0x11FF, 256),
    ("Hiragana", 0x3040, 0x309F, 90),
    ("Katakana", 0x30A0, 0x30FF, 90),
    ("CJK unified", 0x4E00, 0x9FFF, 20900),
    ("CJK ext-A", 0x3400, 0x4DBF, 6500),
    ("CJK symbols", 0x3000, 0x303F, 60),
)


def check_input(path: Path) -> None:
    if path.name != Path(ASSET).name:
        raise SystemExit(
            f"expected {Path(ASSET).name} (from {UPSTREAM} @ {RELEASE_TAG}, path {ASSET}), got {path.name}")
    blob = path.read_bytes()
    if len(blob) != ASSET_BYTES:
        raise SystemExit(f"{path.name}: {len(blob)} bytes, expected {ASSET_BYTES}")
    got = hashlib.sha256(blob).hexdigest()
    if got != ASSET_SHA256:
        raise SystemExit(
            f"{path.name}: sha256 {got}\n  expected {ASSET_SHA256}\n"
            f"  This is a PINNED input. If you meant to move to a new release, update RELEASE_TAG,\n"
            f"  ASSET, ASSET_SHA256 and ASSET_BYTES together, and re-read the coverage gate in\n"
            f"  rust-modules/base/src/fontcov.rs — a re-cut moves every ideograph's design.")


def glyph_ids(face: TTFont) -> dict:
    """codepoint -> glyph ID over every Unicode subtable except format 14. Glyph NAMES are useless
    for comparing faces: the faces share one `post` table, so one name can denote different glyphs
    in different faces' cmaps once fontTools resolves them. IDs are what the cmap actually holds."""
    ids = face.getReverseGlyphMap()
    out = {}
    for table in face["cmap"].tables:
        if table.isUnicode() and table.format != 14:
            for cp, name in table.cmap.items():
                out.setdefault(cp, ids[name])
    return out


def regional_cmap(face: TTFont, order: list) -> list:
    """`face`'s Unicode subtables rebuilt against the instanced glyph order, by glyph ID. Format 14
    (variation sequences) is carried over the same way: SDL2_ttf ignores it, but dropping it would
    make the faces disagree with upstream about what the font says."""
    ids = face.getReverseGlyphMap()
    tables = []
    for st in face["cmap"].tables:
        if not st.isUnicode():
            continue
        new = CmapSubtable.newSubtable(st.format)
        new.platformID, new.platEncID, new.language = st.platformID, st.platEncID, 0
        if st.format == 14:
            new.cmap = {}
            new.uvsDict = {vs: [(cp, None if name is None else order[ids[name]]) for cp, name in seqs]
                           for vs, seqs in st.uvsDict.items()}
        else:
            new.cmap = {cp: order[ids[name]] for cp, name in st.cmap.items()}
        tables.append(new)
    return tables


def main() -> None:
    if len(sys.argv) != 2:
        raise SystemExit(__doc__.strip().splitlines()[2].strip())
    src = Path(sys.argv[1])
    check_input(src)
    out = Path(__file__).resolve().parent.parent / "pkg" / "appfont-cjk.ttc"

    # recalcTimestamp=False travels into every face and into the instancer's copy of the KR face.
    upstream = TTCollection(src, recalcTimestamp=False)
    names = [f["name"].getDebugName(1) for f in upstream.fonts]
    for _, up, region in FACES:
        if names[up] != f"Noto Sans CJK {region}":
            raise SystemExit(f"upstream face {up} is {names[up]!r}, expected Noto Sans CJK {region}")

    # The outlines, metrics and every shared table come from ONE instancing of the KR face; each
    # output face is that font with its own region's cmap and names. Instancing all five would cost
    # five times the time and memory to produce five identical copies of the shared tables.
    #
    # A full pin on the only axis: `fvar`/`gvar`/`avar`/`HVAR`/`STAT` go with it. updateFontNames
    # rewrites the family/subfamily off STAT — without it the output keeps the variable font's
    # DEFAULT instance names, which are "NotoSansCJKkr-Thin" (the axis minimum), so the shipped
    # regular face would announce itself as Thin to every tool that reads a name table.
    base = instancer.instantiateVariableFont(upstream.fonts[1], {"wght": WGHT}, inplace=False,
                                             optimize=True, updateFontNames=True)
    for tag in DROP_TABLES:
        if tag in base:
            del base[tag]
    # recalcTimestamp=False, or the cut is NOT REPRODUCIBLE: fontTools stamps `head.modified` with
    # the current time on save, so two runs of this script over the same pinned input produce two
    # different sha256s. The whole point of pinning the input is that the output can be re-derived
    # and compared; a clock in the artifact destroys that, silently.
    blob = io.BytesIO()
    base.save(blob)
    have = {r.nameID for r in base["name"].names}
    missing = [why for nid, why in LICENCE_NAME_IDS.items() if nid not in have]
    if missing:
        raise SystemExit(f"name table lost the OFL notice chain: {', '.join(missing)}")

    faces = []
    for index, up, region in FACES:
        blob.seek(0)
        face = TTFont(blob, recalcTimestamp=False)
        order = face.getGlyphOrder()
        face["cmap"].tables = regional_cmap(upstream.fonts[up], order)
        # The names are the instanced KR face's with the region swapped: the same weight,
        # licence and notice records, naming this face's region ("Noto Sans CJK SC",
        # "NotoSansCJKsc-Regular").
        for rec in face["name"].names:
            text = rec.toUnicode()
            swapped = text.replace("CJK KR", f"CJK {region}").replace("CJKkr", f"CJK{region.lower()}")
            if swapped != text:
                rec.string = swapped
        if face["name"].getDebugName(1) != f"Noto Sans CJK {region}":
            raise SystemExit(f"face {index}: family {face['name'].getDebugName(1)!r}")
        # The semantics, asserted per face: the region's own default glyph at every codepoint
        # (by glyph ID — the shared outlines make the ID the glyph), and the coverage floors.
        if glyph_ids(face) != glyph_ids(upstream.fonts[up]):
            raise SystemExit(f"face {index} ({region}): cmap differs from upstream face {up}")
        after = set(glyph_ids(face))
        for label, lo, hi, floor in COVERAGE_FLOOR:
            n = sum(1 for cp in range(lo, hi + 1) if cp in after)
            if n < floor:
                raise SystemExit(f"{region} {label}: {n} codepoints, expected at least {floor}")
        faces.append(face)
    coverage = {frozenset(glyph_ids(f)) for f in faces}
    if len(coverage) != 1:
        raise SystemExit("the regional faces cover different codepoints; fontcov reads face 0 only")

    collection = TTCollection()
    collection.fonts = faces
    out.parent.mkdir(parents=True, exist_ok=True)
    collection.save(out, shareTables=True)
    # The OUTPUT hash, printed rather than asserted: a fontTools upgrade may legitimately reorder or
    # repad tables without changing the font. What IS asserted is the semantics above and
    # `fontcov.rs`'s exact 44810 and face names.
    print(f"{out}  {out.stat().st_size:,} bytes  {len(next(iter(coverage))):,} codepoints  "
          f"{len(faces)} faces")
    print(f"  sha256   {hashlib.sha256(out.read_bytes()).hexdigest()}")
    for index, _, region in FACES:
        print(f"  face {index}   {faces[index]['name'].getDebugName(4)!r}")
    print(f"  from     {UPSTREAM} @ {RELEASE_TAG}  {ASSET}")
    print(f"  dropped  {', '.join(DROP_TABLES)}")


if __name__ == "__main__":
    main()
