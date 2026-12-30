# LG audio stacks by TV platform

Which sound stack each LG TV platform runs, the evidence for it, what each of the app's bitstream
routes needs from that stack, and how to check a new firmware. The routes themselves are described
in [audio-bypass.md](audio-bypass.md) (the *GStreamer* routes) and
[starfish-audio-routes.md](starfish-audio-routes.md) (the liblxa routes and the PCM core); the
settings that choose them are in [playback-settings.md](playback-settings.md#audio-routes).

## Names

- **webOS version.** From webOS 22 on, LG names webOS by year and the TV reports a release number:
  7.x is webOS 22, 8.x webOS 23, 9.x webOS 24, 10.x webOS 25 and 11.x webOS 26. Earlier TVs run
  webOS 6 and older (releases 6.x and lower). Each release has a code name in
  `/etc/starfish-release`, such as `ombre-okapi` for 9.2.x.
- **Platform.** The sound stack follows the TV's chip platform, not its webOS version. A firmware
  names its platform twice: the EPK's machine name (`o22n`) and the OTA identifier (`W23O`). Models
  of one platform share one firmware file. The C and G series OLEDs shared a platform in 2022, 2023
  and 2026, but not in 2024 and 2025; the B series OLEDs share theirs with QNED LCD models.

## The stacks

| Stack | Sign on the TV | Platforms |
|---|---|---|
| liblxa | `libgstlxaudiosink.so` in `/usr/lib/gstreamer-1.0/`; LG's audio library `liblxa` runs inside the app's process, with libkadaptor and libpf | the 2019–2021 platforms read here (C9, SM8500 and B9, CX, C1) |
| LG's audio module | `libgstlgaudiosink.so` with `pcm-bypass` and `pcm-multi-ch`, and LG's audio module libraries libaabase and libaudcommon | the C, G and M series OLEDs from 2022 on, and one 2023 LCD platform (QNED756RA, UR91) |
| Neither | no `*audiosink*` plugin in `/usr/lib/gstreamer-1.0/`, and no libaabase, libaudcommon or liblxa | the B series OLEDs (B8 to B6, including B2 on 8.3.0) and the other LCD platforms read here |

Each firmware image carries at most one LG sink plugin family. Platforms with LG's audio module
can keep a `liblxa.so` in the BSP partition, but there the sink renders the sound itself and liblxa
is not the stack playing. The 2026 B6's platform has a different audio framework
(`/usr/lib/element/libelement-audio-sink.so.1`). The 2018 C8 and B8 have an older pair of sink
plugins (`libgstaudiosink-1.0.so`, `libgstaudiosink_new-1.0.so`) without `pcm-bypass` or
`pcm-multi-ch`, and the 2020 BX keeps a `libaudcommon.so.2.0.1` (`get_int`/`set_int` only) in
`swue`, with no libaabase or LG sink plugin.

## What each route needs

- **The *GStreamer* routes** ([audio-bypass.md](audio-bypass.md)) need LG's audio module. The
  audio check (`devcaps::readiness`; [when it runs](audio-bypass.md#the-audio-check)) first reads,
  without loading anything:
  - LG's sink plugin, `/usr/lib/gstreamer-1.0/libgstlgaudiosink.so`;
  - `module_appsrc_push_event` defined in libaabase, and the four `aud_event_value_*` accessors
    (`get_bool`, `set_bool`, `get_int`, `set_int`) defined in libaudcommon;
  - libpf importing `gst_pipeline_new`, so the app's export of it sees Starfish's pipeline;
  - a writable `/dev/lg/audio_uimc`.

  Where all of these pass, it then asks GStreamer for:
  - every function the bypass calls, and a successful `gst_init`;
  - the `audiosink` class with its `pcm-bypass` and `pcm-multi-ch` properties.

  A TV that fails a file check or lacks one of these answers has the routes greyed out.
  The converter device and GStreamer's answers can be checked only on a running TV; the files can
  be read from a firmware image.
- **The liblxa routes** ([starfish-audio-routes.md](starfish-audio-routes.md)) need the liblxa
  stack: liblxa's ES-renderer writes are what the DD+ carrier replaces. HBR also needs the
  `earc_route` lease node of the HBR Plugin, which needs root and a kernel the module is built for
  (webOS 6, 4.4.84).
- **The PCM core** (*Passthrough*) needs neither stack, only a TV that sends the PCM it is given
  to the receiver unchanged. An LG G6 (webOS 26) mixes it, so it is silent there.

## Which TVs

The app does not check the model or the webOS version: the audio check and the liblxa detection
decide on each TV. *LG's audio module* below means every part the audio check can read from
files (see [What each route needs](#what-each-route-needs)).

| Platform | Models | Firmware read | *GStreamer* routes |
|---|---|---|---|
| `o26`, `W26O` | OLED C6, G6, W6 (2026) | 43.22.38 (11.2.0): LG's audio module | Work on a G6 ([the 2026-12-16 round](measurements/audio-routes-g6-2026-12-16.md)) |
| `o24n`, `W25O` | OLED G5, M5 (2025) | 33.31.68 (10.3.1): LG's audio module | DTS, DTS-HD and DTS:X work on a G5 on 10.3.1-3006 (TrueHD not tested; TV rooted/dev-mode with `dts_restore_plus` disabled; M5 not tested) |
| `o22n3`, `W25G` | OLED C5 (2025), QNED9M | 33.31.68 (10.3.1): LG's audio module. Kodi's same route works on a C5 ([xbmc/xbmc#30556](https://github.com/xbmc/xbmc/pull/30556)). | Available; not tested with this app |
| `o24`, `W24O` | OLED G4, M4 (2024) | 23.23.30 (9.2.4): LG's audio module | Available; not tested |
| `o22n2`, `W24G` | OLED C4 (2024) | 03.11.20 (9.1.0) and 23.23.30 (9.2.4): LG's audio module | Available; not tested |
| `o22n`, `W23O` | OLED C3, G3 (2023) | 03.31.82 (8.3.1), 13.40.76 (8.4.0) and 23.25.55 (9.2.2): LG's audio module. A C3 on 11.2.0 lists `libgstlgaudiosink.so` and no liblxa ([#50](https://github.com/sostk/native-jelly/issues/50)). | Available; not tested |
| `o22`, `W22O` | OLED C2, G2, LX1 (2022) | 13.30.85 (8.3.0): LG's audio module, except libaudcommon, which was not unpacked; webosbrew's record of the platform at 7.4.0 has it | Available; not tested |
| `m23`, `W23M` | QNED756RA, UR91 (2023 LCD) | 23.25.55 (9.2.2): LG's audio module | Available; not tested |
| `k26`, `W26H` | OLED B6, QNED83–87B6 (2026) | 43.22.31 (11.2.0): neither stack | Not available: no LG audio module |
| `k24n`, `W25H` | OLED B5, QNED85–87A6 (2025) | 33.31.75 (10.3.2): neither stack | Not available: no LG audio module |
| `k24`, `W24H` | OLED B4, QNED86/87/91T6 (2024) | 03.11.10 (9.1.0) and QNED86T6 23.23.30 (9.2.4): neither stack | Not available: no LG audio module |
| `k8hpp`, `W23H` | OLED B3, QNED816/826/866RE (2023) | 03.31.82 (8.3.1), 13.41.12 (8.4.0) and 23.25.55 (9.2.2): neither stack | Not available: no LG audio module |
| `k8hp`, `W22H` | OLED B2, QNED816/866QA (2022) | QNED816QA 04.60.92 (7.6.0) and B2 13.30.85 (8.3.0): neither stack | Not available: no LG audio module |
| `lm21u`, `W21U` | OLED B1 (2021) | 03.53.45 (6.5.3) and 03.60.96 (6.6.0): neither stack | Not available: no LG audio module |
| `k6hp`, `W20H` | OLED BX (2020) | 04.64.00 (5.6.2): neither stack | Not available: no LG audio module |
| `k25lpnlm`, `W26N` | NU850, NU8E0, NU900 (2026) | 43.22.26 (11.2.0): neither stack | Not available: no LG audio module |
| `k25lp`, `W25P` | 2025 QNED70–87A6, NANO A6, UA | NANO80A6 33.31.80 (10.3.2): neither stack | Not available: no LG audio module |
| `k8lpn2`, `W24P` | QNED80T6, NANO81/82T6, UT80/81/91 (2024) | 43.22.13 (11.2.0): neither stack | Not available: no LG audio module |
| `lm21ann`, `W23A` | UR78, UR80, UR81 (2023) | 23.25.60 (9.2.2): neither stack | Not available: no LG audio module |
| `k25lpn` | most 2026 QNED70–87B6 | 43.22.24: not unpacked, no decryption key for this platform | Not known; the audio check decides |
| `o20n`, `W21O` | OLED C1, G1 (2021) | 03.53.45 (6.5.3): liblxa; `libgstlxaudiosink.so` has `pcm-multi-ch` but not `pcm-bypass` | Not available (liblxa routes) |
| `o20`, `W20O` | OLED CX, GX (2020) | 04.64.00 (5.6.2): liblxa, neither property | Not available (liblxa routes) |
| `o18`, `W19O` | OLED C9, E9, W9 (2019) | 05.50.00 (4.10.2): liblxa, neither property | Not available (liblxa routes) |
| `m16p3`, `W19H` | OLED B9, SM8500/8600/9000 (2019) | SM8500 05.50.00 (4.10.2): liblxa, neither property | Not available (liblxa routes) |
| `m16pp`, `W18H` | OLED B8 (2018) | 05.50.70 (4.4.3): an older sink pair, no liblxa | Not available |
| `o18`, `W18O` | OLED C8, E8, G8, W8 (2018) | 05.50.70 (4.4.3): an older sink pair, no liblxa | Not available |

Not read: the 8K platforms (Z series), the 2019–2021 LCD platforms, and the intermediate versions
of a platform whose first and last versions were read. The liblxa routes serve the 2019–2021
platforms: without root they send the DTS core; full TrueHD and DTS-HD MA need the HBR Plugin.

## DTS decoders

Whether a TV decodes DTS is read from LG's decoder plugin,
`/usr/lib/gstreamer-1.0/libgstlgaudiodec.so`, without GStreamer: a plugin that names no
`audio/x-dts` cap has no DTS decoder. A TV without that plugin file is judged by its codec table and
stored refusals alone. What the answer decides is in
[playback-settings.md](playback-settings.md#audio-routes), *Greyed out*.

The rule rests on a static reading of [LG's firmware images](#lgs-firmware-images) on 2026-12-22
(nothing from an image was run). On all 18 images whose files were all read, the codec table
(`/etc/umediaserver/device_codec_capability_config.json`) lists DTS, those without a decoder
included.

TVs with LG's decoder plugin, where the app reads the plugin:

| webOS release | Images read | DTS decoder |
|---|---|---|
| 8.3.0, 8.3.1, 9.2.2, 9.2.4 | C2 13.30.85 and 23.25.55, C3 03.31.82 and 23.25.55, G4 23.23.30: all plugins and their configuration | `dts_audiodec` in `libgstlgaudiodec.so` (rank 128, 290 after `gstcool.conf`), the only one registered |
| 8.4.0, 9.1.0, 9.2.2 | C3 13.40.76, C4 03.11.20, QNED756RA 23.25.55: the decoder plugin only | `dts_audiodec` |
| 10.3.1, 11.2.0 | G5 33.31.68, C5 33.31.68, C6/G6 43.22.38: all plugins and their configuration | none |

TVs without LG's decoder plugin, where the app goes by the codec table and so takes DTS as decoded.
All plugins and their configuration were read on each:

| Images | DTS decoder | The app's answer |
|---|---|---|
| B2 13.30.85 (8.3.0), B3 23.25.55 (9.2.2), QNED86T6 23.23.30 (9.2.4, the B4's platform), QNED80T6 43.22.13 (11.2.0) | `omxdtsdec`, a bin Realtek's `libgstrtkcodec` builds around the OpenMAX DTS decoder, rank 257 | right |
| B5 33.31.75 (10.3.2), NANO80A6 33.31.80 (10.3.2), NU850B6 43.22.26 (11.2.0), B6 43.22.31 (11.2.0) | none: the same library skips the bin where the platform's project year, a constant in `libkadaptor`, is above 24 (25 or 26 here) | wrong |
| UR78 23.25.60 (9.2.2) | none: its OpenMAX configuration has no DTS section | wrong |
| QNED816QA 04.60.92 (7.6.0) | none: only `omxautoaudiodec` takes DTS, at rank 0 | wrong |

That the Realtek bin decodes DTS is inferred from its registration and pad templates; it was not
seen on a TV. On the TVs where the app's answer is wrong, the default *System* (DTS) and *Core via
System* (DTS-HD) routes send DTS to a TV that cannot decode it, which is likely to play it without
sound (inferred from the firmware, not tested on these TVs). The owner's guide tells such an
owner to choose *Server transcode* ([lossless-audio.md](lossless-audio.md)). No file the app can
read without loading GStreamer tells these TVs apart: the GStreamer registry would, as a factory
`omxdtsdec` with a rank above 0 exists on exactly the four TVs in the first row.

- LG's libav plugin registers audio decoders from a fixed list that has no `dca`, on every image
  whose plugins were all read, although their `libavcodec` contains the DCA decoder.
- `/etc/gst/gstcool.conf` ranks `dts_audiodec=290` on 10.3.1 and 11.2.0 too, where no such element
  exists: the rank file is not evidence of a decoder.
- C2 23.25.55 (platform `o22`, 9.2.2, zip SHA-256
  `9a732d00cc3d0ef0021f7f11b703ecb7acc6ec7e7b6f4b9bafca20e783a158ef`) was unpacked for this reading
  only, and the C5 from the later zip named under
  [The BSP partition at run time](#the-bsp-partition-at-run-time).

## Evidence

### LG's firmware images

Downloaded from LG's own server (`gscs-b2c.lge.com`) on 2026-12-17, unpacked with
[openlgtv/epk2extract](https://github.com/openlgtv/epk2extract), and read with
`readelf --dyn-syms -W` and `strings -a`. Nothing from an image was run. Five C2/C3/C4/C5 images
were read first, then twenty across webOS 4.4 to 11.2, and eight B-series images (B8 to B4) later
the same day (33 unpacked images total).

| Model | Firmware | Platform | Release | Sink plugin (`pcm-bypass`, `pcm-multi-ch`) | libaabase, libaudcommon | liblxa | zip SHA-256 |
|---|---|---|---|---|---|---|---|
| OLED C6/G6 | 43.22.38 | `o26`, `W26O` | 11.2.0 `queue-qilian` | lgaudiosink (yes, yes) | yes, yes | none | `fd5cae0b69d8a6d59a3b3d0065e1065a077857d0e36c5ce2e222f3af10a1b8f7` |
| OLED G5 | 33.31.68 | `o24n`, `W25O` | 10.3.1 `ponytail-papikonda` | lgaudiosink (yes, yes) | yes, yes | none | `29a63ee5aa0a072d78d50ddb1d24f44aa07bc8ae05e7cd94c7af40542d0e2f95` |
| OLED C5 | 33.31.68 | `o22n3`, `W25G` | 10.3.1 `ponytail-papikonda` | lgaudiosink (yes, yes) | yes, yes | none | `be4df4818919285ffceca7a7db61b3b5a934b9cdb6d321d3cc3b5c3aaa2d1ab6` |
| OLED G4 | 23.23.30 | `o24`, `W24O` | 9.2.4 `ombre-okapi` | lgaudiosink (yes, yes) | yes, yes | BSP | `cfb9ac8a721b448f97ae0dd9c76496bb5875af62e5c5c4f43470fdc6c3756d18` |
| OLED C4 | 23.23.30 | `o22n2`, `W24G` | 9.2.4 `ombre-okapi` | lgaudiosink (yes, yes) | yes, yes | BSP | `8a3841e3e07183a1d096e9260d03dba56d352d7a57662a5bc8f4b2d70db6b776` |
| OLED C4 (launch) | 03.11.20 | `o22n2`, `W24G` | 9.1.0 `ombre-oeta` | lgaudiosink (yes, yes) | yes, yes | BSP | `7bcc0c5422a3dcf0ef4409594690484974f1c31618333ac0dffff5e502538b25` |
| OLED C3 | 23.25.55 | `o22n`, `W23O` | 9.2.2 `ombre-okapi` | lgaudiosink (yes, yes) | yes, yes | BSP | `3360c309a4b132606ff376fe454fdc844a427fcf22d87f54a9aefc7ae6135187` |
| OLED C3 | 13.40.76 | `o22n`, `W23O` | 8.4.0 `number1-namtok` | lgaudiosink (yes, yes) | yes, yes | BSP | `240e4641066f761ed35f622d9132ea32784d1b2bf01bff8b236bde0d77b1c622` |
| OLED C3 (launch) | 03.31.82 | `o22n` | 8.3.1 `number1-nameri` | lgaudiosink (yes, yes) | yes, yes | BSP | `33cef83ba52a470a51c384a1c5e82736c77791a169f2017aa306d541328a8f86` |
| OLED C2 | 13.30.85 | `o22`, `W22O` | 8.3.0 `number1-nameri` | lgaudiosink (yes, yes) | yes, not unpacked | not unpacked | `5481bf69ab74f007de660b5f8103eea3d2ebf5f37ea817fdfd5e2b442177a111` |
| QNED756RA | 23.25.55 | `m23`, `W23M` | 9.2.2 `ombre-okapi` | lgaudiosink (yes, yes) | yes, yes | BSP | `c5a7690b5a0bae1437def60a4d109f1f56123dbd5502be20a13f44207b001ff8` |
| OLED B6 | 43.22.31 | `k26`, `W26H` | 11.2.0 `queue-qilian` | none | no, no | none | `543fe416eb271e0e5208dd33fefc9d0458d146e15214a4a3b56d65898e1eff97` |
| OLED B5 | 33.31.75 | `k24n`, `W25H` | 10.3.2 `ponytail-papikonda` | none | no, no | none | `bd2c56690000adfe6edbc2b5a3fd6a74e4a5e57aa1790845150465080f24a16b` |
| QNED86T6 | 23.23.30 | `k24`, `W24H` | 9.2.4 `ombre-okapi` | none | no, no | none | `419db6876beb99f195ed8e7185eff1d59ac9ee6c6714fb3c4038cdbcb9b3ac6e` |
| OLED B4 (launch) | 03.11.10 | `k24`, `W24H` | 9.1.0 `ombre-oeta` | none | no, no | none | `3ab5caaf945ebc497a8a8d29dc0eeb327a5dff61aa3ae4ce3849c4bd7ed2e4b6` |
| OLED B3 | 23.25.55 | `k8hpp`, `W23H` | 9.2.2 `ombre-okapi` | none | no, no | none | `abfd1005ed9585ae4a557eec791cccb9c13e91839801d8b7517c1e38c484650d` |
| OLED B3 | 13.41.12 | `k8hpp`, `W23H` | 8.4.0 `number1-namtok` | none | no, no | none | `3ef474acd0e7f7dba7daab2ccc9db017c9162c496cc8679441aebfa53f0d9c94` |
| OLED B3 (launch) | 03.31.82 | `k8hpp`, `W23H` | 8.3.1 `number1-nameri` | none | no, no | none | `173ff0c4fd1ab815c524650dfd31ba97962e897fb7e4e5abf008d14700fcd861` |
| OLED B2 | 13.30.85 | `k8hp`, `W22H` | 8.3.0 `number1-nameri` | none | no, no | none | `de8fb49183d11218d7361e2c079ae80fabb4aa6dfbe1b5bf06b6f1418628b523` |
| QNED816QA | 04.60.92 | `k8hp`, `W22H` | 7.6.0 `mullet-mole` | none | no, no | none | `a79c7cad7f28bc67a735e6ef2a10884ea4c912a8bf0b50540b6afdc188cf016a` |
| NU850B6 | 43.22.26 | `k25lpnlm`, `W26N` | 11.2.0 `queue-qilian` | none | no, no | none | `481388cbd0da33dba012213740d175cd83c9c76a76ae0899cc28d51180994c30` |
| NANO80A6 | 33.31.80 | `k25lp`, `W25P` | 10.3.2 `ponytail-papikonda` | none | no, no | none | `64bfbb389f17132911f8747853fc6fa0f59ecbbd27fe88b6b05e34ef5e64a50b` |
| QNED80T6 | 43.22.13 | `k8lpn2`, `W24P` | 11.2.0 `queue-qilian` | none | no, no | none | `6c57bd0a81eb832d97a6994bd5f12f37831093d73910beb7adac2d0bdc15a81d` |
| UR78 | 23.25.60 | `lm21ann`, `W23A` | 9.2.2 `ombre-okapi` | none | no, no | none | `c3256fb6ccd79323e04d3bd006a6b835a1bb2311ab6d1d805eed2538a43713eb` |
| OLED C1 | 03.53.45 | `o20n`, `W21O` | 6.5.3 `kisscurl-koli` | lxaudiosink (no, yes) | yes, yes | BSP | `48f40bcf67dbd4fcf2d15963c62ffe0d627b18618015e79a054a55c394259398` |
| OLED B1 | 03.60.96 | `lm21u`, `W21U` | 6.6.0 `kisscurl-kolovesi` | none | no, no | none | `70781b32f15ae9a551da5d98f934b172096c56d2b651de15d9063e09a6ddbc96` |
| OLED B1 | 03.53.45 | `lm21u`, `W21U` | 6.5.3 `kisscurl-koli` | none | no, no | none | `41dbd700479bea137fb0b3aa4bc9f18923ea9f9a9f1275025b259dc89a32f20f` |
| OLED CX | 04.64.00 | `o20`, `W20O` | 5.6.2 `jhericurl-jimna` | lxaudiosink (no, no) | no, `libaudcommon.so.2` only | BSP | `7fedb7e3d096342e66ab408cba90cc704b757d208e720294c25f141c5f0e696d` |
| OLED BX | 04.64.00 | `k6hp`, `W20H` | 5.6.2 `jhericurl-jimna` | none | no, `libaudcommon.so.2` in `swue` only | none | `5f380e6e4e31e9a4ecd5588c28cf5597c99146b300b7ff208cc3c835953706eb` |
| OLED C9 | 05.50.00 | `o18`, `W19O` | 4.10.2 `goldilocks2-grampians` | lxaudiosink (no, no) | no, `libaudcommon.so.2` with `get_int` and `set_int` only | BSP | `54304748378f45e56844c0fa4d3707747d9058d6f72c0bf83254a30f8a80aa90` |
| SM8500 | 05.50.00 | `m16p3`, `W19H` | 4.10.2 `goldilocks2-grampians` | lxaudiosink (no, no) | no, `libaudcommon.so.2` with `get_int` and `set_int` only | BSP | `59ef18516657a7a058d4a8cf86dab14020eb25d40f794e328506bbc999a1b976` |
| OLED B8 | 05.50.70 | `m16pp`, `W18H` | 4.4.3 `goldilocks-gorongosa` | audiosink, audiosink_new (no, no) | no, no | none | `772bef44712031a71c2eb3733ccc7eb97eda4923799c4b2a5258b2730e504d76` |
| OLED C8 | 05.50.70 | `o18`, `W18O` | 4.4.3 `goldilocks-gorongosa` | audiosink, audiosink_new (no, no) | no, no | none | `3b21a86ce1fb4c7055535f5ce08c1461b48cfb4da86f2873b12129e8490c6b55` |

*libaabase, libaudcommon* is "yes" when libaabase defines `module_appsrc_push_event` and
`libaudcommon.so.1` defines the four `aud_event_value_*` accessors. The QNED70B6C's 43.22.24 (zip
SHA-256 `67148345efa28f911251d55be9a6ab8fa925e31f46366fb6a7df8d826dee2d7b`, platform `k25lpn`)
could not be unpacked: epk2extract has no AES key for that platform.

### The app's two exports on every firmware

The executable exports `gst_pipeline_new` and `module_appsrc_push_event`
([audio-bypass.md](audio-bypass.md#the-exported-hooks)), so they are in every build, whatever the
TV. Every ELF file in the twenty-eight later images (and in all unpacked images for
`gst_pipeline_new`) was scanned for a definition or an import of either:
- **`gst_pipeline_new`**: libpf imports it, with `gst_pipeline_use_clock` and
  `gst_element_set_base_time`, in all 33 unpacked images, and only libgstreamer defines it. The
  export forwards to the next definition (`RTLD_NEXT`), which is libgstreamer's.
- **`module_appsrc_push_event`**: no ELF defines or imports it on the C8 and B8 (4.4.3), the C9 and
  SM8500 (4.10.2), the CX and BX (5.6.2), the B1 (6.5.3, 6.6.0), or any platform without LG's audio
  module, so nothing calls the export there. On the C1 (6.5.3) libaabase defines it but nothing imports it. Where LG's audio module is,
  libaabase defines it and only `libgstlgaudiosink.so` and `libgstlgaudiodec.so` import it, and the
  export forwards their calls unchanged unless a bypass the owner chose is attached.

`module_appsrc_push_event`, disassembled, is the same two-argument function in 8.3.0, 9.2.2 and
10.3.1, with identical code in 9.2.2 and 10.3.1. LG does not document it, and no other release was
disassembled.

### The BSP partition at run time

Part of LG's audio libraries, libaudcommon among them, is in the BSP partition, which reaches
`/usr` at run time. In the C3 (23.25.55) and C5 images, the systemd unit `mount-bsp.service`
(wanted by `local-fs.target`; its comment says it mounts the BSP partition as an overlay on the root
file system) runs `/usr/sbin/mount-bsp`, whose strings include
`mount -t overlay overlay -olowerdir=/overlay/bsppart/bsp/%s:/%s /%s`; the BSP partition's top
level holds `etc`, `lib`, `usr` and `var`. The same overlay string is in `mount-bsp` in each of the
twenty-eight later images from the CX and BX (5.6.2) on, and not in the C8, B8, C9 and SM8500
images. So
`bsp/usr/lib/libaudcommon.so.1` (a relative link to `libaudcommon.so.1.0.0`) is
`/usr/lib/libaudcommon.so.1` on a running TV, where the audio check reads it, and a BSP
`liblxa.so.2` is `/usr/lib/liblxa.so.2`. `/etc/ld.so.conf` and the systemd default
`LD_LIBRARY_PATH` also list `/mnt/bsppart/bsp/lib` and `/mnt/bsppart/bsp/usr/lib`. This was read
from the images (for the C5, from LG's zip as served later the same day, SHA-256
`3783089869307a05b2a3e6181bd8a5a02a72008bd00f474164d3fa76140e0650`, also firmware 33.31.68), not
seen on those TVs.

### webosbrew's firmware symbol records

The `webosbrew-toolbox-fw-symbols` inventory (read by `tools/fwcompat.py --inventory`) lists, for
14 firmware images from release 1.2.0 to 11.2.0, each library and its exported symbols. It lists
exports, not imports, so it cannot show what libpf calls, and it has no GStreamer plugin list.

| Release | Platform | libaabase, libaudcommon (with the functions above) | liblxa |
|---|---|---|---|
| 1.2.0 to 6.4.0 (9 images) | `WT1M`, `WT1H`, `W15M`, `W16N`, `W17H`, `W18R`, `W19P`, `W20L`, `W21P` | no | no |
| 7.4.0 | `W22O` | yes | `liblxa.so.2.0.0` |
| 8.3.0 | `W23O` | yes | `liblxa.so.2.0.0` |
| 9.2.0 | `W23O` | yes | `liblxa.so.2.0.0` |
| 10.2.0 | `W22H` | no | no |
| 11.2.0 | `W23O` | yes | no |

The records up to 6.4.0 list no liblxa either, although LG's own images of the 2019–2021 OLEDs
above have it, so those records do not show the BSP partition; and none of them is of a platform
read here. They are not evidence about those TVs; LG's images are.

### PlxNative's 19 images

PlxNative read 19 unpacked firmware images from 2016 to 2025
([GLinnik21/plx-native#1093](https://github.com/GLinnik21/plx-native/pull/1093)):
- each carries exactly one LG sink plugin family;
- `libgstlxaudiosink.so` is the liblxa stack, on 2019–2021 LG chips;
- `libgstlgaudiosink.so` is on the 2022/23 OLEDs after their webOS 26 update, and on the 2024 and
  2025 sets they read;
- in every image `liblxa.so.2` is in the BSP partition, not in the root file system's `/usr/lib`.

PlxNative also inferred, without an image, that the 2022/23 OLEDs run liblxa before webOS 26. LG's
own firmware above shows otherwise: the C2 on 8.3.0 and the C3 on 8.3.1, 8.4.0 and 9.2.2 already
carry lgaudiosink, and keep liblxa only in the BSP partition. The detection in
[starfish-audio-routes.md](starfish-audio-routes.md#finding-liblxa) reads such a TV as without
liblxa, which is right. And not every 2024 or 2025 set has lgaudiosink: the B4 and B5 platforms have
no LG sink plugin at all. The correction about the 2022/23 OLEDs was posted to PlxNative
([plyn-tv/plyn#1757](https://github.com/plyn-tv/plyn/issues/1757)) and, with the disassembly, to
Kodi ([xbmc/xbmc#30556, comment](https://github.com/xbmc/xbmc/pull/30556#issuecomment-7796632100)).

### Running TVs

- **LG OLED G6, webOS 26 (11.2.0).** `/usr/lib/gstreamer-1.0/` has `libgstlgaudiosink.so` and no
  `libgstlxaudiosink.so`; no `liblxa*` is in `/usr/lib`, `/lib` or `/mnt/bsppart/bsp/usr/lib`;
  `/usr/lib/libaudcommon.so.1` is there. The audio check passes and the *GStreamer* routes play
  ([the 2026-12-16 round](measurements/audio-routes-g6-2026-12-16.md)).
- **LG OLED C3, webOS 26 (11.2.0)**, from [#50](https://github.com/sostk/native-jelly/issues/50):
  `libgstlgaudiosink.so`, no liblxa, and a `dts_audiodec=290` rank line
  ([DTS decoders](#dts-decoders)).
- **An LG set on webOS 4.10** answers a stat of `/usr/lib/liblxa.so.2`, which its image keeps in
  the BSP partition, as the overlay above would explain.
- **LG C1, webOS 6.** The DD+ carrier and HBR were measured on it
  ([starfish-audio-routes.md](starfish-audio-routes.md)). What the liblxa detection reads on it has
  not been checked on the set.

## Checking a new firmware

On a running TV, the event log says it:
- `audio: check: LG sink plugin …, LG event functions …, libpf hook …, converter …, GStreamer …,
  audiosink … -> GStreamer routes … (… ms)`, with `GStreamer not asked` in place of GStreamer's
  answers when a file check failed (open Settings → Audio output to have it run);
- `audio: LG's decoder plugin takes no audio/x-dts: this TV has no DTS decoder`, where so;
- `es_carrier: liblxa found` or `not found`.

From a firmware image, without running anything from it:
1. Download the image from LG's support site (`gscs-b2c.lge.com`) and record its model, firmware,
   platform (EPK machine name and OTA identifier), release and code name (`/etc/starfish-release`)
   and zip SHA-256.
2. Unpack the EPK with epk2extract. Where it stops at a zstd squashfs, open that partition with
   7-Zip.
3. Look in the root file system and in the BSP partition (whose `usr` is overlaid onto `/usr` at run
   time) for:
   - `libpf-1.0.so.1.0.0`: `readelf --dyn-syms -W` shows `gst_pipeline_new`,
     `gst_pipeline_use_clock` and `gst_element_set_base_time` as `UND`;
   - the sink plugins in `usr/lib/gstreamer-1.0/`: which `*audiosink*` plugin is there, and whether
     `strings -a` on it finds `pcm-bypass` and `pcm-multi-ch`;
   - `libgstlgaudiodec.so` in the same directory: whether `strings -a` finds `audio/x-dts`; without
     that plugin, `etc/xdg/gstomx.conf`'s `[omxdtsdec1]` section and, in Realtek's
     `libgstrtkcodec`, the project-year check that skips the DTS bin (see
     [DTS decoders](#dts-decoders));
   - `libaabase.so.1.0.0` defining `module_appsrc_push_event`;
   - `libaudcommon.so.1.0.0` defining the four `aud_event_value_*` accessors;
   - every `liblxa.so*`, and in which partition it is;
   - every ELF that defines or imports `gst_pipeline_new` or `module_appsrc_push_event`.
4. Add the platform's row to the table under [Which TVs](#which-tvs) and the image's row under
   [LG's firmware images](#lgs-firmware-images).
