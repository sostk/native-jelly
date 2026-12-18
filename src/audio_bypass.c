/* Lossless audio to an eARC receiver without root (tested on webOS 26): the GStreamer half of
 * rust-modules/src/player/bypass.rs, after Kodi's CAudioBypassWebOS (xbmc/xbmc#30556).
 *
 * Derived in part from Kodi's xbmc/cores/VideoPlayer/AudioBypassWebOS.cpp at fcb9eae8e1cb
 * (xbmc/xbmc#30556), Copyright (C) 2026 Team Kodi, GPL-2.0-or-later, used here under
 * GPL-3.0-or-later: the module_appsrc_push_event rewrite, the converter message sent through
 * /dev/lg/audio_uimc, the eARC output type read, and the audiosink caps and properties, translated
 * from C++ to C and adapted to Starfish's clock and segment.
 *
 * Starfish plays the picture alone (the Load declares no audio). This file runs a second pipeline
 * in the same process, `appsrc ! audiosink` with LG's audiosink in its pass-through mode, which
 * carries the IEC 61937 stream (TrueHD as MAT, DTS as type IV) at 8 channels x 192 kHz to the
 * eARC receiver. It runs on Starfish's clock and base time, and each buffer's time is its feed
 * timestamp in the running time of Starfish's video segment, so picture and sound share one
 * timeline through pause and seek.
 *
 * GStreamer runs in this process (libpf builds Starfish's pipeline here), so every GStreamer and
 * GLib entry point is resolved from the libraries already loaded; the app links none of them. The
 * few structure fields read or written (a buffer's PTS, a probe's buffer, an instance's class) are
 * GStreamer 1.x public ABI. Two symbols are exported from the executable (Makefile:
 * --export-dynamic-symbol), each forwarded to the library's own:
 *  - gst_pipeline_new: libpf's call binds here, so the newest pipeline libpf made is Starfish's.
 *  - module_appsrc_push_event: LG's audiosink tells its audio module the stream format through it.
 *    While a bypass is attached it is rewritten as Kodi does (wire-order flag off, data rate =
 *    sample rate, 7.1 channel mode for 8 channels): always for PCM, for the bitstream only when it
 *    carries LG's wire-order flag; otherwise untouched.
 *
 * Main thread: every nj_bypass_* entry. GStreamer's streaming thread: on_buffer, which configures
 * the sink's new sample-rate converter (/dev/lg/audio_uimc), has bypass.rs register the stream with
 * the audio service before the first buffer goes on, and silences buffers while the eARC output
 * still mixes. The eARC output type is only ever read ("Sndout EARC Outputtype"), never written.
 * The route's design and limits: docs/audio-bypass.md. */
#include <dirent.h>
#include <dlfcn.h>
#include <errno.h>
#include <fcntl.h>
#include <pthread.h>
#include <sound/asound.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <unistd.h>

extern FILE *elogf; /* the event log (owned by the boot shim) */

/* bypass.rs: the audio service's UMI/register, tv/setQualityAttribute and UMI/connect for this
 * stream, before its first buffer reaches the sink (streaming thread, blocking). */
void nj_bypass_connect(void);

#define LOG(...)                                                                                   \
    do {                                                                                           \
        if (elogf) {                                                                               \
            fprintf(elogf, "bypass: " __VA_ARGS__);                                                \
            fputc('\n', elogf);                                                                    \
            fflush(elogf);                                                                         \
        }                                                                                          \
    } while (0)

/* ---- the GStreamer 1.x and GLib ABI used here ---- */

typedef unsigned long GType;
typedef uint64_t GstClockTime;
#define CLOCK_TIME_NONE ((GstClockTime)-1)
enum { STATE_NULL = 1, STATE_PAUSED = 3, STATE_PLAYING = 4 };
enum { FORMAT_TIME = 3 };
enum { ITERATOR_DONE = 0, ITERATOR_OK = 1, ITERATOR_RESYNC = 2 };
enum { PAD_PROBE_TYPE_BUFFER = 1 << 4, PAD_PROBE_OK = 1 };
/* GST_EVENT_SEGMENT: number 70, downstream | serialized | sticky */
#define EVENT_SEGMENT ((70 << 8) | (1 << 1) | (1 << 2) | (1 << 3))

struct gvalue {
    GType g_type;
    union {
        int64_t i;
        double d;
        void *p;
    } data[2];
};
struct mini_object {
    GType type;
    int refcount, lockstate;
    unsigned flags;
    void *copy, *dispose, *free;
    unsigned priv_uint;
    void *priv_pointer;
};
struct buffer_head {
    struct mini_object mini_object;
    void *pool;
    GstClockTime pts, dts, duration;
};
struct probe_info {
    int type;
    unsigned long id;
    void *data;
};
struct type_instance {
    void *g_class;
};
typedef int (*probe_fn)(void *pad, struct probe_info *info, void *user);

