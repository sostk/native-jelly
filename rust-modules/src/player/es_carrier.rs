//! Lossless audio to a receiver: DTS-HD and TrueHD bitstreams over LG's own Dolby Digital Plus
//! pass-through route (`docs/starfish-audio-routes.md`).
//!
//! The C1 has no DTS path, but it does pass DD+ through to an eARC receiver: libpf, LG's audio
//! library (liblxa) and libkadaptor all run inside this process, and liblxa packs each E-AC-3
//! frame into an IEC 61937 burst (24576 bytes at the 192 kHz stereo carrier, 16-bit big-endian)
//! that it writes into LG's ES renderer with `ioctl(fd, 0x40285207, arg)` (word 0 = buffer,
//! word 2 = size, word 8 = 1 for the ES renderer). `src/es_swap.c` exports `ioctl` from the
//! executable, so libkadaptor's call lands there first and hands such a write to [`nj_es_swap`].
//!
//! The engine declares the title `AC3 PLUS`; the demuxer feeds one silent E-AC-3 frame per 32 ms on
//! contiguous timestamps and queues the real track for the same 32 ms: three DTS-HD frames
//! (3 x 512 samples) as IEC 61937 type IV bursts ([`Packer`]), or TrueHD as MAT bursts cut into
//! carrier chunks ([`Mat`]). [`nj_es_swap`] points each LG write at the next queued chunk, so the
//! receiver gets the bitstream while LG keeps timing, A/V sync, pause and seek exactly as for a DD+
//! title. With the HBR lease ([`set_on`]) LG runs the link at 8 channels x 192 kHz and every chunk is
//! four times larger. Tested on an LG C1 (webOS 6) with a Sony STR-DN1080.
//!
//! In bypass mode ([`set_bypass`], the owner's *GStreamer* choice on a TrueHD or DTS row, [`super::bypass`]) the same
//! packers run, but the engine declares no audio, the demuxer queues each packed chunk
//! ([`take_chunk`]) as the carrier frame's AU in place of the silent frame, and the ioctl hook stays
//! unarmed: the app's own audiosink pipeline plays the chunks ([`expand`]) at 8 channels x 192 kHz
//! with no HBR lease.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Mutex;

/// LG's DD+ burst on the 192 kHz stereo carrier: 1536 samples x 4 (rate) x 4 bytes.
pub(crate) const CHUNK: usize = 24576;
/// One DTS-HD frame's burst at the same carrier: 512 samples x 4 x 4 bytes (IEC 61937 type IV,
/// repetition period 2048, subtype 2).
const BURST: usize = 8192;
/// HBR (8 ch x 192 kHz, 4x the stereo carrier): a 32768-byte burst per DTS-HD frame (repetition
/// period 8192, subtype 4) and 98304 bytes per LG write. Needs the earc_route kernel module
/// (`vendor/earc_route`), whose hooks widen LG's eARC link to 8 channels while this process holds
/// its lease.
const HBR: usize = 4;
/// A silent 48 kHz stereo E-AC-3 frame (1536 samples, 96 kb/s), made with
/// `ffmpeg -f lavfi -i anullsrc=r=48000:cl=stereo -c:a eac3 -b:a 96k -f eac3`; every frame of
/// that encode is identical, so one frame repeats for the whole title.
pub(crate) static SILENT_EAC3: &[u8] = include_bytes!("silent-eac3.bin");

static ON: AtomicBool = AtomicBool::new(false);
/// The packed chunks go to the app's own audio sink ([`super::bypass`]) instead of LG's ES writes:
/// the demuxer takes each chunk as it is packed ([`take_chunk`]) and queues it as the carrier
/// frame's AU, and the ioctl hook stays unarmed.
static BYPASS: AtomicBool = AtomicBool::new(false);
/// What `src/es_swap.c` reads before it touches an ioctl argument at all: non-zero only while
/// [`ON`], so with the carrier off the exported `ioctl` is a plain forward of every call.
#[no_mangle]
#[allow(non_upper_case_globals)]
pub static nj_es_armed: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);
/// Bursts and writes are HBR-sized (x [`HBR`]).
static WIDE: AtomicBool = AtomicBool::new(false);
/// `/dev/earc_route`, open while HBR is on: writing "2" leases eARC to renderer index 1 (LG's main
/// decoder for this app); closing the file releases it.
static LEASE: Mutex<Option<std::fs::File>> = Mutex::new(None);
/// One queued chunk: `(offset, bytes)` segments, every other byte of the chunk is zero. Stored
/// without the zero padding (a DTS-HD MA chunk carries about 7.7 KB, a TrueHD one at 5 Mb/s about
/// 20 KB), so two minutes of read-ahead stay in the tens of MB.
type Chunk = Vec<(u32, Vec<u8>)>;
static QUEUE: Mutex<VecDeque<Chunk>> = Mutex::new(VecDeque::new());
/// The title is TrueHD (MAT bursts on HBR) rather than DTS-HD.
static TRUEHD: AtomicBool = AtomicBool::new(false);
/// The chunk LG's current write points at: kept alive until the next write replaces it.
static CURRENT: Mutex<Option<Box<[u8]>>> = Mutex::new(None);
static DROPPED: AtomicU32 = AtomicU32::new(0);
static SWAPPED: AtomicU32 = AtomicU32::new(0);
static MISSED: AtomicU32 = AtomicU32::new(0);
static OTHER: AtomicU32 = AtomicU32::new(0);
/// The renderer refused the last ES write (`-1`, buffer full); liblxa retries the same write, which
/// must carry the same chunk again rather than the next one.
static LAST_FAILED: AtomicBool = AtomicBool::new(false);
static RETRIED: AtomicU32 = AtomicU32::new(0);
/// liblxa's own words 0 (buffer) and 2 (size) of the write [`nj_es_swap`] repointed, put back by
/// [`nj_es_swap_done`] after the syscall: the swap lasts for the kernel's copy only, and liblxa
/// reads back exactly the block it passed. Writes come from one liblxa thread.
static ORIGINAL: Mutex<Option<(u32, u32)>> = Mutex::new(None);
static CORE_ONLY: AtomicU32 = AtomicU32::new(0);
/// The bypass carrier's rate and channels: 8 x 192 kHz (HBR layout), or for a DTS row's core
/// 2 channels at four times the core's rate (176.4 kHz for 44.1, 192 kHz for 48), as FFmpeg's
/// spdif muxer sends DTS.
static BYPASS_RATE: AtomicU32 = AtomicU32::new(192_000);
static BYPASS_CH: AtomicU32 = AtomicU32::new(8);

/// The DD+ route never reached LG's ES renderer in this app run (see [`silent_route`]): the
/// carrier stays off until the app restarts, and DTS/TrueHD use the PCM core and the AC-3 converter.
static UNAVAILABLE: AtomicBool = AtomicBool::new(false);

