//! **Dolby Vision's active area, for a picture whose black bars were cropped away.**
//!
//! Level 5 of a Dolby Vision RPU says how many rows and columns at the edges of the *current picture*
//! are not part of it (ETSI TS 103 572 V1.3.1, 4.3, `active_area_*_offset`). An encode that crops the bars
//! and keeps the RPUs of the uncropped master still names them. A television takes it at its word and
//! dims those rows of the film: two darker bands, top and bottom.
//!
//! [`ActiveArea`] sets the offsets of an axis to 0 where they are exactly what the crop took: the picture
//! is smaller than its canvas there, and picture plus offsets make the canvas ([`offsets_in`]). Real bars
//! in an uncropped picture, offsets that do not add up, and an RPU without a level 5 stay as they are,
//! and an RPU that stays as it is keeps its bytes. A picture that fills its canvas is not even parsed.
//!
//! The size is the one the stream's own SPS states after its cropping window, read at every keyframe: a
//! container may name another one, and a stream may change its size on the way.
use super::{hevc_layer_id, sei_rbsp};
use dolby_vision::rpu::{dovi_rpu::DoviRpu, extension_metadata::blocks::ExtMetadataBlock};

/// Rows or columns by which picture and offsets may miss the canvas. Encoders crop to multiples of 2, 4
/// or 8, and the offsets themselves are often one row off.
const TOLERANCE: u32 = 8;
/// After how many RPUs the log says what one costs.
const COST_AFTER: u32 = 1_000;

#[derive(Default)]
pub(super) struct ActiveArea {
    /// The picture's size where it is smaller than its canvas, else nothing is to be done.
    cropped: Option<(u32, u32)>,
    /// The parser does not know this stream's RPUs.
    unreadable: bool,
    logged: bool,
    rpus: u32,
    spent: std::time::Duration,
}

impl ActiveArea {
    /// Take the size from the last base-layer SPS among `nals`, a keyframe's parameter sets in the order
    /// the decoder gets them. Without one the size stays.
    pub(super) fn read_size<'a>(&mut self, nals: impl Iterator<Item = &'a [u8]>) {
        let sps = nals.filter(|nal| (nal[0] >> 1) & 0x3f == 33 && nal.len() > 2 && hevc_layer_id(nal) == 0).last();
        if let Some(size) = sps.and_then(|nal| sps_picture_size(&sei_rbsp(&nal[2..]))) {
            let (width, height) = canvas(size);
            self.cropped = Some(size).filter(|_| size.0 < width || size.1 < height);
        }
    }

    /// The RPU NAL unit to feed instead of `nal`, or `None` where that one is right, or cannot be read and
    /// written without a doubt. The stream plays without the parser as well, so the parser must not end it.
    /// An intact RPU that the parser refuses, such as one with a level 8 of a new length, stands for the
    /// stream's kind, and the rest of the stream is left alone; a damaged one costs only its own frame.
    pub(super) fn rewrite(&mut self, nal: &[u8]) -> Option<Vec<u8>> {
        self.cropped.filter(|_| !self.unreadable)?;
        let started = std::time::Instant::now();
        let rbsp = sei_rbsp(nal.get(2..)?);
        let rewritten = match DoviRpu::parse_rpu(&rbsp) {
            Ok(rpu) => self.rewrite_parsed(rpu),
            // The parser compares the CRC before it reads anything, but its error does not say which it was.
            Err(error) => {
                if crc_is_right(&rbsp) {
                    self.unreadable = true;
                    crate::player::log(&format!(
                        "ff: Dolby Vision active area: this stream's RPUs are not known to the parser, fed as they are: {error:#}"
                    ));
                }
                None
            }
        };
        self.spent += started.elapsed();
        self.rpus = self.rpus.saturating_add(1);
        if self.rpus == COST_AFTER {
            let each = self.spent.as_micros() / u128::from(COST_AFTER);
            crate::player::log(&format!("ff: Dolby Vision active area: {each} us for each of {COST_AFTER} RPUs"));
        }
        rewritten.map(|mut rpu| {
            rpu[..2].copy_from_slice(&nal[..2]); // the header is the packet's own, not the parser's
            rpu
        })
    }

    fn rewrite_parsed(&mut self, mut rpu: DoviRpu) -> Option<Vec<u8>> {
        self.right_offsets(&rpu)?;
        if !can_be_written(&rpu) {
            return None;
        }
        // Written back unchanged, it has to come out with the CRC it came with. Then the four offsets are
        // all that changes below.
        rpu.write_rpu().ok()?;
        self.correct(&mut rpu);
        rpu.write_hevc_unspec62_nalu().ok()
    }

    /// The offsets that hold for `rpu`, where it states others.
    fn right_offsets(&self, rpu: &DoviRpu) -> Option<Offsets> {
        let ExtMetadataBlock::Level5(area) = rpu.vdr_dm_data.as_ref()?.get_block(5)? else { return None };
        let stated = area.get_offsets();
        Some(offsets_in(self.cropped?, stated)).filter(|right| *right != stated)
    }

    /// Correct a parsed RPU.
    pub(super) fn correct(&mut self, rpu: &mut DoviRpu) {
        let Some(right) = self.right_offsets(rpu) else { return };
        let Some(ExtMetadataBlock::Level5(area)) = rpu.vdr_dm_data.as_mut().and_then(|dm| dm.get_block_mut(5)) else {
            return;
        };
        if !std::mem::replace(&mut self.logged, true) {
            let (width, height) = self.cropped.unwrap_or_default();
            let stated = area.get_offsets();
            crate::player::log(&format!(
                "ff: Dolby Vision active area corrected for {width}x{height}: left/right/top/bottom {stated:?} -> {right:?}"
            ));
        }
        area.set_offsets(right.0, right.1, right.2, right.3);
        rpu.modified = true;
    }
}

