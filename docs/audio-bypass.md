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
pause and a seek. Which speaker the receiver gives each surround was not verified.

**7.1 needs Digital Sound Output on Pass Through.** When the TV mixes the sound on eARC, a G6 drops
the four surrounds of 8-channel PCM and keeps every channel of 6-channel PCM
([the 2026-12-23 round](measurements/pcm-7.1-mixing-g6-2026-12-23.md)). WOW Orchestra and the TV's
speakers play through the TV's mix as well, so 7.1 probably loses its surrounds there too; that was
not tested channel by channel.

**The first playback after the TV wakes can lose channels.** On the same G6, while the TV mixed the
sound on eARC, 4 of 10 first playbacks of 5.1, 6.0 or 7.1 PCM had only the front left and right, with
the centre, LFE and surrounds silent to the end of the clip. The next playback was normal, and no
later one had the fault. Four first playbacks passed through were normal, too few to show that it
never happens there. The app's log shows no difference between a good and a bad start. A possible
cause, not shown, is that the soundbar misses the change from the idle stereo signal to multichannel:
it dropped the signal once at most bad starts and twice at most good ones.

## When a bitstream goes as PCM

A TrueHD, DTS or DTS-HD row set to *GStreamer* sends PCM, as *PCM via GStreamer* does, for a playback
whose bitstream cannot go out (`route::audio_output::gst_passthrough`, decided at each start):

- **The TV plays the sound itself** (`tv_speaker*`, WOW Orchestra included): its mix has no use for a
  bitstream.
- **The rate does not fit the carrier**, on an `external_arc*` output unless it was read as plain ARC.
  The 8-channel carrier of TrueHD and DTS-HD always runs at 192 kHz, which only the 48 kHz family
  matches, so 32, 44.1, 88.2 and 176.4 kHz go as PCM. A DTS row's core has a 2-channel carrier at four
  times its own rate: it goes as PCM where its rate (48 kHz for a 96 kHz track, 44.1 for 88.2) is not
  among the ticked *eARC multichannel rates*. With none ticked it goes as it is.

An output or a rate that could not be read leaves the bitstream as chosen. That the TV mixes a
receiver's sound cannot be read before a start, and the receiver's formats are not checked: a
bitstream lost there stays silent (see [What it needs](#what-it-needs-from-the-owner-and-its-limits)).
The Info card's *Audio output* names *PCM via GStreamer* for such a playback, and the event log's
`start_bufferfeed: audio route` line has both routes.

## The first buffer and the audio service

When the first buffer reaches the sink, the bypass:
1. sets the sink's sample-rate converter to the carrier's format (`PCMCVT_SET_ALLFMT` through
   `/dev/lg/audio_uimc`);
2. registers the stream with the audio service as LG's own player does: `UMI/register`,
   `tv/setQualityAttribute` with codec `truehd` or `pcm` (and immersive `atmos` for a TrueHD track
   whose profile names Atmos, without which the soundbar shows Dolby Audio), then `UMI/connect`,
   all in the `default.permission` group.

Buffers are silenced until the eARC output stops mixing. At the end of the stream the bypass calls
`UMI/disconnect` and `UMI/unregister`.

The calls go through one bus client under a name in `com.webos.avconnector.*`, kept until the
unregister. On an LG G6 the audio service aborts on a nameless caller, and drops a pipeline as soon
as the client that registered it leaves the bus.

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
  back; this app checks no receiver formats, and turns to PCM only by the output and the track's rate
  ([When a bitstream goes as PCM](#when-a-bitstream-goes-as-pcm)).
- **After a seek the app waits for Starfish's new segment.** Kodi waits for a new base time, but
  Starfish's seek can keep its base time, and waiting for a new one left the sound off.
- **No ALSA writes.** Kodi writes the eARC output type back to mixed PCM at stop; this app only reads
  it (see [The eARC output is only read](#the-earc-output-is-only-read)).

## What it needs from the owner, and its limits

- **eARC.** Full TrueHD and DTS-HD MA need eARC's bandwidth; every test ran on eARC.
- **Digital Sound Output set to Pass Through.** In Auto or PCM the TV mixes the bitstream and the
  receiver gets silence. The app cannot tell which mode is in effect: the settings service reads
  Auto whatever the mode is. The panel of the *GStreamer* option therefore asks for Pass Through.
- **A receiver that takes the format.** Where the bitstream does not [go as
  PCM](#when-a-bitstream-goes-as-pcm), it goes out whatever formats the receiver declares. On a
  receiver that cannot take the format the title plays without sound, the event log's `bypass:`
  lines say how far it got (the sink's pass-through properties, the eARC output type, the converter
  device and the audio service's answers are logged once), and the owner picks another route.
- **WOW Orchestra** mixes everything itself: a bitstream through the bypass has no sound there, so
  the row sends PCM, which plays as part of the TV's mix (see
  [When a bitstream goes as PCM](#when-a-bitstream-goes-as-pcm)).
- **Seen on an LG G6 with an LG S80TR** ([the 2026-12-16 round](measurements/audio-routes-g6-2026-12-16.md)):
  - DTS at 44.1 kHz (the 2-channel carrier at 176.4 kHz) was silent; the cause is not known.
  - Multichannel PCM at 32 kHz and at the 44.1 kHz family of rates is silent over eARC, likely the
    8-channel entries of the TV's eARC PLL table; the eARC multichannel rates default to 48, 96 and
    192 kHz for this reason.
  - Every bitstream start has 0.5–0.8 s of silence about 4 s in. The same gap occurs without the
    bypass.