static struct {
    int (*init_check)(int *, char ***, void **);
    void *(*factory_make)(const char *, const char *);
    void *(*ref_sink)(void *);
    void *(*ref)(void *);
    void (*unref)(void *);
    void *(*parse_launch)(const char *, void **);
    void *(*bin_get_by_name)(void *, const char *);
    void *(*bin_iterate_recurse)(void *);
    int (*iterator_next)(void *, struct gvalue *);
    void (*iterator_resync)(void *);
    void (*iterator_free)(void *);
    void *(*value_get_object)(const struct gvalue *);
    void (*value_reset)(struct gvalue *);
    void (*value_unset)(struct gvalue *);
    void *(*element_get_factory)(void *);
    const char *(*factory_get_metadata)(void *, const char *);
    char *(*object_get_name)(void *);
    void (*g_free)(void *);
    int (*set_state)(void *, int);
    int (*get_state)(void *, int *, int *, GstClockTime);
    void *(*get_static_pad)(void *, const char *);
    unsigned long (*pad_add_probe)(void *, int, probe_fn, void *, void *);
    void *(*buffer_new_allocate)(void *, size_t, void *);
    size_t (*buffer_fill)(void *, size_t, const void *, size_t);
    size_t (*buffer_get_size)(void *);
    size_t (*buffer_memset)(void *, size_t, uint8_t, size_t);
    void *(*make_writable)(void *);
    void (*mini_object_unref)(void *);
    GstClockTime (*get_base_time)(void *);
    void (*set_base_time)(void *, GstClockTime);
    void (*set_start_time)(void *, GstClockTime);
    void *(*get_clock)(void *);
    void (*use_clock)(void *, void *);
    void *(*pad_get_sticky_event)(void *, int, unsigned);
    unsigned (*event_get_seqnum)(void *);
    void (*event_copy_segment)(void *, void *);
    void *(*segment_new)(void);
    void (*segment_free)(void *);
    uint64_t (*segment_to_running_time)(void *, int, uint64_t);
    int (*send_event)(void *, void *);
    void *(*event_new_flush_start)(void);
    void *(*event_new_flush_stop)(int);
    void *(*class_find_property)(void *, const char *);
    void (*object_set)(void *, const char *, ...);
    void (*object_get)(void *, const char *, ...);
    void (*signal_emit_by_name)(void *, const char *, ...);
    GstClockTime (*clock_get_time)(void *);
    void *(*query_new_latency)(void);
    int (*element_query)(void *, void *);
    void (*query_parse_latency)(void *, int *, GstClockTime *, GstClockTime *);
    void *(*factory_find)(const char *);
    void *(*feature_load)(void *);
    unsigned (*feature_get_rank)(void *);
    unsigned long (*factory_get_element_type)(void *);
    void *(*type_class_ref)(unsigned long);
    void (*type_class_unref)(void *);
} gst;

static void *resolve(void *const *libs, int n, const char *name) {
    for (int i = 0; i < n; i++) {
        void *s = libs[i] ? dlsym(libs[i], name) : NULL;
        if (s)
            return s;
    }
    return dlsym(RTLD_DEFAULT, name);
}

/* GStreamer and GLib as libpf loads them (opened here if it has not yet), and gst_init. */
static int load_gst(void) {
    static const char *const names[] = {"libgstreamer-1.0.so.0", "libgobject-2.0.so.0", "libglib-2.0.so.0"};
    void *libs[3];
    for (int i = 0; i < 3; i++) {
        libs[i] = dlopen(names[i], RTLD_LAZY | RTLD_NOLOAD);
        if (!libs[i])
            libs[i] = dlopen(names[i], RTLD_LAZY);
    }
    int missing = 0;
#define R(field, sym)                                                                              \
    do {                                                                                           \
        gst.field = (__typeof__(gst.field))resolve(libs, 3, sym);                                  \
        if (!gst.field) {                                                                          \
            LOG("%s not found", sym);                                                              \
            missing++;                                                                             \
        }                                                                                          \
    } while (0)
    R(init_check, "gst_init_check");
    R(factory_make, "gst_element_factory_make");
    R(ref_sink, "gst_object_ref_sink");
    R(ref, "gst_object_ref");
    R(unref, "gst_object_unref");
    R(parse_launch, "gst_parse_launch");
    R(bin_get_by_name, "gst_bin_get_by_name");
    R(bin_iterate_recurse, "gst_bin_iterate_recurse");
    R(iterator_next, "gst_iterator_next");
    R(iterator_resync, "gst_iterator_resync");
    R(iterator_free, "gst_iterator_free");
    R(value_get_object, "g_value_get_object");
    R(value_reset, "g_value_reset");
    R(value_unset, "g_value_unset");
    R(element_get_factory, "gst_element_get_factory");
    R(factory_get_metadata, "gst_element_factory_get_metadata");
    R(object_get_name, "gst_object_get_name");
    R(g_free, "g_free");
    R(set_state, "gst_element_set_state");
    R(get_state, "gst_element_get_state");
    R(get_static_pad, "gst_element_get_static_pad");
    R(pad_add_probe, "gst_pad_add_probe");
    R(buffer_new_allocate, "gst_buffer_new_allocate");
    R(buffer_fill, "gst_buffer_fill");
    R(buffer_get_size, "gst_buffer_get_size");
    R(buffer_memset, "gst_buffer_memset");
    R(make_writable, "gst_mini_object_make_writable");
    R(mini_object_unref, "gst_mini_object_unref");
    R(get_base_time, "gst_element_get_base_time");
    R(set_base_time, "gst_element_set_base_time");
    R(set_start_time, "gst_element_set_start_time");
    R(get_clock, "gst_element_get_clock");
    R(use_clock, "gst_pipeline_use_clock");
    R(pad_get_sticky_event, "gst_pad_get_sticky_event");
    R(event_get_seqnum, "gst_event_get_seqnum");
    R(event_copy_segment, "gst_event_copy_segment");
    R(segment_new, "gst_segment_new");
    R(segment_free, "gst_segment_free");
    R(segment_to_running_time, "gst_segment_to_running_time");
    R(send_event, "gst_element_send_event");
    R(event_new_flush_start, "gst_event_new_flush_start");
    R(event_new_flush_stop, "gst_event_new_flush_stop");
    R(class_find_property, "g_object_class_find_property");
    R(object_set, "g_object_set");
    R(object_get, "g_object_get");
    R(signal_emit_by_name, "g_signal_emit_by_name");
    R(clock_get_time, "gst_clock_get_time");
    R(query_new_latency, "gst_query_new_latency");
    R(element_query, "gst_element_query");
    R(query_parse_latency, "gst_query_parse_latency");
    R(factory_find, "gst_element_factory_find");
    R(feature_load, "gst_plugin_feature_load");
    R(feature_get_rank, "gst_plugin_feature_get_rank");
    R(factory_get_element_type, "gst_element_factory_get_element_type");
    R(type_class_ref, "g_type_class_ref");
    R(type_class_unref, "g_type_class_unref");
#undef R
    if (missing)
        return 0;
    if (!gst.init_check(NULL, NULL, NULL)) {
        LOG("gst_init_check failed");
        return 0;
    }
    return 1;
}