/// Whether the writer can take a parsed RPU: it panics, or asks for half a gigabyte, on two things that
/// the parser lets through (`dolby_vision` 3.5.0).
///
/// - A curve whose pieces mix polynomial and MMR mapping: the writer reads every piece as the one kind.
/// - A number of all ones, the largest `ue(v)` there is, in a field whose value nothing checks: the writer
///   adds 1 to it.
pub(super) fn can_be_written(rpu: &DoviRpu) -> bool {
    let header = [rpu.header.prev_vdr_rpu_id];
    let mapping = rpu.rpu_data_mapping.iter().flat_map(|mapping| {
        [mapping.vdr_rpu_id, mapping.num_x_partitions_minus1, mapping.num_y_partitions_minus1]
    });
    let nlq = rpu.rpu_data_mapping.iter().filter_map(|mapping| mapping.nlq.as_ref()).flat_map(|nlq| {
        [nlq.vdr_in_max_int, nlq.linear_deadzone_slope_int, nlq.linear_deadzone_threshold_int].concat()
    });
    let dm = rpu.vdr_dm_data.iter().flat_map(|dm| [dm.current_dm_metadata_id, dm.scene_refresh_flag]);
    let one_kind = rpu.rpu_data_mapping.iter().flat_map(|mapping| &mapping.curves).all(|curve| {
        curve.polynomial.is_none() || curve.mmr.is_none()
    });
    one_kind && header.into_iter().chain(mapping).chain(nlq).chain(dm).all(|value| value != u64::MAX)
}

/// Left, right, top, bottom.
type Offsets = (u16, u16, u16, u16);

/// Whether an RPU (without emulation prevention) ends in the CRC of its content: CRC-32/MPEG-2 over
/// everything between the prefix byte and the checksum, then the byte 0x80 and any zeros.
fn crc_is_right(rbsp: &[u8]) -> bool {
    let end = rbsp.iter().rposition(|b| *b != 0).filter(|end| *end > 5 && rbsp[*end] == 0x80);
    end.is_some_and(|end| crc(&rbsp[1..end - 4]).to_be_bytes() == rbsp[end - 4..end])
}

