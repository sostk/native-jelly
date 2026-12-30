/* Host test of src/audio_bypass.c, compiled and run by `make check`: the file itself, against
 * stand-ins for GStreamer and the eARC control. What it holds the file to: neither a mixing eARC
 * output nor a failing pipeline holds a chunk for good, because the demuxer reads picture and sound
 * in one thread and a held chunk stops the picture. */
#define _GNU_SOURCE
#include <sound/asound.h>
#include <stdarg.h>
#include <sys/ioctl.h>

static int eARC_ioctl(void *arg);
#define ioctl(fd, request, arg) ((void)(fd), eARC_ioctl(arg))
#include "../src/audio_bypass.c"

FILE *elogf;
void nj_bypass_connect(void) {}

/* The eARC output keeps mixing, as with Digital Sound Output not on Pass Through. */
static int eARC_ioctl(void *arg) {
    ((struct snd_ctl_elem_value *)arg)->value.integer.value[4] = EARC_MIX_ALL;
    return 0;
}

/* Starfish plays throughout. Our pipeline's sink takes what appsrc holds only while it is set to
 * play; `refuse` makes appsrc answer every push with an error flow. */
static struct element {
    int state;
    GstClockTime base;
} starfish, ours;
static int refuse, no_pipeline, parsed;
static uint64_t queued;

static void *fake_parse(const char *d, void **e) { (void)d, (void)e; parsed++; return no_pipeline ? NULL : &ours; }
static void *fake_by_name(void *bin, const char *name) { (void)name; return bin; }
static void *fake_pad(void *element, const char *name) { (void)element, (void)name; return NULL; }
static void fake_unref(void *p) { (void)p; }
static int fake_set_state(void *p, int state) { ((struct element *)p)->state = state; return 1; }
static int fake_get_state(void *p, int *state, int *pending, GstClockTime t) {
    (void)t;
    *state = ((struct element *)p)->state, *pending = 0;
    return 1;
}
static GstClockTime fake_base(void *p) { return ((struct element *)p)->base; }
static void fake_set_base(void *p, GstClockTime t) { ((struct element *)p)->base = t; }
static void fake_set_start(void *p, GstClockTime t) { (void)p, (void)t; }
static void *fake_clock(void *p) { return p; }
static void fake_use_clock(void *p, void *c) { (void)p, (void)c; }
static void *fake_sticky(void *pad, int type, unsigned n) { (void)type, (void)n; return pad; }
static unsigned fake_seqnum(void *e) { (void)e; return 1; }
static void fake_copy_segment(void *e, void *s) { (void)e, (void)s; }
static void *fake_segment(void) { return &ours; }
static uint64_t fake_running(void *s, int format, uint64_t pos) { (void)s, (void)format; return pos; }
static void *fake_query(void) { return NULL; }
static struct buffer_head head;
static size_t buffer_size;
static void *fake_buffer(void *a, size_t size, void *p) { (void)a, (void)p; buffer_size = size; return &head; }
static size_t fake_fill(void *b, size_t at, const void *data, size_t size) { (void)b, (void)at, (void)data; return size; }
static void fake_emit(void *object, const char *signal, ...) {
    (void)object, (void)signal;
    va_list args;
    va_start(args, signal);
    (void)va_arg(args, void *);
    int *flow = va_arg(args, int *);
    va_end(args);
    *flow = refuse ? -5 : 0;
    if (!refuse)
        queued += buffer_size;
}
static void fake_get(void *object, const char *property, ...) {
    (void)object, (void)property;
    va_list args;
    va_start(args, property);
    *va_arg(args, uint64_t *) = queued;
    va_end(args);
}
static void begin(void) {
    nj_bypass_close();
    starfish = (struct element){STATE_PLAYING, 1000};
    ours = (struct element){STATE_NULL, 0};
    refuse = no_pipeline = parsed = 0;
    queued = 0;
    B.dropping = 0;
    B.starfish = &starfish;
    B.video_pad = &starfish;
    B.target = 0;
    B.stale_seqnum_valid = 0;
    B.sf_state = B.sf_pending = -1;
    B.control_fd = 100;
}

/* Two minutes of chunks, one a pump frame, each offered again until it is taken, as the feeder
 * does. Returns how many were taken. */
static int feed(int frames) {
    static uint8_t chunk[61440];
    int taken = 0;
    for (int i = 0; i < frames; i++) {
        nj_bypass_tick();
        if (nj_bypass_push(chunk, sizeof chunk, (int64_t)taken * 32000000) == 'O')
            taken++;
        if (ours.state == STATE_PLAYING)
            queued = queued > sizeof chunk ? queued - sizeof chunk : 0;
    }
    return taken;
}

static int failures;
static void expect(const char *what, int taken, int at_least) {
    if (taken >= at_least)
        return;
    printf("audio bypass: %s: %d chunks taken, expected %d or more\n", what, taken, at_least);
    failures++;
}

int main(void) {
    gst.parse_launch = fake_parse;
    gst.bin_get_by_name = fake_by_name;
    gst.get_static_pad = fake_pad;
    gst.ref = NULL;
    gst.unref = fake_unref;
    gst.set_state = fake_set_state;
    gst.get_state = fake_get_state;
    gst.get_base_time = fake_base;
    gst.set_base_time = fake_set_base;
    gst.set_start_time = fake_set_start;
    gst.get_clock = fake_clock;
    gst.use_clock = fake_use_clock;
    gst.pad_get_sticky_event = fake_sticky;
    gst.event_get_seqnum = fake_seqnum;
    gst.event_copy_segment = fake_copy_segment;
    gst.mini_object_unref = fake_unref;
    gst.segment_new = fake_segment;
    gst.segment_free = fake_unref;
    gst.segment_to_running_time = fake_running;
    gst.query_new_latency = fake_query;
    gst.buffer_new_allocate = fake_buffer;
    gst.buffer_fill = fake_fill;
    gst.signal_emit_by_name = fake_emit;
    gst.object_get = fake_get;

    begin();
    expect("the eARC output keeps mixing", feed(3750), 3700);

    begin();
    starfish.state = STATE_PAUSED;
    int held = feed(3750);
    if (held > 100) {
        printf("audio bypass: a full sink must hold chunks back, %d taken while paused\n", held);
        failures++;
    }

    begin();
    feed(1);
    refuse = 1;
    expect("appsrc refuses every buffer", feed(3750), 3750);

    begin();
    no_pipeline = 1;
    expect("the pipeline cannot be made", feed(3750), 3750);
    if (parsed != 1) {
        printf("audio bypass: a pipeline that cannot be made was tried %d times\n", parsed);
        failures++;
    }

    return failures != 0;
}
