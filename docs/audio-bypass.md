# The audio bypass: the *GStreamer* routes

How the app sends TrueHD, DTS and DTS-HD unchanged, and multichannel PCM, to an eARC receiver
without root, through LG's GStreamer `audiosink` in a pipeline of its own
(`player/bypass.rs`, `src/audio_bypass.c`). It is the route behind the *GStreamer* and *PCM via
GStreamer* choices of [Settings → Audio output](playback-settings.md#audio-routes). The design
follows Kodi's webOS passthrough ([xbmc/xbmc#30556](https://github.com/xbmc/xbmc/pull/30556));
[Where it differs from Kodi](#where-it-differs-from-kodi) lists the exceptions. Which TVs have what
it needs is in [lg-audio-stacks.md](lg-audio-stacks.md).

No root is needed for two reasons: a native app's Starfish pipeline already runs in the app's own
process, and the app's jail has `/dev/lg` read-write.

## Picture and sound

The title's Load declares no audio (`needAudio:false`), so Starfish plays the picture alone. The
app plays the sound through

```
appsrc ! audiosink mixer=true index=4 lipsync=true pcm-multi-ch=true
```

in the same process as Starfish's pipeline, with IEC 61937 caps for a bitstream (`codec-str=mat`
at 8 channels x 192 kHz, or 2 channels at four times the core's rate for a DTS row's core) and PCM
caps for PCM.

The executable exports `gst_pipeline_new`, so libpf's call binds there and the newest pipeline
libpf made is the Load's. The bypass runs on that pipeline's clock and base time, and times each
buffer by its feed timestamp in the running time of the segment on Starfish's video sink. Priming,
pacing, pause and seek therefore move sound and picture together.

Both pipelines answered a latency of 475 ms on an LG G6. Buffers reach Starfish's video sink about
40 ms ahead of their running time. LG's audiosink holds about 250 ms itself, and buffers reach it
about 225 ms after their running time, up to 426 ms right after a seek; both are before the
475 ms at which they are rendered. The event log's `bypass: sync:` lines carry the audio side and
both latencies. The picture was not measured against the sound in the room, because the test TV's
screen stays off.

## Packing

The demuxer packs the track as for the DD+ carrier ([starfish-audio-routes.md](starfish-audio-routes.md),
`player/es_carrier.rs`):
- TrueHD as MAT, and DTS-HD with its HD extension as IEC 61937 type IV, both on the 8-channel
  192 kHz carrier;
- a DTS row's core on a 2-channel carrier at four times the core's rate (176.4 kHz for 44.1 kHz,
  192 kHz for 48 kHz).

It queues each 32 ms chunk as an audio-lane AU, and the pump hands it to the bypass instead of
Starfish's `Feed`, with the timestamp it would have been fed with.

## PCM

*GStreamer* on the PCM row, and *PCM via GStreamer* on the others, decode the track in the app
(FFmpeg's `dca` for DTS, its lossless layers included) and send interleaved S32LE PCM in 2.0, 5.1
or 7.1 through the same audiosink, as Kodi does for PCM. The rate is the source's, or the fitted
rate after resampling by the bundled libswresample ([playback-settings.md](playback-settings.md#audio-routes),
*Fitting*). A track in another layout is padded by position; a track that names no layout takes
FFmpeg's default for its count (2.1, 4.0, 5.0, 6.1). Without libswresample, a track that needs
resampling is refused before any audio is fed, so the open recovery converts it on the server.

The sink takes PCM with `pcm-multi-ch` (LG's Netflix property), not Kodi's `pcm-bypass` (its Stadia
one). Under WOW Orchestra (the TV's speakers and an LG soundbar together), PCM through
`pcm-bypass` reached the soundbar 15–23 dB down with the centre nearly gone, while `pcm-multi-ch`
matched LG's own AC-3 channel for channel. On eARC and on the TV's speakers both played.

On an LG G6, PCM at 32 to 192 kHz played on eARC, under WOW Orchestra and on the TV's speakers, and
2.0, 5.1 and 7.1 reached the eARC output as PCM (output type `2,1,2`, `2,1,6`, `2,1,8`), also after a
pause and a seek. A per-channel tone test placed the centre and LFE; where the receiver puts the
left and right surrounds was not verified.

## The first buffer and the audio service

When the first buffer reaches the sink, the bypass:
1. sets the sink's sample-rate converter to the carrier's format (`PCMCVT_SET_ALLFMT` through
   `/dev/lg/audio_uimc`);
2. registers the stream with the audio service as LG's own player does: `UMI/register`,
   `tv/setQualityAttribute` with codec `truehd` or `pcm` (and immersive `atmos` for a TrueHD track
   whose profile names Atmos, without which the soundbar shows Dolby Audio), then `UMI/connect`,
   all in the `default.permission` group.

The pipeline then plays as soon as Starfish's does, without waiting for the eARC output to switch:
with Pass Through the connect alone switches it, while our pipeline is still paused (an LG G6).
A bitstream's buffers after the first are silenced for as long as the output mixes; the first one is
passed on as it is (on an LG G6 under WOW Orchestra the carrier stayed silent in the mix even with no
buffer silenced). At the end of the stream the bypass calls `UMI/disconnect` and `UMI/unregister`.

The calls go through one bus client under a name in `com.webos.avconnector.*`, kept until the
unregister. On an LG G6 the audio service aborts on a nameless caller, and drops a pipeline as soon
as the client that registered it leaves the bus.

## Sound that cannot be played

Sound that cannot be played is not meant to hold back the picture. The demuxer reads picture and
sound in one thread, so a chunk of sound that is never taken stops the picture once the audio queue
is full.

- While the eARC output mixes, the pipeline plays like any other and a bitstream's buffers are
  silenced.
- A chunk that the pipeline refuses, or that has no pipeline because it could not be made, is dropped
  and the event log says so once.

`ci/audio-bypass-test.c` holds `src/audio_bypass.c` to these two on the host. The bypass still waits
while libpf's pipeline or its video sink pad is not found, and behind a sink that stops draining its
queue.

## The exported hooks

The executable exports two symbols (Makefile: `--export-dynamic-symbol`; `ci/check-elf.sh` checks
both). Both forward to the library's own function, and change nothing unless a bypass the owner
chose is playing.

- **`gst_pipeline_new`**, forwarded through `RTLD_NEXT`, so libpf's call shows the app Starfish's
  pipeline.
- **`module_appsrc_push_event`**, LG's audiosink format event. Every playback's audiosink enters
  the export, whatever the route. The export is a short ARM routine, not a C forward: it saves
  r0–r3 and lr, asks C for LG's function (`nj_appsrc_event_target`, which rewrites the event first
  while a bypass is attached), restores them, and branches to LG's function with the caller's
  arguments, stack and return address. It therefore works whatever the function takes or returns.
  A C forward would have to assume a signature: LG does not document the function, its code takes
  two arguments in the 8.3.0, 9.2.2 and 10.3.1 firmware, and no other release was disassembled
  ([lg-audio-stacks.md](lg-audio-stacks.md#lgs-firmware-images)). If LG's function cannot be found,
  the export returns -1; no firmware record shows a library that calls it without one defining it.

## The format-event rewrite

While a bypass is attached, the format event is rewritten as Kodi does: the wire-order flag off,
the data rate equal to the sample rate, and the 7.1 channel mode for 8 channels. PCM events are
always rewritten, because `pcm-multi-ch` sets no wire-order flag, and without the rewrite an eARC
receiver is told 48 kHz and plays other rates silent. A bitstream event is rewritten only when it
carries the flag.

## The audio check

The routes are offered only on a TV that passes a check of its audio parts (`devcaps::readiness`),
made at most once per App run, on a thread of its own:
- at App start, only where a saved row's route needs GStreamer;
- otherwise when Settings → Audio output first opens, which shows a spinner in place of its rows
  until the check has finished; BACK leaves meanwhile.

So an owner with no *GStreamer* route who never opens that page loads nothing for it. The check
reads files first, loading nothing (`webos::audio_libraries`). Only where every one of them passes
does it ask GStreamer about factories and classes, without making an element (`nj_bypass_facts`);
that call initialises GStreamer and loads LG's `audiosink` plugin, so a TV that cannot have the
routes does neither. The parts it checks, and which TVs have them, are in
[lg-audio-stacks.md](lg-audio-stacks.md#what-each-route-needs). The log line
`audio: check: … -> GStreamer routes … (… ms)` gives each part's result, or says
`GStreamer not asked`, and how long the check took. Elsewhere the routes are greyed out, and a row
already set to one plays through the server's transcode.

Playback waits for the check only where a saved route needs GStreamer; everything else takes a
finished result or none and never blocks. The simulator, a controlled boot and the host tests work
the check out inline, with no thread.

## Pause and seek

Pause and seek follow Starfish's pipeline, because the bypass shares its clock and segment. After a
seek the bypass waits for Starfish's new segment. While the bypass plays, Starfish primes on the
video alone (`prime_decoder_ready`), so a seek cannot leave Starfish and the bypass each waiting for
the other. On an LG G6, the soundbar locked again within about 0.6 s of the picture resuming after
a pause or a seek.

## The eARC output is only read

The app writes no ALSA control: the eARC output type (`Sndout EARC Outputtype`) is only read and
logged. After a bypass the output stays in pass-through (`2,6,0,0,0` after TrueHD, `2,1,8,0,0`
after DTS) and the soundbar shows no signal until the next playback sets it. The E-AC-3 and AAC
playbacks after one played normally.

## Where it differs from Kodi

- **Finding Starfish's pipeline.** Kodi searches the memory of libpf's `CustomPipeline` object for
  its own buffer-level values and reads the element pointers around them (the inline
  `GetGStreamerElements` of webosbrew's webos-userland headers), which depends on how LG lays out
  the object. Native Jelly reads nothing inside libpf's objects: its export of `gst_pipeline_new`
  receives libpf's call. That depends instead on libpf calling the function through the dynamic
  linker, which the audio check reads on each TV.
- **`module_appsrc_push_event` is reached by a branch** that keeps the caller's registers and
  stack, not by a typed call (see [The exported hooks](#the-exported-hooks)).
- **PCM goes through `pcm-multi-ch`,** not `pcm-bypass` (see [PCM](#pcm)).
- **The route is chosen per format by the owner.** Kodi reads the receiver's format list and falls
  back; this app checks no receiver formats and has no fallback.
- **After a seek the app waits for Starfish's new segment.** Kodi waits for a new base time, but
  Starfish's seek can keep its base time, and waiting for a new one left the sound off.
- **No ALSA writes.** Kodi writes the eARC output type back to mixed PCM at stop; this app only reads
  it (see [The eARC output is only read](#the-earc-output-is-only-read)).

## What it needs from the owner, and its limits

- **eARC.** Full TrueHD and DTS-HD MA need eARC's bandwidth; every test ran on eARC.
- **Digital Sound Output set to Pass Through.** In Auto or PCM the TV mixes the bitstream and the
  receiver gets silence. The app cannot tell which mode is in effect: the settings service reads
  Auto whatever the mode is. The panel of the *GStreamer* option therefore asks for Pass Through.
- **A receiver that takes the format.** The route runs whenever the row chooses it and the TV passes
  the audio check, with no sound-output check and no fallback. On a receiver that cannot take
  the format the title plays without sound, the event log's `bypass:` lines say how far it got (the
  sink's pass-through properties, the eARC output type, the converter device and the audio
  service's answers are logged once), and the owner picks another route.
- **WOW Orchestra** mixes everything itself: a bitstream through the bypass has no sound there,
  while PCM plays as part of the TV's mix (see [PCM](#pcm)).
- **Seen on an LG G6 with an LG S80TR** ([the 2026-12-16 round](measurements/audio-routes-g6-2026-12-16.md)):
  - DTS at 44.1 kHz (the 2-channel carrier at 176.4 kHz) was silent; the cause is not known.
  - Multichannel PCM at 32 kHz and at the 44.1 kHz family of rates is silent over eARC, likely the
    8-channel entries of the TV's eARC PLL table; the eARC multichannel rates default to 48, 96 and
    192 kHz for this reason.
  - Every bitstream start has 0.5–0.8 s of silence about 4 s in. The same gap occurs without the
    bypass.
