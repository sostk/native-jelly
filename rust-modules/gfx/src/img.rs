//! Rust replacement for src/img.c — image decode + GL upload, same C ABI (img.h).
//! Runs on the poster worker threads (decode) + the GL/main thread (upload).
//!
//! **What the panic guard actually covers.** The `catch_unwind` below turns a decoder *panic* — a
//! bounds or arithmetic failure inside the pure-Rust JPEG/PNG decoders on a truncated or malformed
//! file — into a NULL return, so a bad poster is a missing tile instead of a dead app, and so no
//! unwind reaches the C caller. It does **not** make decoding "never crash the app", which is what
//! this doc used to claim flatly: Rust's allocation-failure path is `handle_alloc_error`, which
//! **aborts** the process. An abort unwinds nothing, so it sails straight past every `catch_unwind`
//! in the tree — and an unbounded decode on a device whose manifest declares `requiredMemory: 160`
//! is exactly how you reach one. Bounding the allocation is therefore a separate, explicit job that
//! the guard cannot do for us; see [`decode_limits`].
use std::os::raw::{c_int, c_uchar, c_uint, c_void};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::ptr;

extern "C" {
    fn malloc(size: usize) -> *mut c_void;
    fn free(ptr: *mut c_void);
}

use nj_base::eventlog::log;

/// The decode budget, sized for THIS device. `image`'s defaults are not one: `max_image_width` and
/// `max_image_height` default to `None` — no dimension cap at all — and `max_alloc` to **512 MiB**,
/// which a 32-bit ARM TV declaring `requiredMemory: 160` in `pkg/appinfo.json` cannot honour and
/// would abort trying to (see the module doc on why the `catch_unwind` cannot save us there).
///
/// Every image the app fetches is requested at a W×H **we** choose (a Plex
/// `/photo/:/transcode?width=W&height=H&minSize=1`, a Jellyfin `maxWidth=W&maxHeight=H`):
///
/// | call site | box requested |
/// |---|---|
/// | `ui/detail.rs` hero art | 1920×1080 |
/// | `screens/home` hero backdrop | 1280×720 |
/// | `app/adapters/poster.rs` clearLogo (PNG) | 600×240 (`app::adapters::poster::LOGO_REQ_W`/`LOGO_REQ_H`) |
/// | `appkit/info_panel.rs` episode still | 480×270 |
/// | `ui/widgets.rs` catalog poster | 250×375 |
/// | Jellyfin trickplay sheet | up to 4096 per axis and 6,291,456 pixels; typically 3200×1800 |
///
/// — plus the plex.tv sign-in QR PNG, a few hundred pixels square. Ordinary artwork asks at most
/// 1920×1080, while trickplay uses its separately validated sheet layout. `minSize=1` means *cover*, not *fit*, so
/// the server scales until the box is filled and an extreme source aspect comes back longer on its
/// long edge (a 2.4:1 backdrop into a 16:9 box → ~2592×1080; a 2:3 poster into it → 1920×2880).
/// **4096 on each axis** is over twice the requested box, so no legitimate cover-scaled result can
/// trip it, while the classic decompression bomb (a PNG header declaring 64000×64000) is rejected
/// from its HEADER — before a single pixel buffer is allocated, which is the whole point of a
/// strict dimension limit over a byte budget alone. **A host may ignore the request** — the
/// public image hosts behind AIOStreams send TMDB originals, 3840×2160 backdrops among them — so
/// the box is not a ceiling on what arrives; these limits are, and [`shrink_to_box`] brings a
/// legitimate oversized picture back to its box before it is kept.
///
/// **32 MiB** is the byte budget and the tighter of the two gates (4096² would need ~50 MiB even at
/// 3 bytes/px, so a bomb that squeaks under the dimension caps still dies here). It sits against a
/// largest-legitimate decode of ~21 MiB (1920×2880 RGBA, the cover-scaled poster case) and ~6 MiB
/// for the common 1920×1080 RGB JPEG, or ~16.5 MiB for a default trickplay sheet. Note it bounds the DECODER's allocations only — the
/// `to_rgba8()` conversion, [`shrink_to_box`]'s output (never larger than its input, with two
/// output rows of working space) and the `malloc`'d copy handed back to the caller are ours and sit
/// outside it, which is a second reason to keep this well under the device's headroom, not at it.
fn decode_limits() -> image::Limits {
    // Field assignment rather than a struct literal: `Limits` is `#[non_exhaustive]`.
    let mut l = image::Limits::default();
    l.max_image_width = Some(4096);
    l.max_image_height = Some(4096);
    l.max_alloc = Some(32 * 1024 * 1024);
    // The simulator's supersampled renders request up to 4x these boxes, on a host with the memory.
    #[cfg(feature = "hostsim")]
    if nj_base::surface::render_scale() > 1 {
        l.max_image_width = Some(16384);
        l.max_image_height = Some(16384);
        l.max_alloc = Some(512 * 1024 * 1024);
    }
    l
}

