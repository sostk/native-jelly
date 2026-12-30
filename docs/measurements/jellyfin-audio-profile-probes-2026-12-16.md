# Jellyfin audio profile probes — 2026-12-16

Read-only probes of how a Jellyfin server answers the device profile and transcode targets that
the Audio output rows produce ([playback-settings.md](../playback-settings.md#audio-routes),
*Server transcode*; `devcaps::AUDIO_FORMATS`, `jf/playback.rs`).

## Method

- **Server:** Jellyfin 12.4.0.
- **Requests:** PlaybackInfo with the profile under test, then for a transcode the first 3 MB of
  the transcode stream (on HLS, the master playlist and the first segment), read with ffprobe.
  Every transcode started was stopped (`DELETE /Videos/ActiveEncodings`).
- **Nothing was played or reported**, so no user's watch state changed.

## Transcode targets

| Track | Targets | Result |
|---|---|---|
| TrueHD Atmos 7.1 | `ac3,eac3,aac` | AC-3 5.1, 640 kb/s |
| DTS-HD MA 5.1 | `ac3,eac3,aac` | AC-3 5.1, 640 kb/s |
| DTS-HD MA 5.1 | with `dts` in the targets, the video transcoded | DTS-HD MA copied as DTS |
| E-AC-3 Atmos 5.1, the video transcoded | `ac3,eac3,aac` | E-AC-3 copied (768 kb/s, Atmos kept) |
| E-AC-3 Atmos 5.1, the video transcoded | `ac3,aac` | re-encoded to AC-3 |
| TrueHD Atmos 7.1, DTS-HD MA 5.1, DTS core | `eac3,ac3,aac` | still AC-3, on the progressive profile and on HLS (TS and fMP4) |

So the targets are `ac3,eac3,aac`:
- `dts` is left out, because with it the server copied DTS-HD MA through instead of converting it;
- E-AC-3 is listed, so that an E-AC-3 track is copied when the video is re-encoded;
- AC-3 stays first, which matches the codec the app reads from the TranscodingUrl, because this
  server encodes AC-3 whatever the order.

## The app's DTS profiles

Built from the format table, with each combination of the DTS and DTS-HD rows on the server:

| Rows on the server | DTS-HD MA title | DTS core title |
|---|---|---|
| DTS only | plays directly | refused (`AudioProfileNotSupported`), converted |
| DTS-HD only | refused (`AudioProfileNotSupported`), converted | plays directly |
| Neither | plays directly | plays directly |

`DTS-HD HRA` and the DTS:X profile names follow the same rule, but the library had no such titles,
so they were not tried.
