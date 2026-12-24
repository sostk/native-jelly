# Bitstream routes through Starfish: the liblxa routes and the PCM core

How the app sends DTS and TrueHD to a receiver while Starfish keeps playing the sound, unlike the
[audio bypass](audio-bypass.md): the liblxa routes, for LG TVs from 2019 to 2021, and the PCM core.
These routes are behind the *liblxa + HBR
Plugin*, *liblxa*, *Core via liblxa*, *Passthrough* and *Core via Passthrough* choices of
[Settings → Audio output](playback-settings.md#audio-routes). Which TVs run liblxa is in
[lg-audio-stacks.md](lg-audio-stacks.md).

| Route | Carries | Needs |
|---|---|---|
| DD+ carrier with HBR (*liblxa + HBR Plugin*) | DTS-HD MA and DTS:X at full rate, TrueHD and Atmos (MAT) | liblxa, and `/dev/earc_route` from the HBR Plugin on a rooted TV |
| DD+ carrier, 192 kHz stereo (*liblxa*, *Core via liblxa*) | the DTS core | liblxa, and a receiver LG passes Dolby Digital Plus through to ([below](#when-the-dd-carrier-is-used)) |
| PCM core (*Passthrough*, *Core via Passthrough*) | the DTS core | a TV that sends the PCM it is given to the receiver unchanged |

## The DD+ carrier

`player/es_carrier.rs`, with the `ioctl` hook in `src/es_swap.c`.

LG's own audio library (liblxa, with libkadaptor and libpf) runs inside this process. For a Dolby
Digital Plus title it packs each E-AC-3 frame into an IEC 61937 burst (24576 bytes on the 192 kHz
stereo carrier) and writes it into LG's ES renderer with `ioctl(fd, 0x40285207, arg)`, word 8 = 1.
LG's eARC pass-through sends it on untouched.

The app declares a DTS or TrueHD title as `AC3 PLUS` and feeds a silent 384-byte E-AC-3 frame every
32 ms on contiguous timestamps. It packs the real track into IEC 61937 bursts:
- DTS as type IV, three 512-sample frames per carrier frame. On the 8-channel HBR carrier the whole
  frame is sent; on the 2-channel carrier, every frame's core alone. The carrier's width decides, so
  a receiver never sees the stream switch between the two.
- TrueHD as MAT (type 22), a port of FFmpeg 9.0's `spdif` muxer, matched byte for byte in a test.

LG keeps timing, A/V sync, pause and seek exactly as for a DD+ title. A write the renderer refuses
(`-1`, buffer full) is retried by liblxa with the same chunk.

### The ES-renderer hook

`src/es_swap.c` exports `ioctl` from the executable, so libkadaptor's call lands there first. Only
while a playback has armed the carrier (`nj_es_armed`) does it read the argument: each ES write is
pointed at the next queued chunk, and the argument's buffer and size words are put back after the
syscall, so liblxa reads back the block it passed. With the carrier off, the hook forwards every
call untouched.

The 40-byte argument layout was measured on webOS 6 (an LG C1) and webOS 5 (an LG CX,
[#65](https://github.com/sostk/native-jelly/pull/65)), not on webOS 4.5. Another TV with liblxa is
trusted on these checks together, not on a version list (`es_carrier::write_fits`):
- the request code encodes a 40-byte argument;
- word 8 is 1 (the ES renderer);
- the write is 24576 bytes;
- the hook is armed only while a title declared `AC3 PLUS` plays, when no PCM reaches the ES
  renderer (a 48 kHz 8-channel PCM block is also 24576 bytes).

Word 0 is not read to check the content: with another layout it need not be a pointer. A write that
does not fit is left as it is, and LG plays the silent carrier.

The app counts these writes for the event log only (`es_carrier: ended after … DD+ bursts replaced`).
They say nothing about whether the receiver got the sound, so they never choose a route: the next
section does, before the playback.

### When the DD+ carrier is used

Each start asks what LG would do with a Dolby Digital Plus title on the output read now
(`route::audio_output::liblxa`). Nothing is remembered from an earlier playback, so a receiver plugged
back in is used by the next one. The carrier is used when all of these hold:
- the output is an ARC receiver (`external_arc*`), not optical, headphones or the TV's speakers;
- the receiver declares Dolby Digital Plus at 48 kHz (`DD+` in the TV's `getARCState`);
- for *liblxa + HBR Plugin*, the link is eARC.

Otherwise the two DTS rows play as *Passthrough* (the PCM core below) and TrueHD as *Convert to AC-3*.
The owner's choice stays as it is. A fact that could not be read does not count against the carrier.

What the app cannot read is whether the TV really passes the sound through. The TV's Digital Sound
Output must be on Pass Through: where LG mixes or re-encodes instead, it plays the silent carrier
itself, and the title has no sound.

### Finding liblxa

liblxa is found by LG's GStreamer sink plugin, by `stat` only, nothing loaded
(`es_carrier::liblxa_from`), in this order, the first answer deciding:
1. `/usr/lib/gstreamer-1.0/libgstlxaudiosink.so`: yes;
2. `/usr/lib/gstreamer-1.0/libgstlgaudiosink.so`: no;
3. a `liblxa.so*` in `/usr/lib` or `/lib`: yes.

The order is PlxNative's ([GLinnik21/plx-native#1093](https://github.com/GLinnik21/plx-native/pull/1093)).
Each firmware image carries at most one LG sink plugin family. An lgaudiosink firmware can keep
a `liblxa.so` in its BSP partition, which appears under `/usr/lib` at run time but is not the stack
playing, so the plugin is the sign and the library only the fallback. The evidence is in [lg-audio-stacks.md](lg-audio-stacks.md).

## HBR and the HBR Plugin

HBR (8 channels at 192 kHz, four times the stereo carrier) is what TrueHD and full-rate DTS-HD
need. LG never opens it for an app. On rooted TVs, the `earc_route` kernel module of
[dts_restore_plus](https://github.com/josippapez/dts_restore_plus) can: while a process holds its
lease, it makes LG configure the eARC link as 8 channels at 192 kHz.

Native Jelly does not ship the module, and uses only a lease node that something has put in its
sandbox. DTS Enabler 2.86.9 and later ship the module with these hooks (off until
`es_out`/`es_ch`/`es_rate` are set) but no app opt-in, so the node is put there by this
repository's installer (`companion/hbr/nativejelly-hbr.sh`), run as root through Homebrew Channel's
`exec`, either:
- by the companion app in `companion/hbr/` (Native Jelly HBR), or
- by Native Jelly itself, on explicit request (`player/hbr_support.rs`). Where liblxa is found, the
  Audio output page shows the *HBR Plugin* row. Its *Install* is greyed out where Homebrew
  Channel's `getConfiguration`, asked once at App start, reports that the TV is not rooted; with no
  answer it can be tried, and fails with the reason if there is no root. It asks for a confirmation. It downloads the module
  and loader from this repository at a pinned commit, refuses them unless their SHA-256 values match
  the ones compiled in, and runs the installer, which checks its root-owned copies against the same
  values before loading anything.

The installer runs `boot` before it writes the boot hook. When the loader refuses (its kernel
check, for a kernel the module was not built for: it is built for webOS 6, 4.4.84), the installer
removes what it copied and reports the loader's reason, so nothing is left on the TV
(`ci/test_hbr_installer.py`). Otherwise it installs the module, its boot hook and the node
(`/dev/earc_route`). The node is opened only when `/sys/dev/char/<major>:<minor>/uevent` names
`earc_route`, because its number changes per load.

During a playback on *liblxa + HBR Plugin* the app writes `2` to the node, writes four times larger
bursts, and closes the node when playback ends. TrueHD on this route away from a receiver is
converted to AC-3 in the app.

## The PCM core

The app packs each DTS core frame into an IEC 61937 burst (as FFmpeg's `spdif` muxer does) and
declares the stream `PCM` with `pcmInfo` S16LE stereo at the core's own rate: 32, 44.1 or 48 kHz,
from the track's sample rate (`route::audio_output::dts_core_rate`: a 96 or 88.2 kHz track has a core
at half its rate), or 48 kHz when the track's rate is unknown or another. LG allocates a
PCM decoder, and a receiver set to pass-through sees DTS. Only the 5.1 core is sent, so the receiver
shows DTS, not DTS-HD MA.

A core that does not fit the burst period (1536 kb/s at 512 samples per frame needs 2044 of 2040
bytes), or whose rate is not the declared one, is refused before any audio is fed, so the open
recovery converts it on the server. An LG G6 (webOS 26) mixes the PCM it is given, so the PCM core
is silent there.

## The TV's own output

The routes through the TV's own output (*Passthrough*, *Core via Passthrough*, *liblxa*, *Core via
liblxa*, *liblxa + HBR Plugin*) send DTS on only while the sound goes to a receiver; elsewhere the
TV's decoder gets the track. How DTS is declared to the server for them is in
[playback-settings.md](playback-settings.md#audio-routes).

## What was tested

- The DD+ carrier and HBR were tested on an LG C1 (webOS 6) with a Sony STR-DN1080 (DTS-HD MA,
  DTS:X and TrueHD Atmos with picture) and with an LG soundbar on eARC.
- What the liblxa detection reads on that C1 at run time has not been checked on the set. On an
  LG G6 it reads no liblxa, which is right
  ([the 2026-12-16 round](measurements/audio-routes-g6-2026-12-16.md)).
- The HBR Plugin's root check and a refused install have not run on a rooted TV or on a TV whose
  kernel the module does not fit; the installer's clean-up is covered by `ci/test_hbr_installer.py`.