/// Decode compressed bytes into an OWNED RGBA buffer under the same limits, panic guard and
/// failure lines as [`img_decode_rgba`] — for a worker that composes pixels itself (the collection
/// fan baker) rather than handing a `malloc`'d buffer across the store.
pub fn img_decode_owned(data: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    if data.is_empty() {
        return None;
    }
    let len = data.len();
    // decode inside catch_unwind so a decoder panic can't unwind into C. `ImageReader` rather than
    // the `load_from_memory` one-liner purely so the limits above can be attached — that helper
    // hard-codes `Limits::default()` internally, with no way to pass any.
    //
    // The failure now carries its REASON, which it did not have to before: with limits in force,
    // "no image came back" covers both a corrupt file and one this device refuses to decode, and
    // those want opposite responses (ignore it vs. re-open the numbers in `decode_limits`). Same
    // `img: decode-none` prefix, so anything grepping the event log for it still matches.
    let decoded = catch_unwind(AssertUnwindSafe(
        || -> Result<(u32, u32, Vec<u8>), String> {
            let mut rdr = image::ImageReader::new(std::io::Cursor::new(data))
                .with_guessed_format()
                .map_err(|e| format!("unreadable: {e}"))?;
            rdr.limits(decode_limits());
            let img = rdr.decode().map_err(|e| e.to_string())?;
            let r = img.to_rgba8();
            Ok((r.width(), r.height(), r.into_raw()))
        },
    ));
    match decoded {
        Ok(Ok(t)) => Some(t),
        Ok(Err(why)) => {
            log(&format!(
                "img: decode-none len={len} magic={} — {why}",
                magic(data)
            ));
            None
        }
        Err(_) => {
            log(&format!("img: PANIC len={len} magic={}", magic(data)));
            None
        }
    }
}

/// The first six bytes as hex, for a failure line only — never built on the success path.
fn magic(data: &[u8]) -> String {
    data.iter().take(6).map(|b| format!("{b:02x}")).collect()
}

/// Copy owned RGBA into a `malloc`'d buffer the poster store can hold and [`img_free`] releases.
/// Null on an empty input or a refused allocation; `detail` names the picture on the failure line
/// and is only called there.
///
/// The exit that is not the decoder's: the picture decoded, and it is the copy out into the
/// `malloc`'d buffer the caller owns that came back null. The SIZE is the field worth having.
/// `decode_limits` names this very allocation as one of the two that sit OUTSIDE the budget it
/// sets, and puts the largest legitimate decode at ~21 MiB (1920×2880 RGBA) — on a set whose
/// `pkg/appinfo.json` declares `requiredMemory: 160`. So the byte count answers the first question
/// a reader has: one outsized request, or a heap already full. Same `img:` prefix as the decoder's
/// two failures, so one `img:` grep finds this line and those.
pub fn img_malloc_copy(rgba: &[u8], detail: impl FnOnce() -> String) -> *mut c_uchar {
    if rgba.is_empty() {
        return ptr::null_mut();
    }
    let n = rgba.len();
    let px = unsafe { malloc(n) } as *mut c_uchar;
    if px.is_null() {
        // MARKER FIRST, and it takes no allocation: `log` borrows a `&str`, so a literal reaches
        // the file with nothing asked of the heap. The detailed line below goes through `format!`,
        // which allocates — from the same heap that just refused `n` bytes. For the common failure
        // (one outsized request against a heap with room for small ones) that is fine and the
        // second line lands. For the failure a reader most wants explained — a heap actually
        // exhausted — Rust's allocation-error handler ABORTS, so the detailed line would take the
        // process down in place of the diagnosis it was added to give. Ordered this way, the marker
        // survives either outcome, and a marker with no detail after it IS the second diagnosis.
        log("img: malloc-none");
        log(&format!("img: malloc-none {n} bytes for {}", detail()));
        return ptr::null_mut();
    }
    // SAFETY: `px` was just allocated with exactly `n` bytes and cannot overlap `rgba`.
    unsafe { ptr::copy_nonoverlapping(rgba.as_ptr(), px, n) };
    px
}