/* ---- LG's audio devices ---- */

#define CONTROL_DEVICE "/dev/snd/controlC0"
#define IPC_DEVICE "/dev/lg/audio_uimc"
#define EARC_OUTPUT_TYPE "Sndout EARC Outputtype"
#define EARC_MIX_ALL 1
#define MIXER_PORT 4
#define PCMCVT_SET_ALLFMT 0x50020020u
#define IPC_COMMAND 1u

struct ipc_header {
    uint32_t command, identifier, sender, action, option, target, event, length;
};
struct converter_message {
    struct ipc_header header;
    uint32_t format[8];
};
struct ipc_request {
    int32_t timeout;
    uint32_t length;
    uint64_t message;
};
#define UIMC_IPC_WRITE _IOW('M', 2, struct ipc_request)

/* The eARC output's last value: 1 while it mixes PCM, -1 when it cannot be read. */
static int earc_mixing(int fd) {
    struct snd_ctl_elem_value v;
    memset(&v, 0, sizeof v);
    v.id.iface = SNDRV_CTL_ELEM_IFACE_MIXER;
    strncpy((char *)v.id.name, EARC_OUTPUT_TYPE, sizeof v.id.name - 1);
    if (fd < 0 || ioctl(fd, SNDRV_CTL_IOCTL_ELEM_READ, &v) < 0)
        return -1;
    return v.value.integer.value[4] == EARC_MIX_ALL;
}

/* The sample-rate converters of LG's audio graph (/proc/aaudio/instances/<uid> -> .../srcbin/...). */
static int list_converters(unsigned *out, int max) {
    DIR *d = opendir("/proc/aaudio/instances");
    if (!d)
        return -1;
    int n = 0;
    struct dirent *e;
    while ((e = readdir(d)) && n < max) {
        char path[300], target[300];
        snprintf(path, sizeof path, "/proc/aaudio/instances/%s", e->d_name);
        ssize_t l = readlink(path, target, sizeof target - 1);
        if (l <= 0)
            continue;
        target[l] = 0;
        if (strstr(target, "/srcbin/"))
            out[n++] = (unsigned)strtoul(e->d_name, NULL, 16);
    }
    closedir(d);
    return n;
}

static void configure_converter(int fd, unsigned uid, unsigned rate, unsigned channels, unsigned bits) {
    struct converter_message m;
    memset(&m, 0, sizeof m);
    m.header.command = PCMCVT_SET_ALLFMT;
    m.header.action = IPC_COMMAND;
    m.header.target = uid;
    m.header.length = sizeof m.format;
    uint32_t f[8] = {rate, channels, bits, 0, 0, rate, channels, bits};
    memcpy(m.format, f, sizeof f);
    struct ipc_request r = {.timeout = 0, .length = sizeof m.format, .message = (uintptr_t)&m};
    if (ioctl(fd, UIMC_IPC_WRITE, &r) < 0)
        LOG("converter %08x: PCMCVT_SET_ALLFMT failed: %s", uid, strerror(errno));
    else
        LOG("converter %08x: %u Hz, %u channels, %u bit", uid, rate, channels, bits);
}

/* ---- the interposed symbols ---- */

static void *volatile g_libpf_pipeline;
static volatile unsigned g_libpf_pipelines;
static volatile int g_armed;

void *gst_pipeline_new(const char *name) {
    static void *(*real)(const char *);
    if (!real)
        real = (__typeof__(real))dlsym(RTLD_NEXT, "gst_pipeline_new");
    void *p = real ? real(name) : NULL;
    Dl_info caller;
    if (p && dladdr(__builtin_return_address(0), &caller) && caller.dli_fname && strstr(caller.dli_fname, "/libpf")) {
        g_libpf_pipeline = p;
        __sync_add_and_fetch(&g_libpf_pipelines, 1);
    }
    return p;
}

