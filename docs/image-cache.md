# Image cache

## Storage and ownership

All reusable remote artwork enters `app/adapters/poster.rs` through the shared `ui::tex::Source`.
Its two demand workers read the disk tier before fetching and decode off the render thread.
`imgcache.rs` owns persistence; `ui::tex::TexCache` owns GPU residency. Screens choose the image
and size, without choosing a caching policy. Bundled icons and fonts already live
in the app package and stay outside the artwork cache.

Disk entries contain compressed image bytes and a small versioned header with fetch time and
payload length. A request is kept only when it carries its image tag, the artwork's version
(`jf::images::artwork_cache_key`): a kept image is never fetched again, and a changed picture
arrives under a new key. A SHA-256 filename identifies the server's address with its mount, the
path and the whole query except `api_key`. No request URL or token is stored as metadata. Files an
older version left, `avatar-*.img` included, are read by nothing and stay under the limits below
until evicted or erased.

The cache chooses a writable persistent directory through `paths::image_cache_candidates`,
isolated by installation flavour (or simulator instance). It caps committed storage at **128 MiB**
and **8,192 files**, with **4 MiB** maximum compressed image size. One temporary write can consume
up to another image's size. A lazy startup scan builds a byte-accounted LRU index; normal reads
and writes use that index, avoiding repeated directory scans. Reads advance recency in memory;
file modification times persist recency at most once an hour per accessed entry. Writes use a temporary file and rename, cache reads are
size-bounded, and corrupt entries are removed and fetched again. Unavailable storage is a cache
miss; a failed write cannot prevent the image from displaying.

RAM residency remains independent of library size: 64 source slots and a 44 MiB GPU texture
budget. Demand workers stop claiming requests when combined decoded and pending-upload pixels
reach 8 MiB; already active decodes can temporarily exceed this admission threshold. If the GPU evicts an image while its source slot survives, the next draw requests its
pixels again through the same disk-first path, respecting the initial placement sample and the source's
residency backoff. Sign-out advances the cache epoch and sweeps all
candidate directories; requests capture that epoch when queued, so old work cannot read, remove,
write or publish images after account erasure. Profile switching within one account retains
reusable artwork. Filesystem deletion failures remain best effort.

## Library prefetch and visible requests

The Library warms three rows ahead of its last travel direction and one row behind when its
scroll spring is at rest. It waits two unchanged target frames, visible fetch/decode work and
pending texture uploads before claiming at most one new image per frame. The lookahead contains
at most 30 cards. Its source slots protect the 32 most recently used ordinary entries, and its
own 32-entry limit lets a completed lookahead stop fetching. Active fetches and decodes are never
recycled. The existing two workers, 8 MiB decode admission threshold, 64 source slots and 44 MiB
GPU budget remain in force.

Visible requests are ordered by their most recent drawn frame, then oldest use within that frame.
Unstarted visible requests untouched for eight frames can be recycled when settled slots are
unavailable. Moving cards request art by default; unknown placement still waits for one sample.
Prefetch and drawing share the same artwork-key helper, including Jellyfin poster/still sizing.
Sign-out epochs and token generation checks apply to prefetched work as they do to visible work.

For device A/B measurements in a developer build, `nativejelly-lookahead=0` disables lookahead;
`nativejelly-cardspeed=120` also restores the earlier moving-card refusal policy. Remove both for
the default behavior. `nativejelly-lookahead` accepts a row count capped at four. These controls
and `nativejelly-phcount` are diagnostics and do not change the boot route; shipping builds do
not read them. Native Jelly TV latency, placeholder reduction and memory stability still need
measurement.

Arm `nativejelly-phcount` to count them. Its once-per-second line reports presented frames with
placeholders (`ph_frames`) and placeholder tile draws (`ph`). Compare identical traversal and cache
conditions, retain the raw logs, and inspect boundary screenshots. Do not arm `phcount` with the
poster-gate scenes, which own and reset the same counters.

## Large-grid snapshot cost

The device stack profile exposed another cost that grows with tile count: the Library used to
clone and destroy the entire `LibraryKey` catalog whenever the dispatcher saved its return state,
including ordinary scrolling frames. The registry and saved page memory now share immutable key
storage. Reconciliation detaches it only when identities or recovery positions actually change;
saved routes retain their old values, and canonical state serialization is unchanged. A 1,200-key
regression checks both reuse on scrolling frames and snapshot isolation after catalog changes.

## Frame-drop control run

A 60 FPS average does not rule out a noticeable stall. With `nativejelly-framedrop` armed, the
heartbeat now measures consecutive Swap-to-Swap intervals as well as CPU work. Intentional idle
gaps are excluded. `frame_gt16`, `frame_gt33`, `frame_gt50` and `frame_gt100` count intervals
strictly longer than 1/60, 1/30, 1/20 and 1/10 second. The fixed-memory histogram reports rounded-up
millisecond percentile bounds per heartbeat, with an overflow percentile bounded by the observed
maximum. Those are percentiles of one
window, never of the entire run. `FRAMEDROP` lines separately explain slow CPU work by phase and
upload count. The existing `dropped=` field counts undeliverable UI messages and is **not** a
frame-drop counter.

For an A/B control on the same binary, arm the diagnostic `nativejelly-imagecache-bypass`,
restart, and repeat the same traversal. This bypasses only disk reads/writes; the bounded RAM/GPU
tiers and frame budget stay the same. Remove the trigger
afterwards. Capture screenshots
outside the measured intervals. A cache hit saving network bytes does not establish a frame-pacing
improvement; compare the distributions before making that claim.