/// Encode OPAQUE RGBA as an RGB PNG, the format baked artwork is persisted in: the alpha channel
/// is dropped (a quarter of the pixels to deflate, none of them information) and
/// [`img_decode_owned`] restores it as 255. `None` if the encoder refuses.
pub fn img_encode_png(w: u32, h: u32, rgba: &[u8]) -> Option<Vec<u8>> {
    let rgb: Vec<u8> = rgba
        .chunks_exact(4)
        .flat_map(|p| [p[0], p[1], p[2]])
        .collect();
    let mut out = Vec::new();
    let enc = image::codecs::png::PngEncoder::new(&mut out);
    image::ImageEncoder::write_image(enc, &rgb, w, h, image::ExtendedColorType::Rgb8).ok()?;
    Some(out)
}

pub fn img_decode_rgba(
    buf: *const c_uchar,
    len: c_int,
    w: *mut c_int,
    h: *mut c_int,
) -> *mut c_uchar {
    if buf.is_null() || len <= 0 {
        return ptr::null_mut();
    }
    let data = unsafe { std::slice::from_raw_parts(buf, len as usize) };
    let Some((iw, ih, raw)) = img_decode_owned(data) else {
        return ptr::null_mut();
    };
    let px = img_malloc_copy(&raw, || {
        format!("{iw}x{ih} len={len} magic={}", magic(data))
    });
    if px.is_null() {
        return ptr::null_mut();
    }
    unsafe {
        if !w.is_null() {
            *w = iw as c_int;
        }
        if !h.is_null() {
            *h = ih as c_int;
        }
    }
    px
}

pub fn img_free(px: *mut c_uchar) {
    if !px.is_null() {
        unsafe { free(px as *mut c_void) }
    }
}

/// Upload decoded RGBA pixels into a fresh GL texture (gfx owns the GL bindings). Main thread.
pub fn img_upload_rgba(px: *const c_uchar, w: c_int, h: c_int) -> c_uint {
    if px.is_null() || w <= 0 || h <= 0 {
        return 0;
    }
    crate::gfx::upload_rgba(0, w, h, px)
}

fn decode_sheet(data: &[u8], max_w: u32, max_h: u32) -> Option<image::DynamicImage> {
    if data.is_empty()
        || max_w == 0
        || max_h == 0
        || max_w > 4096
        || max_h > 4096
        || u64::from(max_w) * u64::from(max_h) > 6_291_456
    {
        return None;
    }
    catch_unwind(AssertUnwindSafe(|| {
        let reader = || {
            image::ImageReader::new(std::io::Cursor::new(data))
                .with_guessed_format()
                .ok()
        };
        let (iw, ih) = reader()?.into_dimensions().ok()?;
        if iw > max_w || ih > max_h {
            return None;
        }
        let mut rdr = reader()?;
        let mut limits = decode_limits();
        limits.max_image_width = Some(max_w);
        limits.max_image_height = Some(max_h);
        rdr.limits(limits);
        rdr.decode().ok()
    }))
    .ok()
    .flatten()
}

/// Bounded opaque CPU sheet, at most 6,291,456 RGB pixels (18 MiB). Never a GPU texture.
/// Trickplay JPEGs have no alpha; keeping RGB avoids a full-sheet RGBA allocation.
pub struct RgbSheet(image::RgbImage);
impl RgbSheet {
    pub fn decode(data: &[u8], max_w: u32, max_h: u32) -> Option<Self> {
        Some(Self(decode_sheet(data, max_w, max_h)?.into_rgb8()))
    }
    pub fn crop(&self, region: (u32, u32, u32, u32)) -> Option<(u32, u32, Vec<u8>)> {
        let (x, y, w, h) = region;
        if w == 0
            || h == 0
            || x.checked_add(w)? > self.0.width()
            || y.checked_add(h)? > self.0.height()
        {
            return None;
        }
        let mut rgba = Vec::with_capacity(w as usize * h as usize * 4);
        for row in y..y + h {
            let start = ((row * self.0.width() + x) * 3) as usize;
            for rgb in self.0.as_raw()[start..start + w as usize * 3].chunks_exact(3) {
                rgba.extend_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
            }
        }
        Some((w, h, rgba))
    }
}