#define WIRE_ORDER "ch-mapping-lfe-c"
#define ACMOD_7_1 3

static struct {
    void *push; /* the real module_appsrc_push_event, entered by a branch, never called from C */
    int (*get_bool)(void *, const char *, int);
    void (*set_bool)(void *, const char *, int);
    int (*get_int)(void *, const char *, int);
    void (*set_int)(void *, const char *, int);
} ev;
static pthread_once_t ev_once = PTHREAD_ONCE_INIT;
static void *ev_caller;

static void ev_resolve(void) {
    Dl_info info;
    void *lib = dladdr(ev_caller, &info) ? dlopen(info.dli_fname, RTLD_LAZY | RTLD_NOLOAD) : NULL;
#define E(field, sym)                                                                              \
    do {                                                                                           \
        ev.field = (__typeof__(ev.field))(lib ? dlsym(lib, sym) : NULL);                           \
        if (!ev.field)                                                                             \
            ev.field = (__typeof__(ev.field))dlsym(RTLD_NEXT, sym);                                \
    } while (0)
    E(push, "module_appsrc_push_event");
    E(get_bool, "aud_event_value_get_bool");
    E(set_bool, "aud_event_value_set_bool");
    E(get_int, "aud_event_value_get_int");
    E(set_int, "aud_event_value_set_int");
#undef E
}

/* module_appsrc_push_event is exported from the executable, so every caller in the process enters
 * it first, bypass or not, on every firmware whose LG audio library defines it (libaabase: the C1 on
 * webOS 6 and every platform with LG's audio module; only LG's lgaudiosink and lgaudiodec plugins
 * import it: docs/lg-audio-stacks.md). LG does not document it: Kodi (xbmc/xbmc#30556) calls it as
 * int f(void *source, void *event), and its code takes two arguments in the 8.3.0, 9.2.2 and 10.3.1
 * firmware, but no other release was disassembled. So the exported entry is a branch, not a C call:
 * it saves r0-r3 and lr, asks nj_appsrc_event_target for the real function (rewriting the event
 * first only while a bypass the owner chose is attached), restores them and branches there with the
 * caller's own arguments, stack and return address, whatever the real function takes or returns
 * (ARM EABI: arguments in r0-r3 then on the stack, ip is free at a call). If the real function
 * cannot be found it returns -1 (only a library that calls it but does not define it, which no
 * firmware shows). */
/* The bypass carries PCM (nj_bypass_format), so its format event is rewritten whatever it carries.
 * PCM goes with pcm-multi-ch (LG's Netflix property), which sets no wire-order flag; without the
 * rewrite an eARC receiver was told 48 kHz and played 96 and 44.1 kHz silent (an LG G6). */
static volatile int ev_pcm;

void *nj_appsrc_event_target(void *source, void *event, void *caller) __attribute__((used, visibility("hidden")));
void *nj_appsrc_event_target(void *source, void *event, void *caller) {
    (void)source;
    ev_caller = caller;
    pthread_once(&ev_once, ev_resolve);
    if (ev.push && g_armed && ev.get_bool && ev.set_bool && ev.get_int && ev.set_int &&
        (ev_pcm || ev.get_bool(event, WIRE_ORDER, 0))) {
        ev.set_bool(event, WIRE_ORDER, 0);
        ev.set_int(event, "data-rate", ev.get_int(event, "rate", 0));
        if (ev.get_int(event, "channels", 0) == 8)
            ev.set_int(event, "acmod", ACMOD_7_1);
    }
    return ev.push;
}

#if defined(__arm__)
#if defined(__thumb__)
#define NJ_ISA ".thumb\n"
#else
#define NJ_ISA ".arm\n"
#endif
__asm__(".pushsection .text.module_appsrc_push_event,\"ax\",%progbits\n"
        ".global module_appsrc_push_event\n"
        ".type module_appsrc_push_event, %function\n"
        ".balign 4\n"
        ".arm\n"
        "module_appsrc_push_event:\n"
        ".fnstart\n"
        ".save {r0-r4, lr}\n"
        "    push {r0-r4, lr}\n" /* r4 keeps sp 8-byte aligned (AAPCS) */
        "    mov r2, lr\n"
        "    bl nj_appsrc_event_target\n"
        "    mov ip, r0\n"
        "    pop {r0-r4, lr}\n"
        "    cmp ip, #0\n"
        "    bxne ip\n"
        "    mvn r0, #0\n"
        "    bx lr\n"
        ".fnend\n"
        ".size module_appsrc_push_event, . - module_appsrc_push_event\n"
        ".popsection\n" NJ_ISA);
#undef NJ_ISA
#else
/* Not the television (a host syntax check): a plain two-argument forward. */
int module_appsrc_push_event(void *source, void *event) {
    void *target = nj_appsrc_event_target(source, event, __builtin_return_address(0));
    return target ? ((int (*)(void *, void *))target)(source, event) : -1;
}
#endif

/* ---- the bypass ---- */

#define RATE 192000u
#define CHANNELS 8u

/* What the pipeline carries (nj_bypass_format, main thread, before the push that makes it): the
 * IEC 61937 carrier in 16 bit (8 x 192 kHz, or a DTS core's 2 channels at four times its rate),
 * or PCM at its own rate and channels in 32 bit, as
 * Kodi's xbmc/xbmc#30556 sends PCM but with `pcm-multi-ch` on the sink rather than its
 * `pcm-bypass`: under WOW Orchestra (the TV's speakers and an LG soundbar together) pcm-bypass
 * reached the soundbar 15-23 dB down with the centre nearly gone, pcm-multi-ch at the level LG's
 * own AC-3 does; on eARC and the TV's speakers both played (an LG G6, 2026-12-14). */