/// May this playback use the carrier at all? Only where LG's liblxa is ([`liblxa_detected`]), and
/// not after [`silent_route`] found LG's DD+ route not in pass-through this app run. Each write is
/// still checked before it is touched ([`write_fits`]).
pub(crate) fn available() -> bool {
    liblxa_detected() && !UNAVAILABLE.load(Ordering::Acquire)
}

/// Is LG's liblxa on this TV, the stack that writes the DD+ bursts this module swaps? Found by LG's
/// GStreamer sound plugin, not by version ([`liblxa_from`]), stat-only: nothing is loaded.
pub(crate) fn liblxa_detected() -> bool {
    static FOUND: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *FOUND.get_or_init(|| {
        let found = liblxa_from(
            |path| std::path::Path::new(path).exists(),
            |dir| std::fs::read_dir(dir)
                .map(|d| d.flatten().any(|e| e.file_name().to_string_lossy().starts_with("liblxa.so")))
                .unwrap_or(false),
        );
        crate::player::log(&format!("es_carrier: liblxa {}", if found { "found" } else { "not found" }));
        found
    })
}

/// The liblxa stack's sink plugin (2019-2021 LG chips).
const LXAUDIOSINK_PLUGIN: &str = "/usr/lib/gstreamer-1.0/libgstlxaudiosink.so";
/// The sink plugin of LG's audio module, on the C, G and M series OLEDs from 2022 on and some LCD
/// platforms (`docs/lg-audio-stacks.md`): it renders itself, so a `liblxa.so` such a set kept in
/// its BSP partition (overlaid onto `/usr` at boot) is not the one playing.
const LGAUDIOSINK_PLUGIN: &str = "/usr/lib/gstreamer-1.0/libgstlgaudiosink.so";

/// liblxa by what this TV has, in this order, the first answer deciding: the `lxaudiosink` plugin
/// (yes), else the `lgaudiosink` plugin (no), else a `liblxa.so*` in `/usr/lib` or `/lib` (`listed`).
/// The order is GLinnik21/plx-native#1093's (`devcaps::audio_stack_from`), read from 19 unpacked
/// firmware images, and LG's own firmware agrees (`docs/lg-audio-stacks.md`): each image carries
/// at most one LG sink plugin family, and an image that has `liblxa.so.2` keeps it in the BSP
/// partition, which LG's `mount-bsp` overlays onto `/usr` at boot (read in the C3 and C5 images).
/// A running set can therefore answer a stat of `/usr/lib/liblxa.so.2` (seen on webOS 4.10)
/// whichever stack it runs, so the plugin is the reliable sign and the library the fallback. `present` and `listed` are the filesystem: a stat,
/// and whether a directory lists a `liblxa.so*`.
fn liblxa_from(mut present: impl FnMut(&str) -> bool, mut listed: impl FnMut(&str) -> bool) -> bool {
    if present(LXAUDIOSINK_PLUGIN) {
        true
    } else if present(LGAUDIOSINK_PLUGIN) {
        false
    } else {
        listed("/usr/lib") || listed("/lib")
    }
}

/// Is this ES-renderer write the one the carrier knows: LG's DD+ burst on the 192 kHz stereo
/// carrier, 24576 bytes (LG writes that size with the HBR lease too; 98304 is only what the swap
/// makes of it)? Any other write is left as it is, so a TV whose liblxa writes differently plays
/// its own DD+ and the carrier falls back ([`silent_route`]).
///
/// The 40-byte argument layout was measured on one TV only (webOS 6). Other firmware with liblxa
/// is trusted on these checks together, not on a version list:
/// - the request code, 0x40285207, itself encodes a 40-byte argument (`src/es_swap.c`);
/// - word 8 is 1, the ES renderer;
/// - the size is 24576;
/// - the hook is armed only while a title declared as AC3 PLUS plays, so no PCM goes to the ES
///   renderer then (a 48 kHz 8-channel PCM block is also 24576 bytes);
/// - a write that fits none of this leaves the carrier silent, and [`silent_route`] falls back.
/// Word 0 is not read to check the content: with another layout it need not be a pointer.
fn write_fits(size: usize) -> bool {
    size == CHUNK
}

/// Is the carrier on for the playback being started?
pub(crate) fn on() -> bool {
    ON.load(Ordering::Acquire)
}

/// HBR is possible when the HBR support (`hbr_support`, or the companion app in `companion/hbr`)
/// has put a valid `earc_route` lease node in this app's sandbox.
pub(crate) fn hbr_available() -> bool {
    lease_node_matches().is_ok()
}

/// Pictures to wait for before deciding LG's DD+ route is not in pass-through (about 3 s at 24 fps;
/// the first ES write comes with the first audio, well before that).
const SILENT_ROUTE_FRAMES: i32 = 75;

/// Called every pump tick with the pictures shown so far: `true` once when the carrier is on, the
/// title has shown [`SILENT_ROUTE_FRAMES`] pictures, and LG has made no ES write at all. LG then
/// plays our silent E-AC-3 itself (TV speakers, or a receiver without DD+ on its eARC/ARC), so the
/// caller reloads at the same position and the carrier stays off for this app run.
pub(crate) fn silent_route(frames: i32) -> bool {
    if !ON.load(Ordering::Acquire) || BYPASS.load(Ordering::Acquire) || frames < SILENT_ROUTE_FRAMES {
        return false;
    }
    let writes = SWAPPED.load(Ordering::Relaxed) + MISSED.load(Ordering::Relaxed) + RETRIED.load(Ordering::Relaxed);
    if writes > 0 || UNAVAILABLE.swap(true, Ordering::AcqRel) {
        return false;
    }
    set_on(false);
    // The TV abilities follow: liblxa is unavailable for this app run, so a liblxa route stored
    // for any row sends its track to the server on the reload (`devcaps::playable_route`).
    nj_platform::devcaps::note_liblxa(available(), hbr_available());
    crate::player::log("es_carrier: no DD+ write the carrier knows; liblxa off for this app run");
    true
}

/// The app sandbox has its own `/dev`; root-lg adds an `earc_route` node there, but the module's
/// misc minor changes with every load, so a stale node could name another device. Only a node
/// whose number the kernel names `earc_route` (`/sys/dev/char/<major>:<minor>/uevent`, which the
/// sandbox can read) is opened.
fn lease_node_matches() -> std::io::Result<()> {
    use std::os::unix::fs::MetadataExt as _;
    let rdev = std::fs::metadata("/dev/earc_route")?.rdev();
    let (major, minor) = ((rdev >> 8) & 0xfff, (rdev & 0xff) | ((rdev >> 12) & 0xfff00));
    let uevent = std::fs::read_to_string(format!("/sys/dev/char/{major}:{minor}/uevent"))?;
    if uevent.lines().any(|l| l == "DEVNAME=earc_route") {
        Ok(())
    } else {
        Err(std::io::Error::other(format!("/dev/earc_route ({major}:{minor}) is not the earc_route device")))
    }
}