/// How much larger than its box-filling size an image may be and still be kept as it came: a
/// resample this close to 1:1 softens the picture for almost no memory.
const SHRINK_SLACK: f64 = 1.05;

/// The size a `w`x`h` image is kept at for a `box_w`x`box_h` request, or `None` to keep it as it
/// came. The image keeps its proportions and is scaled down until it just FILLS the box (one side
/// matches, the other overhangs; never cropped, never enlarged) — the "cover" shape a server
/// asked for a box with `minSize=1` returns, and so the shape every draw of a box is written for.
pub fn fill_size(w: u32, h: u32, box_w: u32, box_h: u32) -> Option<(u32, u32)> {
    if w == 0 || h == 0 || box_w == 0 || box_h == 0 {
        return None;
    }
    let scale = (f64::from(box_w) / f64::from(w)).max(f64::from(box_h) / f64::from(h));
    if scale * SHRINK_SLACK >= 1.0 {
        return None;
    }
    let fit = |side: u32, floor: u32| ((f64::from(side) * scale).round() as u32).clamp(floor, side);
    Some((fit(w, box_w), fit(h, box_h)))
}

/// **Decoded artwork, kept no larger than the box it was requested for** ([`fill_size`]).
///
/// Each picture is requested at the size it is drawn, and the texture pool is budgeted on that.
/// A host that ignores the request would otherwise put several times those bytes into video
/// memory. Runs on a worker thread, never on the frame thread; see [`area_average`] for why it
/// is not `image::imageops::resize`.
pub fn shrink_to_box(w: u32, h: u32, rgba: Vec<u8>, box_w: u32, box_h: u32) -> (u32, u32, Vec<u8>) {
    let Some((tw, th)) = fill_size(w, h, box_w, box_h) else {
        return (w, h, rgba);
    };
    if rgba.len() != w as usize * h as usize * 4 {
        return (w, h, rgba);
    }
    (tw, th, area_average(w, h, &rgba, tw, th))
}

/// One axis of an area-average shrink: for each output index, the source indices it covers and
/// the share of each it covers (a source pixel split between two outputs counts in both).
fn coverage(from: u32, to: u32) -> Vec<Vec<(usize, f32)>> {
    let step = f64::from(from) / f64::from(to);
    (0..to)
        .map(|o| {
            let (start, end) = (f64::from(o) * step, f64::from(o + 1) * step);
            (start.floor() as usize..(end.ceil() as usize).min(from as usize))
                .filter_map(|i| {
                    let share = end.min(i as f64 + 1.0) - start.max(i as f64);
                    (share > 1e-9).then_some((i, share as f32))
                })
                .collect()
        })
        .collect()
}

/// **Shrink `src` (`w`x`h` RGBA) to `tw`x`th` by averaging the exact area of the source each
/// output pixel covers**, colour weighted by its own coverage (alpha) so a clear neighbour's black
/// never bleeds into an edge.
///
/// Its working memory is two output ROWS, never an image: `image::imageops::resize` holds a
/// `w`x`th` float image between its passes (16 bytes a pixel — ~44 MiB for a 3840x2160 backdrop
/// shrunk to 720 rows), an allocation outside [`decode_limits`] that this device's allocator
/// would answer with an abort, not an error.
fn area_average(w: u32, h: u32, src: &[u8], tw: u32, th: u32) -> Vec<u8> {
    let (cols, rows) = (coverage(w, tw), coverage(h, th));
    let area = (f64::from(w) / f64::from(tw) * f64::from(h) / f64::from(th)) as f32;
    let width = tw as usize;
    let mut out = Vec::with_capacity(width * th as usize * 4);
    let mut line = vec![0f32; width * 4];
    let mut sum = vec![0f32; width * 4];
    for row in &rows {
        sum.fill(0.0);
        for &(y, row_share) in row {
            let src_row = &src[y * w as usize * 4..(y + 1) * w as usize * 4];
            for (x, col) in cols.iter().enumerate() {
                let mut px = [0f32; 4];
                for &(sx, share) in col {
                    let p = &src_row[sx * 4..sx * 4 + 4];
                    let a = f32::from(p[3]) * share;
                    px[0] += f32::from(p[0]) * a;
                    px[1] += f32::from(p[1]) * a;
                    px[2] += f32::from(p[2]) * a;
                    px[3] += a;
                }
                line[x * 4..x * 4 + 4].copy_from_slice(&px);
            }
            for (s, l) in sum.iter_mut().zip(&line) {
                *s += l * row_share;
            }
        }
        for p in sum.chunks_exact(4) {
            let alpha = p[3];
            let colour = |c: f32| if alpha > 0.0 { (c / alpha).round().clamp(0.0, 255.0) as u8 } else { 0 };
            out.extend_from_slice(&[
                colour(p[0]),
                colour(p[1]),
                colour(p[2]),
                (alpha / area).round().clamp(0.0, 255.0) as u8,
            ]);
        }
    }
    out
}