static struct {
    int pcm;
    unsigned rate, channels;
} F = {0, RATE, CHANNELS};

/* Bytes queued in appsrc: half a second of either format, as the bitstream carrier always queued
 * (Kodi's quarter second of 32-bit PCM was the measured LPCM default before; both play). Starfish's
 * clock after a seek does not wait on this audio: its Load has none (prime_decoder_ready in
 * player/engine.rs). */
#define LIMIT (F.rate * F.channels * (F.pcm ? 4u : 2u) / 2u)

void nj_bypass_format(int pcm, unsigned rate, unsigned channels) {
    F.pcm = pcm != 0;
    ev_pcm = F.pcm;
    F.rate = rate ? rate : RATE;
    F.channels = channels ? channels : CHANNELS;
}

static struct {
    void *starfish;  /* Starfish's pipeline (ref) */
    void *video_pad; /* its video sink's sink pad (ref), whose segment times our buffers */
    int pad_lookups;
    void *pipeline, *source, *sink;
    int target;          /* the state last asked of our pipeline */
    int played;          /* our pipeline has been PLAYING this session */
    unsigned stale_seqnum; /* Starfish's video segment from before a flush: wait for a newer one */
    int stale_seqnum_valid;
    unsigned buffers; /* reached the sink (streaming thread only) */
    int64_t ahead_min, ahead_max; /* this window's buffer lead over the clock (streaming thread) */
    unsigned ahead_count;
    unsigned ticks; /* frames our pipeline has played on the current base time */
    int sf_state, sf_pending; /* Starfish's state as last logged */
    unsigned preexisting[64];
    int npre;
    int control_fd, ipc_fd;
} B = {.control_fd = -1, .ipc_fd = -1};

/* What nj_bypass_facts reports (rust-modules/platform/src/devcaps/readiness.rs reads the same
 * bits). */
#define FACT_GST 1u        /* every GStreamer and GLib function above resolved, gst_init succeeded */
#define FACT_SINK 2u       /* LG's audiosink class has its pcm-bypass and pcm-multi-ch properties */
#define FACT_DTS_DECODER 4u /* a DTS decoder is registered with a rank above zero */
#define FACT_LG_DECODERS 8u /* LG's lgaudiodec family is registered (its aac_audiodec, which it always has) */

/* A factory's class, without making an element: loading the feature loads its plugin (which
 * registers its types and opens no device), and the class is all a property lookup needs. NULL
 * when the factory is absent; release with type_class_unref. */
static void *factory_class(const char *name) {
    void *factory = gst.factory_find(name);
    if (!factory)
        return NULL;
    void *loaded = gst.feature_load(factory);
    gst.unref(factory);
    if (!loaded)
        return NULL;
    unsigned long type = gst.factory_get_element_type(loaded);
    gst.unref(loaded);
    return type ? gst.type_class_ref(type) : NULL;
}

/* Whether any decoder of DTS this firmware may carry is registered and ranked to be picked. */
static int dts_decoder(const char **found) {
    static const char *const names[] = {"dts_audiodec", "omxdtsdec", "avdec_dca"};
    for (unsigned i = 0; i < sizeof names / sizeof *names; i++) {
        void *factory = gst.factory_find(names[i]);
        if (!factory)
            continue;
        unsigned rank = gst.feature_get_rank(factory);
        gst.unref(factory);
        if (rank > 0) {
            *found = names[i];
            return 1;
        }
    }
    return 0;
}

static unsigned facts;
static pthread_once_t facts_once = PTHREAD_ONCE_INIT;

static void compute_facts(void) {
    if (!load_gst())
        return;
    facts = FACT_GST;
    void *klass = factory_class("audiosink");
    if (klass) {
        if (gst.class_find_property(klass, "pcm-bypass") && gst.class_find_property(klass, "pcm-multi-ch"))
            facts |= FACT_SINK;
        gst.type_class_unref(klass);
    }
    const char *decoder = NULL;
    if (dts_decoder(&decoder))
        facts |= FACT_DTS_DECODER;
    /* LG's decoder plugin registers one `<codec>_audiodec` per codec it decodes; where the family is
     * there and no DTS decoder above is registered, this set has none (devcaps::tv_abilities) —
     * unless a trusted dts_restore_plus decodes DTS through its own switch, which devcaps counts. */
    void *lg = gst.factory_find("aac_audiodec");
    if (lg) {
        facts |= FACT_LG_DECODERS;
        gst.unref(lg);
    }
    int control = open(CONTROL_DEVICE, O_RDONLY | O_CLOEXEC);
    int earc = earc_mixing(control);
    if (control >= 0)
        close(control);
    unsigned uids[64];
    int converters = list_converters(uids, 64);
    LOG("audiosink %s, DTS decoder %s, LG decoders %s, eARC output %s, converter list %s",
        !klass ? "absent" : facts & FACT_SINK ? "with its pass-through properties" : "without its pass-through properties",
        decoder ? decoder : "none", facts & FACT_LG_DECODERS ? "registered" : "not registered", earc < 0 ? "unreadable" : earc ? "mixing" : "not mixing",
        converters < 0 ? "unreadable" : "readable");
}