/// Start or stop swapping LG's ES writes; both clear the queue and the counters. With HBR
/// requested, takes the earc_route lease BEFORE the Load (LG configures eARC when it connects);
/// if the lease cannot be taken, stays on the 192 kHz stereo carrier. Returns whether HBR is on.
pub(crate) fn set_on(on: bool) -> bool {
    set_on_with(on, true)
}

/// [`set_on`], taking the HBR lease only when `hbr` (liblxa + HBR Plugin) and the plugin is there.
pub(crate) fn set_on_with(on: bool, hbr: bool) -> bool {
    use std::io::Write as _;
    clear();
    BYPASS_RATE.store(192_000, Ordering::Release);
    BYPASS_CH.store(8, Ordering::Release);
    for c in [&SWAPPED, &MISSED, &OTHER, &CORE_ONLY, &DROPPED, &RETRIED] {
        LAST_FAILED.store(false, Ordering::Relaxed);
        c.store(0, Ordering::Relaxed);
    }
    let mut lease = LEASE.lock().unwrap_or_else(|e| e.into_inner());
    *lease = None;
    let mut wide = false;
    if on && hbr && hbr_available() {
        match lease_node_matches().and_then(|()| std::fs::OpenOptions::new().write(true).open("/dev/earc_route")).and_then(|mut f| {
            f.write_all(b"2")?;
            Ok(f)
        }) {
            Ok(f) => {
                *lease = Some(f);
                wide = true;
                crate::player::log("es_carrier: HBR on (earc_route lease for index 1)");
            }
            Err(e) => crate::player::log(&format!("es_carrier: HBR lease failed ({e}); 192 kHz stereo carrier")),
        }
    }
    WIDE.store(wide, Ordering::Release);
    TRUEHD.store(false, Ordering::Release);
    BYPASS.store(false, Ordering::Release);
    ON.store(on, Ordering::Release);
    nj_es_armed.store(i32::from(on), Ordering::Release);
    wide
}

/// Does this playback send each DTS frame's core alone? On a 2-channel carrier, always (liblxa
/// without the HBR lease, and the bypass's carrier for a DTS row); the 8-channel one takes the
/// whole frame ([`dtshd_burst`]).
pub(crate) fn core_only() -> bool {
    ON.load(Ordering::Acquire) && !WIDE.load(Ordering::Acquire)
}

/// Pack for the audio bypass ([`super::bypass`]): TrueHD as MAT when `truehd`, DTS-HD as type IV
/// otherwise, on the 8-channel 192 kHz carrier (its sink runs the link at that rate without any
/// lease); a DTS row's core (`dts_core_rate`, the core's rate in Hz) on a 2-channel carrier at four
/// times that rate. The ioctl hook stays unarmed, since LG makes no ES write for a title without
/// audio. [`set_on`]`(false)` ends it.
pub(crate) fn set_bypass(truehd: bool, dts_core_rate: Option<u32>) {
    set_on(false);
    let two = !truehd && dts_core_rate.is_some();
    BYPASS_RATE.store(dts_core_rate.map_or(192_000, |r| r * 4), Ordering::Release);
    BYPASS_CH.store(if two { 2 } else { 8 }, Ordering::Release);
    WIDE.store(!two, Ordering::Release);
    TRUEHD.store(truehd, Ordering::Release);
    BYPASS.store(true, Ordering::Release);
    ON.store(true, Ordering::Release);
}

/// The bypass carrier's rate in Hz and channels ([`set_bypass`]).
pub(crate) fn bypass_format() -> (u32, u32) {
    (BYPASS_RATE.load(Ordering::Acquire), BYPASS_CH.load(Ordering::Acquire))
}

/// One bypass carrier chunk's bytes: three DTS frames' or 32 ms of MAT bursts, 16-bit.
pub(crate) fn bypass_chunk() -> usize {
    CHUNK * BYPASS_CH.load(Ordering::Acquire) as usize / 2
}

/// Is the playback being started packing for the audio bypass?
pub(crate) fn bypass() -> bool {
    ON.load(Ordering::Acquire) && BYPASS.load(Ordering::Acquire)
}

/// The oldest packed chunk, as the AU the demuxer queues for it in bypass mode: its non-zero
/// segments, each as offset (u32 LE), length (u32 LE) and bytes. [`expand`] rebuilds the chunk.
/// Called right after the packer answered, on the demux thread that packs, so each chunk leaves
/// with the timestamp it was packed for.
pub(crate) fn take_chunk() -> Option<Vec<u8>> {
    let chunk = QUEUE.lock().ok()?.pop_front()?;
    let mut au = Vec::with_capacity(chunk.iter().map(|(_, b)| 8 + b.len()).sum());
    for (at, part) in &chunk {
        au.extend_from_slice(&at.to_le_bytes());
        au.extend_from_slice(&(part.len() as u32).to_le_bytes());
        au.extend_from_slice(part);
    }
    Some(au)
}

/// Rebuild a [`take_chunk`] AU into `out`: one 8-channel 192 kHz carrier chunk (32 ms), zeros
/// where no burst is. `false` for an AU that is not one (a segment past the chunk or cut short).
pub(crate) fn expand(au: &[u8], out: &mut Vec<u8>) -> bool {
    out.clear();
    out.resize(bypass_chunk(), 0);
    let mut rest = au;
    while !rest.is_empty() {
        let Some((head, tail)) = rest.split_first_chunk::<8>() else { return false };
        let at = u32::from_le_bytes([head[0], head[1], head[2], head[3]]) as usize;
        let len = u32::from_le_bytes([head[4], head[5], head[6], head[7]]) as usize;
        if len > tail.len() || at + len > out.len() {
            return false;
        }
        out[at..at + len].copy_from_slice(&tail[..len]);
        rest = &tail[len..];
    }
    true
}

/// This playback's carrier carries TrueHD (only ever with HBR on).
pub(crate) fn set_truehd() {
    TRUEHD.store(true, Ordering::Release);
}

/// Does the demuxer skip the AC-3 converter and pack TrueHD for the carrier?
pub(crate) fn truehd_on() -> bool {
    ON.load(Ordering::Acquire) && TRUEHD.load(Ordering::Acquire)
}

/// Drop everything queued (a seek: the bursts belong to a position that no longer exists).
pub(crate) fn clear() {
    if let Ok(mut q) = QUEUE.lock() {
        q.clear();
    }
}

