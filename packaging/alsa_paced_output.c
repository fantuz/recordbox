/* A test-only ALSA output that discards audio at the wall-clock rate (#97).
 *
 * Hosted Linux runners have no sound card, and ALSA's own "null" device accepts millions of
 * frames a second, so Recordbox's output callback would race through a track. This device
 * takes frames only as fast as a real interface would, which lets packaging/memory_growth.py
 * measure a playing transport on a headless machine. It is never shipped.
 *
 *   cc -O2 -fPIC -DPIC -shared -o libasound_module_pcm_paced.so alsa_paced_output.c -lasound
 *
 * memory_growth.py --paced-alsa builds it and selects it with ALSA_CONFIG_PATH. */
#include <alsa/asoundlib.h>
#include <alsa/pcm_external.h>
#include <sys/timerfd.h>
#include <time.h>
#include <unistd.h>
#include <poll.h>
#include <errno.h>

typedef struct {
    snd_pcm_ioplug_t io;
    int timer;
    struct timespec start;
    snd_pcm_uframes_t written; /* frames accepted since prepare */
    int running;
} paced_t;

static double seconds_since(const struct timespec *t) {
    struct timespec now;
    clock_gettime(CLOCK_MONOTONIC, &now);
    return (now.tv_sec - t->tv_sec) + (now.tv_nsec - t->tv_nsec) / 1e9;
}

static snd_pcm_uframes_t consumed(paced_t *p) {
    if (!p->running) return 0;
    double frames = seconds_since(&p->start) * p->io.rate;
    if (frames > (double)p->written) {
        /* Underrun: the device keeps going; restart the clock at the data's end. */
        clock_gettime(CLOCK_MONOTONIC, &p->start);
        double back = (double)p->written / p->io.rate;
        p->start.tv_sec -= (time_t)back;
        p->start.tv_nsec -= (long)((back - (time_t)back) * 1e9);
        if (p->start.tv_nsec < 0) { p->start.tv_nsec += 1000000000L; p->start.tv_sec -= 1; }
        return p->written;
    }
    return (snd_pcm_uframes_t)frames;
}

static void arm(paced_t *p, int on) {
    struct itimerspec spec = {0};
    if (on) {
        double period = (double)p->io.period_size / p->io.rate;
        if (period < 0.001) period = 0.001;
        spec.it_interval.tv_sec = (time_t)period;
        spec.it_interval.tv_nsec = (long)((period - (time_t)period) * 1e9);
        spec.it_value = spec.it_interval;
    }
    timerfd_settime(p->timer, 0, &spec, NULL);
}

static int paced_start(snd_pcm_ioplug_t *io) {
    paced_t *p = io->private_data;
    clock_gettime(CLOCK_MONOTONIC, &p->start);
    p->running = 1;
    arm(p, 1);
    return 0;
}

static int paced_stop(snd_pcm_ioplug_t *io) {
    paced_t *p = io->private_data;
    p->running = 0;
    arm(p, 0);
    return 0;
}

static snd_pcm_sframes_t paced_pointer(snd_pcm_ioplug_t *io) {
    paced_t *p = io->private_data;
    return consumed(p) % io->buffer_size;
}

static snd_pcm_sframes_t paced_transfer(snd_pcm_ioplug_t *io, const snd_pcm_channel_area_t *areas,
                                        snd_pcm_uframes_t offset, snd_pcm_uframes_t size) {
    (void)areas; (void)offset;
    paced_t *p = io->private_data;
    p->written += size;
    return size;
}

static int paced_prepare(snd_pcm_ioplug_t *io) {
    paced_t *p = io->private_data;
    p->written = 0;
    p->running = 0;
    /* Keep the descriptor live before start: a poll-driven writer waits on it first. */
    arm(p, 1);
    return 0;
}

static int paced_poll_revents(snd_pcm_ioplug_t *io, struct pollfd *pfd, unsigned int nfds, unsigned short *revents) {
    paced_t *p = io->private_data;
    (void)pfd; (void)nfds;
    uint64_t ticks;
    while (read(p->timer, &ticks, sizeof ticks) > 0) {}
    snd_pcm_sframes_t avail = snd_pcm_avail_update(io->pcm);
    *revents = (avail < 0 || (snd_pcm_uframes_t)avail >= io->period_size || !p->running) ? POLLOUT : 0;
    return 0;
}

static int paced_delay(snd_pcm_ioplug_t *io, snd_pcm_sframes_t *delay) {
    paced_t *p = io->private_data;
    *delay = (snd_pcm_sframes_t)(p->written - consumed(p));
    return 0;
}

static int paced_close(snd_pcm_ioplug_t *io) {
    paced_t *p = io->private_data;
    close(p->timer);
    free(p);
    return 0;
}

static const snd_pcm_ioplug_callback_t callbacks = {
    .start = paced_start,
    .stop = paced_stop,
    .pointer = paced_pointer,
    .transfer = paced_transfer,
    .prepare = paced_prepare,
    .poll_revents = paced_poll_revents,
    .delay = paced_delay,
    .close = paced_close,
};

SND_PCM_PLUGIN_DEFINE_FUNC(paced) {
    (void)root; (void)conf;
    if (stream != SND_PCM_STREAM_PLAYBACK) return -EINVAL;
    paced_t *p = calloc(1, sizeof *p);
    if (!p) return -ENOMEM;
    p->timer = timerfd_create(CLOCK_MONOTONIC, TFD_NONBLOCK | TFD_CLOEXEC);
    if (p->timer < 0) { free(p); return -errno; }
    p->io.version = SND_PCM_IOPLUG_VERSION;
    p->io.name = "paced test output";
    p->io.callback = &callbacks;
    p->io.private_data = p;
    p->io.poll_fd = p->timer;
    p->io.poll_events = POLLIN;
    int err = snd_pcm_ioplug_create(&p->io, name, stream, mode);
    if (err < 0) { close(p->timer); free(p); return err; }
    static const unsigned int access[] = { SND_PCM_ACCESS_RW_INTERLEAVED };
    static const unsigned int formats[] = { SND_PCM_FORMAT_FLOAT_LE, SND_PCM_FORMAT_S16_LE, SND_PCM_FORMAT_S32_LE, SND_PCM_FORMAT_S24_LE };
    snd_pcm_ioplug_set_param_list(&p->io, SND_PCM_IOPLUG_HW_ACCESS, 1, access);
    snd_pcm_ioplug_set_param_list(&p->io, SND_PCM_IOPLUG_HW_FORMAT, 4, formats);
    snd_pcm_ioplug_set_param_minmax(&p->io, SND_PCM_IOPLUG_HW_CHANNELS, 1, 8);
    snd_pcm_ioplug_set_param_minmax(&p->io, SND_PCM_IOPLUG_HW_RATE, 8000, 192000);
    /* Periods of 32 to 1024 stereo float frames, as typical interfaces use. */
    snd_pcm_ioplug_set_param_minmax(&p->io, SND_PCM_IOPLUG_HW_PERIOD_BYTES, 256, 8192);
    snd_pcm_ioplug_set_param_minmax(&p->io, SND_PCM_IOPLUG_HW_PERIODS, 2, 4);
    *pcmp = p->io.pcm;
    return 0;
}

SND_PCM_PLUGIN_SYMBOL(paced);