/* GStreamer as libpf loads it, and what this set's GStreamer offers, worked out once on whichever
 * thread asks first (the app's start-up check, or the first bypass): FACT_* bits. Nothing here
 * makes an element or opens a device for writing. */
unsigned nj_bypass_facts(void) {
    pthread_once(&facts_once, compute_facts);
    return facts;
}

static int gst_ready(void) {
    return (nj_bypass_facts() & FACT_GST) != 0;
}

unsigned nj_bypass_pipelines(void) {
    return g_libpf_pipelines;
}

/* The sink pad of Starfish's video sink: a sink element whose klass names Video. */
static void *find_video_pad(void *bin) {
    void *it = gst.bin_iterate_recurse(bin);
    if (!it)
        return NULL;
    void *pad = NULL;
    struct gvalue item;
    memset(&item, 0, sizeof item);
    int logged = B.pad_lookups++ == 0;
    for (int done = 0; !done && !pad;) {
        switch (gst.iterator_next(it, &item)) {
        case ITERATOR_OK: {
            void *element = gst.value_get_object(&item);
            void *factory = element ? gst.element_get_factory(element) : NULL;
            const char *klass = factory ? gst.factory_get_metadata(factory, "klass") : NULL;
            if (logged) {
                char *name = gst.object_get_name(element);
                LOG("starfish element %s (%s)", name ? name : "?", klass ? klass : "?");
                gst.g_free(name);
            }
            if (klass && strstr(klass, "Sink") && strstr(klass, "Video"))
                pad = gst.get_static_pad(element, "sink");
            gst.value_reset(&item);
            break;
        }
        case ITERATOR_RESYNC:
            gst.iterator_resync(it);
            break;
        default:
            done = 1;
        }
    }
    gst.value_unset(&item);
    gst.iterator_free(it);
    return pad;
}

int nj_bypass_attach(void) {
    void *p = g_libpf_pipeline;
    if (!p || !gst_ready())
        return 0;
    B.starfish = gst.ref(p);
    B.video_pad = NULL;
    B.pad_lookups = 0;
    B.played = 0;
    B.stale_seqnum_valid = 0;
    B.sf_state = B.sf_pending = -1;
    B.control_fd = open(CONTROL_DEVICE, O_RDONLY | O_CLOEXEC);
    B.ipc_fd = open(IPC_DEVICE, O_RDWR | O_CLOEXEC);
    g_armed = 1;
    LOG("attached to Starfish pipeline %p", p);
    return 1;
}

/* A/V sync evidence, as logs. Both pipelines render each buffer at its running time plus their
 * latency, which they answer alike (475 ms on an LG G6, webOS 26, 2026-12-14); the picture and the
 * sound stay together while every buffer reaches its sink before that. Buffers reach Starfish's
 * video sink about 40 ms ahead of their running time and LG's audiosink, which holds about 250 ms
 * itself, about 225 ms after it; up to 426 ms after it right after a seek. Logged: how far ahead of
 * its running time each buffer reaches our sink, the least and most over 10 s of carrier, while our
 * pipeline is set to play (the base time is current then); and both pipelines' latency 2 s after
 * ours starts to play. */
static void note_lead(int64_t lead) {
    if (B.ahead_count == 0 || lead < B.ahead_min)
        B.ahead_min = lead;
    if (B.ahead_count == 0 || lead > B.ahead_max)
        B.ahead_max = lead;
    if (++B.ahead_count < 312) /* 10 s of 32 ms chunks */
        return;
    LOG("sync: buffers reach the sink %lld to %lld ms ahead of their time", (long long)(B.ahead_min / 1000000),
        (long long)(B.ahead_max / 1000000));
    B.ahead_count = 0;
}

static void log_latency(void) {
    void *pipelines[2] = {B.starfish, B.pipeline};
    char text[2][64];
    for (int i = 0; i < 2; i++) {
        void *query = gst.query_new_latency();
        int live = 0;
        GstClockTime min = 0, max = 0;
        if (query && gst.element_query(pipelines[i], query)) {
            gst.query_parse_latency(query, &live, &min, &max);
            snprintf(text[i], sizeof text[i], "%lld ms", (long long)(min == CLOCK_TIME_NONE ? -1 : (int64_t)(min / 1000000)));
        } else {
            snprintf(text[i], sizeof text[i], "no answer");
        }
        if (query)
            gst.mini_object_unref(query);
    }
    LOG("sync: latency of Starfish's pipeline %s, of ours %s", text[0], text[1]);
}