fn push(chunk: Chunk) {
    if let Ok(mut q) = QUEUE.lock() {
        // ponytail: a fixed cap instead of PTS matching. The demuxer reads 10-20 s ahead of the
        // playhead, so the cap must cover that (4096 chunks = 131 s); a drop skips audio LG has not
        // played and the receiver loses lock. Upgrade path: key chunks by the write's timestamp
        // (words 4-5, ns) and bound the queue by the demuxer's own audio lane.
        if q.len() >= 4096 {
            q.pop_front();
            DROPPED.fetch_add(1, Ordering::Relaxed);
        }
        q.push_back(chunk);
    }
}

/// Called from `src/es_swap.c` for every write to LG's ES renderer (`w` is the ioctl argument).
#[no_mangle]
pub extern "C" fn nj_es_swap(w: *mut u32) {
    if w.is_null() || !ON.load(Ordering::Acquire) {
        return;
    }
    let scale = if WIDE.load(Ordering::Acquire) { HBR } else { 1 };
    if LAST_FAILED.swap(false, Ordering::AcqRel) {
        // A retry of a refused write: send the chunk it carried, not the next one.
        if let Ok(current) = CURRENT.lock() {
            if let Some(buf) = current.as_deref() {
                // SAFETY: as below; CURRENT still owns the buffer.
                unsafe {
                    keep_original(w);
                    *w = buf.as_ptr() as usize as u32;
                    *w.add(2) = buf.len() as u32;
                }
                RETRIED.fetch_add(1, Ordering::Relaxed);
                return;
            }
        }
    }
    // SAFETY: the C side passes libkadaptor's 40-byte renderer-write argument, words 0..9.
    let size = unsafe { *w.add(2) } as usize;
    if !write_fits(size) {
        OTHER.fetch_add(1, Ordering::Relaxed);
        return;
    }
    let next = QUEUE.lock().ok().and_then(|mut q| q.pop_front());
    let Some(chunk) = next else {
        MISSED.fetch_add(1, Ordering::Relaxed);
        return;
    };
    let Ok(mut current) = CURRENT.lock() else { return };
    if current.as_ref().is_some_and(|b| b.len() != CHUNK * scale) {
        *current = None;
    }
    let buf = current.get_or_insert_with(|| vec![0u8; CHUNK * scale].into_boxed_slice());
    buf.fill(0);
    for (at, part) in &chunk {
        let at = *at as usize;
        if at + part.len() <= buf.len() {
            buf[at..at + part.len()].copy_from_slice(part);
        }
    }
    // SAFETY: 32-bit ARM, so the buffer address fits word 0; CURRENT keeps the buffer until the
    // next write, i.e. past the real ioctl that copies it (writes come from one liblxa thread).
    // On HBR the write grows 4x; LG's ES renderer takes it (measured with the shim on the C1).
    unsafe {
        keep_original(w);
        *w = buf.as_ptr() as usize as u32;
        *w.add(2) = (CHUNK * scale) as u32;
    }
    let n = SWAPPED.fetch_add(1, Ordering::Relaxed) + 1;
    if n == 1 || n % 250 == 0 {
        crate::player::log(&format!(
            "es_carrier: {n} DD+ bursts replaced (queued {}, dropped {}, missed {}, retried {}, other sizes {}, core-only frames {})",
            QUEUE.lock().map_or(0, |q| q.len()),
            DROPPED.load(Ordering::Relaxed),
            MISSED.load(Ordering::Relaxed),
            RETRIED.load(Ordering::Relaxed),
            OTHER.load(Ordering::Relaxed),
            CORE_ONLY.load(Ordering::Relaxed)
        ));
    }
}

/// Remember liblxa's words 0 and 2 before [`nj_es_swap`] overwrites them.
///
/// # Safety
/// `w` is the 40-byte renderer-write argument the C side passed.
unsafe fn keep_original(w: *mut u32) {
    let words = (*w, *w.add(2));
    if let Ok(mut o) = ORIGINAL.lock() {
        *o = Some(words);
    }
}

/// Called after the real ioctl of every ES-renderer write. A refused write (`-1`: the renderer's
/// buffer is full) is retried by liblxa with the same argument block; [`nj_es_swap`] then resends
/// the same chunk. Measured on HBR, where about 0.6 retries follow each replaced write.
#[no_mangle]
pub extern "C" fn nj_es_swap_done(w: *mut u32, ret: i32) {
    if w.is_null() {
        return;
    }
    let original = ORIGINAL.lock().ok().and_then(|mut o| o.take());
    if ON.load(Ordering::Acquire) {
        done_counts(w, ret);
    }
    if let Some((buffer, size)) = original {
        // SAFETY: the same argument block; liblxa gets back the words it wrote.
        unsafe {
            *w = buffer;
            *w.add(2) = size;
        }
    }
}

fn done_counts(w: *const u32, ret: i32) {
    static SEEN: AtomicU32 = AtomicU32::new(0);
    if ret < 0 {
        LAST_FAILED.store(true, Ordering::Release);
    }
    // SAFETY: the same 40-byte argument the C side passed to `nj_es_swap`.
    let size = unsafe { *w.add(2) } as usize;
    if size != CHUNK && size != CHUNK * HBR && SEEN.fetch_add(1, Ordering::Relaxed) < 10 {
        crate::player::log(&format!("es_carrier: unexpected ES write size {size} ret {ret}"));
    }
}

/// One DTS-HD frame as an IEC 61937 type IV burst, big-endian, as FFmpeg's spdif muxer writes it
/// with `-dtshd_rate 192000 -spdif_flags be`. The carrier's width decides what goes: on the
/// 2-channel carrier every frame's core alone (`core_len`), whether or not the whole frame would
/// fit, so the receiver never sees the stream switch between the two; on the 8-channel (`wide`) one
/// the whole frame, its core alone only for a frame too large even there. `None` when what must go
/// does not fit, or a frame there has no core to send.
fn dtshd_burst(frame: &[u8], core_len: usize, wide: bool) -> Option<Vec<u8>> {
    const START: [u8; 10] = [0x01, 0, 0, 0, 0, 0, 0, 0, 0xfe, 0xfe];
    let period = if wide { BURST * HBR } else { BURST };
    let fits = |n: usize| START.len() + 2 + n <= period - 8;
    let core = (core_len > 0 && core_len <= frame.len() && fits(core_len)).then(|| &frame[..core_len]);
    let payload = if !wide {
        core?
    } else if fits(frame.len()) {
        frame
    } else {
        CORE_ONLY.fetch_add(1, Ordering::Relaxed);
        core?
    };
    let out_bytes = START.len() + 2 + payload.len();
    let length_code = (out_bytes + 8 + 15) / 16 * 16 - 8;
    let mut out = vec![0u8; period];
    out[..4].copy_from_slice(&[0xf8, 0x72, 0x4e, 0x1f]);
    out[4..6].copy_from_slice(&(if wide { 0x0411u16 } else { 0x0211 }).to_be_bytes());
    out[6..8].copy_from_slice(&(length_code as u16).to_be_bytes());
    out[8..18].copy_from_slice(&START);
    out[18..20].copy_from_slice(&(payload.len() as u16).to_be_bytes());
    out[20..20 + payload.len()].copy_from_slice(payload);
    Some(out)
}

