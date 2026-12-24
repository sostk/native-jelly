# Audio routes on an LG G6 — 2026-12-16

The TV round for the Audio output routes ([playback-settings.md](../playback-settings.md#audio-routes)),
the [audio bypass](../audio-bypass.md) above all: 30 cases in 1909 s.

## Setup

- **TV:** an LG OLED65G6 (webOS 26, release 11.2.0) with an LG S80TR soundbar on eARC, screen off.
- **Media stack:** LG's own. No root components were loaded, and
  [webos-earc-passthrough](https://github.com/samuelncui/webos-earc-passthrough)'s overlay was
  disabled.
- **Build:** the debug build of `59935d8` from the fork's workflow (run
  [49760883307](https://github.com/samuelncui/native-jelly/actions/runs/49760883307)), installed
  over v0.13.0. The installed package's md5 matches the artifact.
- **Checks:** each playback was judged by the format the soundbar shows, the TV's eARC output type,
  and a microphone at a fixed soundbar volume. In the microphone column, a window is 0.5 s of sound
  above the noise floor.

The first boot logged the default routes and `DTS decoder no, LG decoders yes -> GStreamer routes
available`. audiod kept its pid through the round and wrote no crash report.

The TV's digital output mode in effect was Auto for the first two cases: the TV re-encoded both,
and the eARC output type was `2,7,0,0,1`. After the round wrote `media` = `passThrough` to the
settings service, the mode was Pass Through for every later case. The settings service read Auto
on every input throughout.

## Results

| Track | Route | Soundbar shows | Microphone |
|---|---|---|---|
| E-AC-3 5.1 | System (Dolby row) | Dolby Audio | 37 of 45 |
| TrueHD Atmos 7.1 | Convert to AC-3 (default) | Dolby Audio | 43 of 51 |
| TrueHD Atmos 7.1, pause 3 s, then seek | GStreamer | Dolby Atmos, also after the resume and after the seek | 48 of 81 |
| TrueHD Atmos 7.1 | PCM via GStreamer | PCM (eARC: 8 channels) | 43 of 51 |
| TrueHD Atmos 7.1, pause, then seek | PCM via GStreamer | PCM | 61 of 81 |
| TrueHD Atmos 7.1 | PCM via System | PCM | 44 of 51 |
| TrueHD Atmos 7.1 | Convert to E-AC-3, 2 Mb/s and 1 Mb/s | Dolby Audio | 43 of 51 each |
| DTS 5.1, 48 kHz | GStreamer (the core on the 2-channel carrier at 192 kHz) | DTS | 43 of 51 |
| DTS 5.1, 44.1 kHz | GStreamer (2-channel carrier at 176.4 kHz) | DTS | 0 of 57: silent |
| DTS 5.1 | PCM via GStreamer / PCM via System | PCM (eARC: 6 channels / the TV's mix) | 43 / 44 of 51 |
| DTS 5.1 | Convert to E-AC-3 / Convert to AC-3 | Dolby Audio | 43 of 51 each |
| DTS-HD MA 5.1 | GStreamer, DTS-HD row (type IV, 8 channels) | DTS | 32 of 51 |
| The same track without its profile | GStreamer, DTS row (core only) | DTS | 35 of 51 |
| DTS:X | GStreamer | DTS:X | 43 of 51 |
| DTS:X, pause, then seek | GStreamer | DTS:X at the start, after the resume and after the seek | 47 of 81 |
| DTS-HD MA 5.1 | PCM via GStreamer / Convert to AC-3 | PCM / Dolby Audio | 35 / 34 of 51 |
| PCM 5.1, 44.1 kHz (a tone per channel) | Convert to AC-3 (default) | Dolby Audio | 52 of 57 |
| PCM 5.1, 44.1 kHz | GStreamer (resampled to 48 kHz) | PCM (eARC: 6 channels) | 53 of 57, every channel's tone present |
| PCM 5.1, 44.1 kHz | System / Convert to E-AC-3 | PCM / Dolby Audio | 53 of 57 each |
| PCM 2.0, 192 kHz | System (sent at 48 kHz) | PCM | 43 of 51 |
| TrueHD, PCM 5.1 on the TV's speakers | PCM via System | — | 43 of 51 / 54 of 57 |

One planned case was skipped: GStreamer TrueHD after setting Digital Sound Output to Pass Through
through the settings service. The service answered success but read back Auto, so the script
skipped the case by its rule. The write took effect all the same (see Setup). The pause-and-seek
case covers the TrueHD GStreamer route.

## Expected on this TV

- *Passthrough* and *Core via Passthrough* are silent (0 of 51 each): the G6 mixes the IEC 61937
  PCM it is given.
- With the eARC multichannel rates set to 44.1 and 48 kHz, PCM 5.1 at 44.1 kHz is silent (0 of 57).
- *System* for DTS: LG's decoder family is registered with no DTS decoder, so *System* and *Core via
  System* read as unavailable from the first start. A row left at the default plays DTS through the
  server's transcode, as earlier builds did after their refused Load (`type=18 num=601`).

## Problems found

- DTS at 44.1 kHz through GStreamer was silent. In an earlier round it was silent in one run of
  three: the soundbar locked to DTS for about a second and then lost the signal while the app kept
  feeding the sink, and that run's sink timing differed from every other bitstream run. The cause is
  not confirmed.
- Multichannel PCM at 32 kHz and at the 44.1 kHz family of rates is silent on this TV and soundbar,
  hence the default eARC multichannel rates of 48, 96 and 192 kHz.
- Every bitstream start has 0.5–0.8 s of silence about 4 s in. A build without the audio routes
  has the same gap.

## liblxa detection

- `/usr/lib/gstreamer-1.0/` has `libgstlgaudiosink.so` and no `libgstlxaudiosink.so`.
- No `liblxa*` is in `/usr/lib`, `/lib` or `/mnt/bsppart/bsp/usr/lib`.

So liblxa reads as absent, and its routes are greyed out.

## Not covered

- Digital Sound Output changed in the TV's menu; only a write through the settings service was
  tried.
- Receivers other than the LG S80TR.
- The Info card was not captured on the TV. Its lines were checked against each playback's
  `audio out:` log line, and their fit by the text-fit test.

## Screenshots

Taken on the TV in English with the same build:
[Audio output](https://github.com/samuelncui/native-jelly/blob/audio-routes-screenshots/advanced-audio.jpg),
[Dolby](https://github.com/samuelncui/native-jelly/blob/audio-routes-screenshots/picker-audio-dolby.jpg),
[TrueHD](https://github.com/samuelncui/native-jelly/blob/audio-routes-screenshots/picker-audio-truehd.jpg),
[DTS](https://github.com/samuelncui/native-jelly/blob/audio-routes-screenshots/picker-audio-dts.jpg),
[DTS-HD](https://github.com/samuelncui/native-jelly/blob/audio-routes-screenshots/picker-audio-dtshd.jpg),
[PCM / FLAC / ALAC](https://github.com/samuelncui/native-jelly/blob/audio-routes-screenshots/picker-audio-lpcm.jpg),
[E-AC-3 bitrate](https://github.com/samuelncui/native-jelly/blob/audio-routes-screenshots/picker-eac3-rate.jpg),
[eARC multichannel rates](https://github.com/samuelncui/native-jelly/blob/audio-routes-screenshots/picker-earc-rates.jpg),
[HBR Plugin](https://github.com/samuelncui/native-jelly/blob/audio-routes-screenshots/picker-hbr-plugin.jpg).