static int on_buffer(void *pad, struct probe_info *info, void *user) {
    (void)pad;
    (void)user;
    unsigned index = B.buffers++;
    if (index == 0) {
        if (!F.pcm)
            gst.object_set(B.sink, "pcm-multi-ch", 0, NULL);
        unsigned uids[64];
        int n = list_converters(uids, 64);
        unsigned uid = 0;
        for (int i = 0; i < n; i++) {
            int old = 0;
            for (int j = 0; j < B.npre; j++)
                old |= uids[i] == B.preexisting[j];
            if (!old)
                uid = uids[i];
        }
        if (uid && B.ipc_fd >= 0)
            configure_converter(B.ipc_fd, uid, F.rate, F.channels, F.pcm ? 32 : 16);
        else
            LOG("no new sample-rate converter (%d listed)", n);
        nj_bypass_connect();
        LOG("first buffer at the sink; eARC output %s", earc_mixing(B.control_fd) == 1 ? "still mixing" : "switched");
    } else if (index == 1 && !F.pcm) {
        gst.object_set(B.sink, "pcm-multi-ch", 1, NULL);
    }
    GstClockTime pts = ((struct buffer_head *)info->data)->pts;
    void *clock = B.target == STATE_PLAYING && pts != CLOCK_TIME_NONE ? gst.get_clock(B.sink) : NULL;
    if (clock) {
        note_lead((int64_t)pts - (int64_t)(gst.clock_get_time(clock) - gst.get_base_time(B.sink)));
        gst.unref(clock);
    }
    if (F.pcm || index == 0 || earc_mixing(B.control_fd) != 1)
        return PAD_PROBE_OK; /* PCM is sound in the mix too: only a bitstream is silenced there */
    void *buffer = gst.make_writable(info->data);
    info->data = buffer;
    gst.buffer_memset(buffer, 0, 0, gst.buffer_get_size(buffer));
    return PAD_PROBE_OK;
}

static int create_pipeline(void) {
    char desc[1024];
    if (F.pcm)
        snprintf(desc, sizeof desc,
                 "appsrc name=source format=time max-bytes=%u caps=\"audio/x-raw,format=S32LE,"
                 "layout=interleaved,rate=%u,channels=%u,channel-mask=(bitmask)0x%x\" ! audiosink "
                 "name=sink mixer=true index=%d lipsync=true pcm-multi-ch=true",
                 LIMIT, F.rate, F.channels, F.channels == 8 ? 0xc3fu : F.channels == 6 ? 0x3fu : 0x3u,
                 MIXER_PORT);
    else
        snprintf(desc, sizeof desc,
                 "appsrc name=source format=time max-bytes=%u caps=\"audio/x-raw,format=S16LE,acmod=(uint)0,"
                 "es=(boolean)true,codec-str=(string)mat,clock-x4=(boolean)true,data-rate=(int)%u,"
                 "data-channels=(int)%u,data-bps=(int)16,layout=interleaved,rate=%u,channels=%u,"
                 "channel-mask=(bitmask)0x%x\" ! audiosink name=sink mixer=true index=%d lipsync=true "
                 "pcm-multi-ch=true",
                 LIMIT, F.rate, F.channels, F.rate, F.channels, F.channels == 2 ? 0x3u : 0xc3fu, MIXER_PORT);
    void *err = NULL;
    B.pipeline = gst.parse_launch(desc, &err);
    if (!B.pipeline) {
        LOG("the audio pipeline could not be made");
        return 0;
    }
    B.source = gst.bin_get_by_name(B.pipeline, "source");
    B.sink = gst.bin_get_by_name(B.pipeline, "sink");
    if (!B.source || !B.sink) {
        LOG("the audio pipeline lacks its appsrc or sink");
        return 0;
    }
    /* our pipeline holds them; the lookups' refs go */
    gst.unref(B.source);
    gst.unref(B.sink);
    B.npre = list_converters(B.preexisting, 64);
    if (B.npre < 0)
        B.npre = 0;
    B.buffers = 0;
    B.ahead_count = 0;
    void *pad = gst.get_static_pad(B.sink, "sink");
    if (pad) {
        gst.pad_add_probe(pad, PAD_PROBE_TYPE_BUFFER, on_buffer, NULL, NULL);
        gst.unref(pad);
    }
    B.target = STATE_PAUSED;
    gst.set_state(B.pipeline, STATE_PAUSED);
    LOG("audio pipeline made (%u Hz, %u channels, %s)", F.rate, F.channels, F.pcm ? "PCM S32LE" : "MAT carrier");
    return 1;
}

/* The segment of Starfish's video stream; its seqnum in *seqnum. NULL before there is one. */
static void *video_segment(unsigned *seqnum) {
    void *event = B.video_pad ? gst.pad_get_sticky_event(B.video_pad, EVENT_SEGMENT, 0) : NULL;
    if (!event)
        return NULL;
    void *segment = gst.segment_new();
    *seqnum = gst.event_get_seqnum(event);
    gst.event_copy_segment(event, segment);
    gst.mini_object_unref(event);
    return segment;
}

/* One buffer at its running time in the video segment: 'O' taken (or dropped as before the
 * segment), 'B' not now, 'E' failed. */
static char push_in(void *segment, unsigned seqnum, const uint8_t *data, unsigned size, int64_t pts) {
    if (B.stale_seqnum_valid && seqnum == B.stale_seqnum)
        return 'B'; /* the segment from before the flush: wait for Starfish's new one */
    if (!B.pipeline && !create_pipeline())
        return 'E';
    uint64_t level = 0;
    gst.object_get(B.source, "current-level-bytes", &level, NULL);
    if (level >= LIMIT)
        return 'B';
    GstClockTime time = pts < 0 ? CLOCK_TIME_NONE : gst.segment_to_running_time(segment, FORMAT_TIME, (uint64_t)pts);
    if (time == CLOCK_TIME_NONE)
        return 'O';
    void *buffer = gst.buffer_new_allocate(NULL, size, NULL);
    if (!buffer)
        return 'E';
    gst.buffer_fill(buffer, 0, data, size);
    ((struct buffer_head *)buffer)->pts = time;
    int flow = 0;
    gst.signal_emit_by_name(B.source, "push-buffer", buffer, &flow);
    gst.mini_object_unref(buffer);
    if (flow < 0) {
        LOG("push-buffer: flow %d", flow);
        return 'E';
    }
    return 'O';
}