/// Groups DTS-HD frames three at a time into one queued chunk; the demuxer feeds a silent E-AC-3
/// frame with the first frame's timestamp whenever [`Packer::frame`] answers `Some`.
/// One carrier frame: 1536 samples at 48 kHz.
const FRAME_NS: i64 = 32_000_000;
/// A source timestamp further than this from the contiguous one restarts the carrier timeline.
const REANCHOR_NS: i64 = 100_000_000;

/// Three DTS frames' time: 32 ms at 48 kHz; on the bypass's 2-channel carrier, at the core's rate
/// (a quarter of the carrier's: 34.8 ms at 44.1 kHz).
fn packer_frame_ns() -> i64 {
    if BYPASS.load(Ordering::Acquire) && BYPASS_CH.load(Ordering::Acquire) == 2 {
        1_536_000_000_000 / i64::from((BYPASS_RATE.load(Ordering::Acquire) / 4).max(1))
    } else {
        FRAME_NS
    }
}

#[derive(Default)]
pub(crate) struct Packer {
    acc: Vec<Vec<u8>>,
    first_pts: i64,
    /// The timestamp the next carrier frame gets when the source agrees within [`REANCHOR_NS`].
    /// Contiguous carrier timestamps matter: LG schedules each 32 ms E-AC-3 frame at its PTS, and a
    /// gap between frames (container rounding, or a file whose timestamps are stretched) becomes a
    /// gap in the IEC 61937 stream, where the receiver drops the DTS-HD lock.
    next_pts: Option<i64>,
}

impl Packer {
    /// Add one 512-sample DTS-HD frame. `Err` when it cannot be packed at all.
    pub(crate) fn frame(&mut self, frame: &[u8], core_len: usize, pts: i64) -> Result<Option<i64>, ()> {
        let mut burst = dtshd_burst(frame, core_len, WIDE.load(Ordering::Acquire)).ok_or(())?;
        let used = 20 + usize::from(u16::from_be_bytes([burst[18], burst[19]]));
        burst.truncate(used);
        if self.acc.is_empty() {
            self.first_pts = pts;
        }
        self.acc.push(burst);
        if self.acc.len() < 3 {
            return Ok(None);
        }
        let period = BURST * if WIDE.load(Ordering::Acquire) { HBR } else { 1 };
        push(std::mem::take(&mut self.acc).into_iter().enumerate().map(|(i, b)| ((i * period) as u32, b)).collect());
        let pts = match self.next_pts {
            Some(next) if (self.first_pts - next).abs() <= REANCHOR_NS => next,
            _ => self.first_pts,
        };
        self.next_pts = Some(pts + packer_frame_ns());
        Ok(Some(pts))
    }

    pub(crate) fn reset(&mut self) {
        self.acc.clear();
        self.next_pts = None;
    }
}

/// A continuous IEC 61937 byte stream cut into carrier chunks (HBR size) as it is written: TrueHD's
/// 61440-byte MAT bursts last 20 ms and do not line up with the 32 ms carrier frames, and the
/// receiver only sees the concatenation (the command-line test fed exactly that and showed TrueHD).
#[derive(Default)]
struct Stream {
    chunk: Chunk,
    filled: usize,
    done: usize,
}

impl Stream {
    const SIZE: usize = CHUNK * HBR;

    fn bytes(&mut self, mut b: &[u8]) {
        while !b.is_empty() {
            let n = (Self::SIZE - self.filled).min(b.len());
            match self.chunk.last_mut() {
                Some((at, v)) if *at as usize + v.len() == self.filled => v.extend_from_slice(&b[..n]),
                _ => self.chunk.push((self.filled as u32, b[..n].to_vec())),
            }
            self.filled += n;
            b = &b[n..];
            self.roll();
        }
    }

    fn zeros(&mut self, mut n: usize) {
        while n > 0 {
            let k = (Self::SIZE - self.filled).min(n);
            self.filled += k;
            n -= k;
            self.roll();
        }
    }

    /// Bytes with long zero runs left out of the stored segments.
    fn sparse(&mut self, b: &[u8]) {
        let mut i = 0;
        while i < b.len() {
            let z = b[i..].iter().take_while(|x| **x == 0).count();
            if z >= 64 || i + z == b.len() {
                self.zeros(z);
                i += z;
                continue;
            }
            let start = i;
            i += z;
            while i < b.len() && !b[i..].iter().take(64).all(|x| *x == 0) {
                i += 1;
            }
            self.bytes(&b[start..i]);
        }
    }

    fn roll(&mut self) {
        if self.filled == Self::SIZE {
            push(std::mem::take(&mut self.chunk));
            self.filled = 0;
            self.done += 1;
        }
    }
}

const MAT_FRAME: usize = 61424;
const MAT_PKT: usize = 61440;
const MAT_START: [u8; 20] = [
    0x07, 0x9E, 0x00, 0x03, 0x84, 0x01, 0x01, 0x01, 0x80, 0x00, 0x56, 0xA5, 0x3B, 0xF4, 0x81, 0x83, 0x49, 0x80,
    0x77, 0xE0,
];
const MAT_MIDDLE: [u8; 12] = [0xC3, 0xC1, 0x42, 0x49, 0x3B, 0xFA, 0x82, 0x83, 0x49, 0x80, 0x77, 0xE0];
const MAT_END: [u8; 16] = [0xC3, 0xC2, 0xC0, 0xC4, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x97, 0x11];
const MAT_CODES: [(usize, &[u8]); 3] =
    [(0, &MAT_START), (30708, &MAT_MIDDLE), (MAT_FRAME - MAT_END.len(), &MAT_END)];

/// TrueHD access units into MAT frames and IEC 61937 type 22 bursts (big-endian, HBR), a port of
/// FFmpeg 9.0's `spdif_header_truehd`: each unit is padded to its nominal 2560-byte slot from its
/// `input_timing`, with the MAT start/middle/end codes at fixed offsets. The bursts go into a
/// [`Stream`]; [`Mat::au`] answers the carrier timestamps of the chunks it completed.
#[derive(Default)]
pub(crate) struct Mat {
    buf: Vec<u8>,
    filled: usize,
    prev_time: u16,
    prev_size: usize,
    spf: usize,
    stream: Stream,
    anchor: Option<i64>,
}