/// Worker-only one-off region decode with the same header and allocation limits.
pub fn img_decode_region(
    data: &[u8],
    max_w: u32,
    max_h: u32,
    region: (u32, u32, u32, u32),
) -> Option<(u32, u32, Vec<u8>)> {
    let (x, y, w, h) = region;
    let img = decode_sheet(data, max_w, max_h)?;
    if w == 0 || h == 0 || x.checked_add(w)? > img.width() || y.checked_add(h)? > img.height() {
        return None;
    }
    Some((w, h, img.crop_imm(x, y, w, h).to_rgba8().into_raw()))
}

#[cfg(test)]
mod preview_region_tests {
    use super::*;
    #[test]
    fn trickplay_decode_crops_the_correct_pixels_and_rejects_bounds() {
        let rgba: Vec<u8> = (0..16).collect();
        let png = img_encode_png(2, 2, &rgba).unwrap();
        let (_, _, tile) = img_decode_region(&png, 2, 2, (1, 1, 1, 1)).unwrap();
        assert_eq!(&tile[..3], &rgba[12..15]);
        assert!(img_decode_region(&png, 2, 2, (2, 0, 1, 1)).is_none());
        assert!(img_decode_region(&png, 1, 1, (0, 0, 1, 1)).is_none());
        assert!(img_decode_region(&png, 4096, 4096, (0, 0, 1, 1)).is_none());
        assert!(img_decode_region(b"broken", 2, 2, (0, 0, 1, 1)).is_none());
        let sheet = RgbSheet::decode(&png, 2, 2).unwrap();
        assert_eq!(sheet.0.as_raw().len(), 2 * 2 * 3);
        assert_eq!(&sheet.crop((1, 1, 1, 1)).unwrap().2[..3], &rgba[12..15]);
        assert!(sheet.crop((u32::MAX, 0, 1, 1)).is_none());
        assert!(sheet.crop((0, 0, 0, 1)).is_none());
        assert!(sheet.crop((1, 1, 2, 1)).is_none());
        assert!(RgbSheet::decode(&png, 1, 1).is_none());
        assert!(RgbSheet::decode(&png, 4096, 4096).is_none());
        assert!(RgbSheet::decode(b"broken", 2, 2).is_none());
    }
}

#[cfg(test)]
mod shrink_tests {
    use super::*;

    fn solid(w: u32, h: u32, rgba: [u8; 4]) -> Vec<u8> {
        rgba.repeat((w * h) as usize)
    }

    /// AIOStreams' public image hosts ignore the requested size: a poster asked for at 250x375
    /// arrives at 300x450 and used to go to video memory at that size, 1.44x its budget.
    #[test]
    fn a_larger_poster_shrinks_to_its_requested_box() {
        let (w, h, px) = shrink_to_box(300, 450, solid(300, 450, [9, 9, 9, 255]), 250, 375);
        assert_eq!((w, h), (250, 375));
        assert_eq!(px.len(), 250 * 375 * 4);
    }

    /// The box is FILLED, never cropped: a side the box does not bind keeps its overhang, the way
    /// a Plex transcode with `minSize=1` returned it, so draws that crop for themselves still can.
    #[test]
    fn an_image_of_another_shape_fills_the_box_and_keeps_its_overhang() {
        assert_eq!(fill_size(1920, 800, 1280, 720), Some((1728, 720)), "2.4:1 backdrop");
        assert_eq!(fill_size(1920, 1080, 1280, 720), Some((1280, 720)), "16:9 backdrop");
        assert_eq!(fill_size(1000, 1426, 250, 375), Some((263, 375)), "a taller-than-2:3 poster");
        assert_eq!(fill_size(600, 600, 600, 240), None, "a square logo already fills 600x240");
        assert_eq!(fill_size(1200, 1200, 600, 240), Some((600, 600)), "and keeps its square shape");
    }