char nj_bypass_push(const uint8_t *data, unsigned size, int64_t pts) {
    if (!B.starfish)
        return 'E';
    unsigned seqnum = 0;
    void *segment = video_segment(&seqnum);
    if (!segment)
        return 'B';
    char reply = push_in(segment, seqnum, data, size, pts);
    gst.segment_free(segment);
    return reply;
}

void nj_bypass_tick(void) {
    if (!B.starfish)
        return;
    if (!B.video_pad && B.pad_lookups < 600) {
        B.video_pad = find_video_pad(B.starfish);
        if (B.video_pad)
            LOG("timed by Starfish's video sink pad %p", B.video_pad);
    }
    if (!B.pipeline)
        return;
    int state = 0, pending = 0;
    gst.get_state(B.starfish, &state, &pending, 0);
    if (state != B.sf_state || pending != B.sf_pending) {
        LOG("Starfish's pipeline %d (pending %d)", state, pending);
        B.sf_state = state;
        B.sf_pending = pending;
    }
    if (state != STATE_PLAYING) {
        if (B.target == STATE_PLAYING) {
            B.target = STATE_PAUSED;
            int ret = gst.set_state(B.pipeline, STATE_PAUSED);
            LOG("paused with Starfish (state change %d, %u buffers at the sink)", ret, B.buffers);
        }
        return;
    }
    GstClockTime base = gst.get_base_time(B.starfish);
    if (B.target == STATE_PLAYING && base == gst.get_base_time(B.pipeline)) {
        ++B.ticks;
        if (B.ticks == 120) /* 2 s after it plays */
            log_latency();
        if (B.ticks % 120 == 60) { /* a pipeline that stops taking buffers shows here */
            int ours = 0, ours_pending = 0;
            gst.get_state(B.pipeline, &ours, &ours_pending, 0);
            uint64_t level = 0;
            gst.object_get(B.source, "current-level-bytes", &level, NULL);
            LOG("state: ours %d (pending %d), appsrc holds %llu bytes, %u buffers at the sink", ours, ours_pending,
                (unsigned long long)level, B.buffers);
        }
        return;
    }
    if (B.stale_seqnum_valid) {
        /* After a flush, play again once Starfish's new segment is on its video pad, on whatever
         * base time Starfish has then. Its own Seek flushes without always going through PAUSED,
         * so its base time can stay what it was: waiting for a new one left the pipeline paused
         * for good (an LG G6, 2026-12-14). A base time that changes later is followed above. */
        unsigned seqnum = 0;
        void *segment = video_segment(&seqnum);
        if (!segment)
            return;
        gst.segment_free(segment);
        if (seqnum == B.stale_seqnum)
            return;
        B.stale_seqnum_valid = 0;
    }
    if (!F.pcm && earc_mixing(B.control_fd) == 1)
        return; /* not yet switched to the bitstream: on_buffer's connect has not taken effect */
    void *clock = gst.get_clock(B.starfish);
    if (!clock)
        return;
    gst.set_state(B.pipeline, STATE_PAUSED);
    gst.use_clock(B.pipeline, clock);
    gst.unref(clock);
    gst.set_start_time(B.pipeline, CLOCK_TIME_NONE);
    gst.set_base_time(B.pipeline, base);
    int ret = gst.set_state(B.pipeline, STATE_PLAYING);
    B.target = STATE_PLAYING;
    B.ticks = 0;
    LOG("%s on Starfish's clock (base time %llu, state change %d, %u buffers at the sink so far)",
        B.played ? "playing again" : "playing", (unsigned long long)base, ret, B.buffers);
    B.played = 1;
}

void nj_bypass_flush(void) {
    if (!B.starfish)
        return;
    if (B.pipeline) {
        B.target = STATE_PAUSED;
        gst.set_state(B.pipeline, STATE_PAUSED);
        gst.send_event(B.source, gst.event_new_flush_start());
        gst.send_event(B.source, gst.event_new_flush_stop(0));
    }
    unsigned seqnum = 0;
    void *segment = video_segment(&seqnum);
    if (segment) {
        B.stale_seqnum = seqnum;
        B.stale_seqnum_valid = 1;
        gst.segment_free(segment);
    }
}

int nj_bypass_close(void) {
    int connected = B.pipeline && B.buffers > 0;
    if (B.pipeline) {
        gst.set_state(B.pipeline, STATE_NULL);
        gst.unref(B.pipeline);
    }
    B.pipeline = B.source = B.sink = NULL;
    if (B.video_pad)
        gst.unref(B.video_pad);
    if (B.starfish)
        gst.unref(B.starfish);
    B.video_pad = B.starfish = NULL;
    g_armed = 0;
    if (B.control_fd >= 0)
        close(B.control_fd);
    if (B.ipc_fd >= 0)
        close(B.ipc_fd);
    B.control_fd = B.ipc_fd = -1;
    return connected;
}