impl Mat {
    pub(crate) fn au(&mut self, pkt: &[u8], pts: i64) -> Result<Vec<i64>, ()> {
        if pkt.len() < 10 {
            return Err(());
        }
        if self.buf.is_empty() {
            self.buf = vec![0; MAT_FRAME];
        }
        if pkt[4..7] == [0xf8, 0x72, 0x6f] {
            let ratebits = match pkt[7] {
                0xba => pkt[8] >> 4,
                0xbb => pkt[9] >> 4,
                _ => return Err(()),
            };
            self.spf = 40 << (ratebits & 3);
        }
        if self.spf == 0 {
            return Err(());
        }
        let anchor = *self.anchor.get_or_insert(pts);
        let input_timing = u16::from_be_bytes([pkt[2], pkt[3]]);
        let mut padding = 0usize;
        if self.prev_size > 0 {
            let delta_bytes = usize::from(input_timing.wrapping_sub(self.prev_time)) * 2560 / self.spf;
            padding = match delta_bytes.checked_sub(self.prev_size) {
                Some(p) if p < MAT_FRAME / 2 => p,
                _ => 0,
            };
        }
        let mut total = pkt.len();
        let mut next = MAT_CODES.iter().position(|c| self.filled <= c.0).ok_or(())?;
        let mut data = pkt;
        let before = self.stream.done;
        while padding > 0 || !data.is_empty() || MAT_CODES[next].0 == self.filled {
            if MAT_CODES[next].0 == self.filled {
                let code = MAT_CODES[next].1;
                self.buf[self.filled..self.filled + code.len()].copy_from_slice(code);
                self.filled += code.len();
                let mut code_left = code.len();
                next += 1;
                if next == MAT_CODES.len() {
                    next = 0;
                    self.stream.bytes(&[0xf8, 0x72, 0x4e, 0x1f, 0x00, 0x16, 0xef, 0xf0]);
                    let frame = std::mem::take(&mut self.buf);
                    self.stream.sparse(&frame);
                    self.buf = frame;
                    self.stream.zeros(MAT_PKT - 8 - MAT_FRAME);
                    self.filled = 0;
                    code_left += MAT_PKT - MAT_FRAME;
                }
                if padding > 0 {
                    let c = padding.min(code_left);
                    padding -= c;
                    code_left -= c;
                }
                total += code_left;
            }
            if padding > 0 {
                let n = (MAT_CODES[next].0 - self.filled).min(padding);
                self.buf[self.filled..self.filled + n].fill(0);
                self.filled += n;
                padding -= n;
                if padding > 0 {
                    continue;
                }
            }
            if !data.is_empty() {
                let n = (MAT_CODES[next].0 - self.filled).min(data.len());
                self.buf[self.filled..self.filled + n].copy_from_slice(&data[..n]);
                self.filled += n;
                data = &data[n..];
            }
        }
        self.prev_size = total;
        self.prev_time = input_timing;
        Ok((before..self.stream.done).map(|k| anchor + k as i64 * FRAME_NS).collect())
    }