fn crc(content: &[u8]) -> u32 {
    content.iter().fold(!0, |crc, byte| {
        (0..8).fold(crc ^ u32::from(*byte) << 24, |crc, _| crc << 1 ^ if crc >> 31 == 1 { 0x04c1_1db7 } else { 0 })
    })
}

/// The frame an encode was cropped from: UHD for anything larger than 1920x1080, else that.
fn canvas((width, height): (u32, u32)) -> (u32, u32) {
    if width > 1920 || height > 1080 { (3840, 2160) } else { (1920, 1080) }
}

/// The offsets (left, right, top, bottom) that hold in a picture of `size`, for the ones its RPU states.
fn offsets_in(size: (u32, u32), (left, right, top, bottom): Offsets) -> Offsets {
    let canvas = canvas(size);
    let cropped = |picture: u32, canvas: u32, a: u16, b: u16| {
        let bars = u32::from(a) + u32::from(b);
        picture < canvas && bars > 0 && (picture + bars).abs_diff(canvas) <= TOLERANCE
    };
    let (left, right) = if cropped(size.0, canvas.0, left, right) { (0, 0) } else { (left, right) };
    let (top, bottom) = if cropped(size.1, canvas.1, top, bottom) { (0, 0) } else { (top, bottom) };
    (left, right, top, bottom)
}

/// Width and height of the picture an HEVC SPS describes (its payload behind the NAL header), after the
/// conformance cropping window (H.265 7.3.2.2.1 and 7.4.3.2.1).
fn sps_picture_size(rbsp: &[u8]) -> Option<(u32, u32)> {
    let mut b = Bits { bytes: rbsp, at: 0 };
    b.at = 4;
    let sub_layers = b.u(3)?; // minus 1
    b.at += 1 + 88 + 8; // nesting flag; general profile and level
    let mut present = 0;
    for _ in 0..sub_layers {
        present += 88 * b.u(1)? + 8 * b.u(1)?;
    }
    if sub_layers > 0 {
        present += 2 * (8 - sub_layers);
    }
    b.at += present as usize;
    b.ue()?; // the set's id
    let chroma = b.ue()?;
    if chroma == 3 {
        b.at += 1;
    }
    let (width, height) = (b.ue()?, b.ue()?);
    if b.u(1)? == 0 {
        return Some((width, height));
    }
    // The window counts in chroma samples: 4:2:0 halves both axes, 4:2:2 the width.
    let (across, down) = (if matches!(chroma, 1 | 2) { 2 } else { 1 }, if chroma == 1 { 2 } else { 1 });
    let mut cut = |unit: u32| b.ue()?.checked_add(b.ue()?)?.checked_mul(unit);
    Some((width.checked_sub(cut(across)?)?, height.checked_sub(cut(down)?)?))
}

/// Bits of an RBSP, most significant first. Every read past the end is `None`.
struct Bits<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl Bits<'_> {
    fn u(&mut self, n: u32) -> Option<u32> {
        (0..n).try_fold(0, |v, _| {
            let bit = self.bytes.get(self.at / 8)? >> (7 - self.at % 8) & 1;
            self.at += 1;
            Some(v << 1 | u32::from(bit))
        })
    }

    /// Exp-Golomb, `ue(v)`.
    fn ue(&mut self) -> Option<u32> {
        let mut zeros = 0;
        while self.u(1)? == 0 {
            zeros += 1;
            if zeros > 31 {
                return None;
            }
        }
        Some((1 << zeros) - 1 + self.u(zeros)?)
    }
}

#[cfg(test)]
#[path = "ff_dv_active_area_tests.rs"]
mod tests;