    #[test]
    fn nothing_is_enlarged_and_a_near_miss_is_left_alone() {
        assert_eq!(fill_size(200, 300, 250, 375), None, "smaller than the box");
        assert_eq!(fill_size(250, 375, 250, 375), None, "exactly the box");
        assert_eq!(fill_size(260, 390, 250, 375), None, "4% over: not worth the softening");
        assert_eq!(fill_size(265, 398, 250, 375), Some((250, 375)), "6% over: shrunk");
        assert_eq!(fill_size(0, 10, 250, 375), None);
        assert_eq!(fill_size(300, 450, 0, 375), None, "no box, no shrink");
        let (w, h, px) = shrink_to_box(200, 300, solid(200, 300, [1, 2, 3, 4]), 250, 375);
        assert_eq!((w, h, px.len()), (200, 300, 200 * 300 * 4), "kept as it came");
    }

    /// A clearLogo is a transparent PNG: its clear surround must stay clear after the shrink.
    #[test]
    fn transparency_survives_the_shrink() {
        let (w, h, px) = shrink_to_box(1200, 480, solid(1200, 480, [255, 255, 255, 0]), 600, 240);
        assert_eq!((w, h), (600, 240));
        assert!(px.chunks_exact(4).all(|p| p[3] == 0), "every pixel stays fully transparent");
    }

    /// A logo's clear surround is transparent BLACK. Averaged as plain colour it bleeds into the
    /// edge, so a red mark comes out with a dark rim; weighted by coverage it stays red and only
    /// its coverage falls.
    #[test]
    fn a_transparent_neighbour_does_not_darken_an_edge() {
        let mut px = Vec::new();
        for _ in 0..4 {
            px.extend_from_slice(&[255, 0, 0, 255, 255, 0, 0, 255, 0, 0, 0, 0, 0, 0, 0, 0]);
        }
        // 4x4 → 2x2 is not a shrink worth making at a 600x240 box, so ask for a 1x2 box: each
        // output pixel then covers one opaque red pair and one transparent pair.
        let (w, h, out) = shrink_to_box(4, 4, px, 1, 2);
        assert_eq!((w, h), (2, 2));
        let left = &out[..4];
        let right = &out[4..8];
        assert_eq!(left, &[255, 0, 0, 255], "fully covered by red");
        assert_eq!(right, &[0, 0, 0, 0], "fully covered by clear");
        let (w, h, out) = shrink_to_box(4, 4, solid_halves(), 1, 1);
        assert_eq!((w, h), (1, 1));
        assert_eq!(out[0], 255, "the colour stays red, not {}", out[0]);
        assert!((126..=129).contains(&out[3]), "half covered: alpha {}", out[3]);
    }

    /// Four columns, the left two opaque red and the right two clear.
    fn solid_halves() -> Vec<u8> {
        let mut px = Vec::new();
        for _ in 0..4 {
            px.extend_from_slice(&[255, 0, 0, 255, 255, 0, 0, 255, 0, 0, 0, 0, 0, 0, 0, 0]);
        }
        px
    }

    /// A shrink averages exactly the source area each output pixel covers, including a share
    /// of a pixel split between two outputs (3 → 2 splits the middle one).
    #[test]
    fn each_output_pixel_averages_the_area_it_covers() {
        let gray = |v: u8| [v, v, v, 255];
        let row: Vec<u8> = [0u8, 90, 180].iter().flat_map(|&v| gray(v)).collect();
        let px = row.repeat(3);
        let (w, h, out) = shrink_to_box(3, 3, px, 2, 2);
        assert_eq!((w, h), (2, 2));
        assert_eq!(out[0], 30, "(0 + 0.5*90) / 1.5");
        assert_eq!(out[4], 150, "(0.5*90 + 180) / 1.5");
    }

    #[test]
    fn a_buffer_that_does_not_match_its_size_is_passed_back_untouched() {
        let (w, h, px) = shrink_to_box(300, 450, vec![0; 16], 250, 375);
        assert_eq!((w, h, px.len()), (300, 450, 16));
    }
}