    pub(crate) fn reset(&mut self) {
        *self = Self::default();
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_dts_rows_core_rides_two_channels_at_four_times_its_rate() {
        let _g = globals();
        super::set_bypass(false, Some(44_100));
        assert_eq!((super::bypass_format(), super::bypass_chunk()), ((176_400, 2), super::CHUNK));
        assert_eq!(super::packer_frame_ns(), 34_829_931, "three 512-sample frames at 44.1 kHz");
        super::set_bypass(false, Some(48_000));
        assert_eq!((super::bypass_format(), super::packer_frame_ns()), ((192_000, 2), 32_000_000));
        super::set_bypass(true, None);
        assert_eq!(super::bypass_format(), (192_000, 8), "TrueHD stays on the 8-channel carrier");
        super::set_on(false);
    }

    #[test]
    fn only_the_writes_the_carrier_knows_are_touched() {
        assert!(super::write_fits(super::CHUNK), "the 192 kHz stereo DD+ burst");
        for size in [0, 6144, 12288, super::CHUNK - 4, super::CHUNK * 2, super::CHUNK * super::HBR] {
            assert!(!super::write_fits(size), "{size}: left as it is");
        }
    }

    /// The carrier is process-global state (one LG ES renderer per process); tests that touch it
    /// take this lock so cargo's parallel runner cannot interleave them.
    static GLOBALS: std::sync::Mutex<()> = std::sync::Mutex::new(());
    fn globals() -> std::sync::MutexGuard<'static, ()> {
        GLOBALS.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// liblxa is told by LG's sink plugin first, then by the library: the order, the answers and
    /// the paths asked, for each layout.
    #[test]
    fn liblxa_is_told_by_the_sink_plugin_then_by_the_library() {
        use super::{liblxa_from, LGAUDIOSINK_PLUGIN, LXAUDIOSINK_PLUGIN};
        let run = |files: &[&str], dirs: &[&str]| {
            let asked = std::cell::RefCell::new(Vec::new());
            let found = liblxa_from(
                |p| { asked.borrow_mut().push(p.to_owned()); files.contains(&p) },
                |d| { asked.borrow_mut().push(format!("{d}/liblxa.so*")); dirs.contains(&d) },
            );
            (found, asked.into_inner())
        };
        let all = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(run(&[LXAUDIOSINK_PLUGIN], &[]), (true, all(&[LXAUDIOSINK_PLUGIN])), "2019-2021 LG chips");
        assert_eq!(run(&[LXAUDIOSINK_PLUGIN, LGAUDIOSINK_PLUGIN], &["/usr/lib"]), (true, all(&[LXAUDIOSINK_PLUGIN])));
        assert_eq!(run(&[LGAUDIOSINK_PLUGIN], &["/usr/lib"]), (false, all(&[LXAUDIOSINK_PLUGIN, LGAUDIOSINK_PLUGIN])),
            "lgaudiosink firmware: a kept liblxa.so is not the stack playing");
        assert_eq!(run(&[], &["/usr/lib"]), (true, all(&[LXAUDIOSINK_PLUGIN, LGAUDIOSINK_PLUGIN, "/usr/lib/liblxa.so*"])));
        assert_eq!(run(&[], &["/lib"]), (true, all(&[LXAUDIOSINK_PLUGIN, LGAUDIOSINK_PLUGIN, "/usr/lib/liblxa.so*", "/lib/liblxa.so*"])));
        assert_eq!(run(&[], &[]), (false, all(&[LXAUDIOSINK_PLUGIN, LGAUDIOSINK_PLUGIN, "/usr/lib/liblxa.so*", "/lib/liblxa.so*"])));
    }

    #[test]
    fn burst_matches_ffmpeg_spdif_dtshd_192k_be() {
        // First burst of `ffmpeg -i dtshd.mkv -c copy -f spdif -spdif_flags be -dtshd_rate 192000`
        // on a 2568-byte DTS-HD MA frame: header, start code, size, then the frame verbatim.
        let mut frame = vec![0x5a; 2568];
        frame[..4].copy_from_slice(&[0x7f, 0xfe, 0x80, 0x01]);
        let out = super::dtshd_burst(&frame, 2568, false).unwrap();
        assert_eq!(out.len(), 8192);
        assert_eq!(
            out[..20],
            [0xf8, 0x72, 0x4e, 0x1f, 0x02, 0x11, 0x0a, 0x18, 1, 0, 0, 0, 0, 0, 0, 0, 0xfe, 0xfe, 0x0a, 0x08]
        );
        assert_eq!(out[20..20 + 2568], frame[..]);
        assert!(out[20 + 2568..].iter().all(|b| *b == 0));
        // 2560 bytes: the same length code (rounded so the low nibble is 8), size 0x0a00.
        let out = super::dtshd_burst(&frame[..2560], 2560, false).unwrap();
        assert_eq!(out[6..8], [0x0a, 0x18]);
        assert_eq!(out[18..20], [0x0a, 0x00]);
    }

    #[test]
    fn oversized_frame_sends_core_and_unfit_core_fails() {
        let _g = globals();
        let frame = vec![0u8; 9000];
        let out = super::dtshd_burst(&frame, 2000, false).unwrap();
        assert_eq!(out[18..20], 2000u16.to_be_bytes());
        assert!(super::dtshd_burst(&frame, 8180, false).is_none());
        // HBR: the whole 9000-byte frame fits a 32768-byte type IV burst, subtype 4.
        let out = super::dtshd_burst(&frame, 2000, true).unwrap();
        assert_eq!((out.len(), out[4..6].to_vec(), out[18..20].to_vec()), (32768, vec![0x04, 0x11], 9000u16.to_be_bytes().to_vec()));
    }

    /// The carrier's width decides what goes: a DTS-HD frame that would fit the 2-channel
    /// carrier's 8192-byte burst still sends its core alone there, so the stream never switches
    /// between whole frames and cores; the 8-channel carrier sends the whole frame. A frame with
    /// no core cannot go on the 2-channel carrier.
    #[test]
    fn the_two_channel_carrier_sends_every_frames_core_and_the_eight_channel_one_the_whole_frame() {
        let _g = globals();
        let frame = vec![0x5au8; 3000];
        let two = super::dtshd_burst(&frame, 1000, false).unwrap();
        assert_eq!(two[18..20], 1000u16.to_be_bytes(), "the core alone, though 3000 bytes fit");
        assert_eq!(two.len(), 8192);
        let eight = super::dtshd_burst(&frame, 1000, true).unwrap();
        assert_eq!(eight[18..20], 3000u16.to_be_bytes(), "the whole frame");
        assert!(super::dtshd_burst(&frame, 0, false).is_none(), "no core: nothing for the 2-channel carrier");
        assert_eq!(super::dtshd_burst(&frame, 0, true).unwrap()[18..20], 3000u16.to_be_bytes());
    }

    #[test]
    fn swap_rebuilds_the_padded_chunk_and_points_the_write_at_it() {
        let _g = globals();
        super::set_on(true);
        let mut p = super::Packer::default();
        let frame = vec![7u8; 300];
        for t in 0..3 {
            p.frame(&frame, frame.len(), t).unwrap();
        }
        let mut w = [0u32; 10];
        w[2] = super::CHUNK as u32;
        w[8] = 1;
        super::nj_es_swap(w.as_mut_ptr());
        // SAFETY: the test reads the buffer CURRENT keeps alive (32-bit address in word 0 on the
        // TV; on a 64-bit host the low half is not a pointer, so compare through CURRENT instead).
        let cur = super::CURRENT.lock().unwrap();
        let buf = cur.as_deref().unwrap();
        for i in 0..3 {
            let b = &buf[i * super::BURST..(i + 1) * super::BURST];
            assert_eq!(b[..4], [0xf8, 0x72, 0x4e, 0x1f]);
            assert_eq!(b[20..320], frame[..]);
            assert!(b[320..].iter().all(|x| *x == 0));
        }
        assert_eq!(super::SWAPPED.load(std::sync::atomic::Ordering::Relaxed), 1);
        drop(cur);
        super::set_on(false);
    }

    #[test]
    fn the_bypass_takes_each_packed_chunk_whole_at_the_hbr_carrier() {
        let _g = globals();
        super::set_bypass(false, None);
        assert_eq!(super::bypass_format(), (192_000, 8));
        assert!(super::bypass() && super::on() && !super::truehd_on());
        assert_eq!(super::nj_es_armed.load(std::sync::atomic::Ordering::Acquire), 0, "LG makes no ES write to swap");
        let mut p = super::Packer::default();
        let frame = vec![7u8; 300];
        for t in 0..2 {
            assert_eq!(p.frame(&frame, frame.len(), t * 10_666_667).unwrap(), None);
        }
        assert_eq!(p.frame(&frame, frame.len(), 2 * 10_666_667).unwrap(), Some(0));
        let au = super::take_chunk().expect("the chunk the packer just pushed");
        assert!(au.len() < 3 * (8 + 20 + 300 + 1), "segments only, no zero padding: {}", au.len());
        assert!(super::take_chunk().is_none(), "one chunk per carrier frame");
        let mut out = Vec::new();
        assert!(super::expand(&au, &mut out));
        assert_eq!(out.len(), super::CHUNK * super::HBR, "the 8-channel 192 kHz carrier");
        let period = super::BURST * super::HBR;
        for i in 0..3 {
            let b = &out[i * period..(i + 1) * period];
            assert_eq!(b[..6], [0xf8, 0x72, 0x4e, 0x1f, 0x04, 0x11], "type IV, subtype 4 (HBR)");
            assert_eq!(b[20..320], frame[..]);
            assert!(b[320..].iter().all(|x| *x == 0));
        }
        assert!(!super::silent_route(1000), "no ES write is expected, so none is missed");
        assert!(!super::expand(&au[..au.len() - 1], &mut out), "a cut segment is refused");
        super::set_on(false);
        assert!(!super::bypass());
    }

    #[test]
    fn liblxa_reads_back_the_argument_it_passed_after_the_write() {
        // Words 0 (buffer) and 2 (size) point at our chunk only for the syscall; liblxa may read
        // the block afterwards (to advance its ring or count bytes), so it must find its own words.
        let _g = globals();
        super::set_on(true);
        let mut p = super::Packer::default();
        for t in 0..3 {
            p.frame(&[9u8; 80], 80, t).unwrap();
        }
        let mut w = [0u32; 10];
        w[0] = 0x1234_5678;
        w[2] = super::CHUNK as u32;
        w[8] = 1;
        super::nj_es_swap(w.as_mut_ptr());
        assert_eq!(super::SWAPPED.load(std::sync::atomic::Ordering::Relaxed), 1, "the write was swapped");
        super::nj_es_swap_done(w.as_mut_ptr(), 0);
        assert_eq!((w[0], w[2]), (0x1234_5678, super::CHUNK as u32));
        // A write left alone (nothing queued) is left alone after the call too.
        super::nj_es_swap(w.as_mut_ptr());
        super::nj_es_swap_done(w.as_mut_ptr(), 0);
        assert_eq!((w[0], w[2]), (0x1234_5678, super::CHUNK as u32));
        super::set_on(false);
    }

    #[test]
    fn a_refused_write_is_retried_with_the_same_chunk() {
        let _g = globals();
        super::set_on(true);
        let mut p = super::Packer::default();
        for t in 0..6 {
            p.frame(&[t as u8; 50], 50, t).unwrap();
        }
        let mut w = [0u32; 10];
        w[2] = super::CHUNK as u32;
        w[8] = 1;
        super::nj_es_swap(w.as_mut_ptr());
        let first = super::CURRENT.lock().unwrap().as_deref().unwrap()[20];
        super::nj_es_swap_done(w.as_mut_ptr(), -1);
        // liblxa retries with the size it was given; the queue must not advance.
        super::nj_es_swap(w.as_mut_ptr());
        assert_eq!(super::CURRENT.lock().unwrap().as_deref().unwrap()[20], first);
        super::nj_es_swap_done(w.as_mut_ptr(), 0);
        w[2] = super::CHUNK as u32;
        super::nj_es_swap(w.as_mut_ptr());
        assert_ne!(super::CURRENT.lock().unwrap().as_deref().unwrap()[20], first);
        super::set_on(false);
    }

    #[test]
    fn a_route_lg_never_writes_to_turns_the_carrier_off_once() {
        let _g = globals();
        super::UNAVAILABLE.store(false, std::sync::atomic::Ordering::Relaxed);
        super::set_on(true);
        assert!(!super::silent_route(10), "too early to judge");
        assert!(super::silent_route(super::SILENT_ROUTE_FRAMES));
        assert!(!super::on() && !super::available());
        assert!(!super::silent_route(500), "fires once");
        // A route that does write is never judged silent.
        super::UNAVAILABLE.store(false, std::sync::atomic::Ordering::Relaxed);
        super::set_on(true);
        super::SWAPPED.store(1, std::sync::atomic::Ordering::Relaxed);
        assert!(!super::silent_route(500));
        super::set_on(false);
    }

    #[test]
    fn packer_emits_one_chunk_per_three_frames() {
        let _g = globals();
        super::clear();
        let mut p = super::Packer::default();
        let frame = vec![1u8; 100];
        assert_eq!(p.frame(&frame, frame.len(), 10), Ok(None));
        assert_eq!(p.frame(&frame, frame.len(), 20), Ok(None));
        assert_eq!(p.frame(&frame, frame.len(), 30), Ok(Some(10)));
        // Stretched or rounded source timestamps: the carrier stays contiguous...
        for t in [44_000_000, 55_000_000, 66_000_000] {
            p.frame(&frame, frame.len(), t).ok();
        }
        assert_eq!(p.frame(&frame, frame.len(), 0).ok(), Some(None));
        assert_eq!(p.frame(&frame, frame.len(), 0).ok(), Some(None));
        assert_eq!(p.frame(&frame, frame.len(), 0).ok(), Some(Some(32_000_010 + 32_000_000)));
        // ...until the source jumps (a seek or a discontinuity).
        for t in [900_000_000, 910_000_000] {
            p.frame(&frame, frame.len(), t).ok();
        }
        assert_eq!(p.frame(&frame, frame.len(), 920_000_000), Ok(Some(900_000_000)));
        let q = super::QUEUE.lock().unwrap();
        assert_eq!(q.back().map(|c| c.iter().map(|(_, v)| v.len()).sum::<usize>()), Some(3 * (20 + 100)));
    }

    fn render(chunk: &super::Chunk, size: usize) -> Vec<u8> {
        let mut out = vec![0u8; size];
        for (at, v) in chunk {
            out[*at as usize..*at as usize + v.len()].copy_from_slice(v);
        }
        out
    }

    /// Byte-for-byte against FFmpeg 9.0.2: `ffmpeg -i x.mkv -map 0:a -c copy -f truehd x.thd` and
    /// `ffmpeg -i x.thd -c copy -f spdif -spdif_flags be x.spdif` (root-lg dts-hd-research).
    #[test]
    #[ignore = "needs /tmp/thd-ref.thd and /tmp/thd-ref.spdif"]
    fn mat_matches_ffmpeg_spdif() {
        let _g = globals();
        let thd = std::fs::read("/tmp/thd-ref.thd").unwrap();
        let want = std::fs::read("/tmp/thd-ref.spdif").unwrap();
        super::clear();
        let mut mat = super::Mat::default();
        let (mut i, mut t) = (0, 0i64);
        while i + 4 <= thd.len() && super::QUEUE.lock().unwrap().len() < 40 {
            let n = usize::from(u16::from_be_bytes([thd[i], thd[i + 1]]) & 0xfff) * 2;
            mat.au(&thd[i..i + n], t).unwrap();
            i += n;
            t += 833_333;
        }
        let q = super::QUEUE.lock().unwrap();
        let got: Vec<u8> = q.iter().flat_map(|c| render(c, super::Stream::SIZE)).collect();
        assert_eq!(got.len(), 40 * super::Stream::SIZE);
        let first_diff = got.iter().zip(&want).position(|(a, b)| a != b);
        assert_eq!(first_diff, None, "differs from ffmpeg at byte {first_diff:?}");
    }

    #[test]
    fn mat_chunks_get_contiguous_carrier_timestamps() {
        let _g = globals();
        super::clear();
        let mut mat = super::Mat::default();
        // A major-sync unit (48 kHz: ratebits 0 -> 40 samples per unit) then minor units, each in
        // its 2560-byte slot: 98304 / 2560 = 38.4 units per carrier chunk.
        let mut major = vec![0u8; 64];
        major[4..8].copy_from_slice(&[0xf8, 0x72, 0x6f, 0xba]);
        let mut pts = Vec::new();
        // 130 units: 5 complete MAT frames (24 units each) = 307200 bytes = 3 carrier chunks.
        for k in 0..130u16 {
            let mut au = if k == 0 { major.clone() } else { vec![0x11u8; 64] };
            au[2..4].copy_from_slice(&(k * 40).to_be_bytes());
            pts.extend(mat.au(&au, 5_000 + i64::from(k) * 833_333).unwrap());
        }
        assert_eq!(pts, vec![5_000, 5_000 + 32_000_000, 5_000 + 64_000_000]);
    }
}
