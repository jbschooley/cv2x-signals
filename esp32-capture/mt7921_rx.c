/* SPDX-License-Identifier: MIT
 * Buffered MT7921/MT7961 raw I/Q recorder built on libbirriasdr.
 * Decouples USB sample callbacks from disk/pipe writes via a pre-faulted ring
 * buffer to absorb OS filesystem and pipe latency without host queue overruns.
 */
#include "birriasdr.h"
#include <errno.h>
#include <fcntl.h>
#include <pthread.h>
#include <signal.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

#define DEFAULT_BUFFER_MB 256u
#define MIN_BUFFER_MB 16u
#define MAX_BUFFER_MB 2048u
#define STREAM_BUFFER_SAMPLES 65536u
#define MAX_WRITE_CHUNK (4u * 1024u * 1024u)
#define MAX_RECOVERY_FAULTS 8u

static volatile sig_atomic_t interrupted;

static void on_signal(int signal_number)
{
    (void)signal_number;
    interrupted = 1;
}

struct recorder {
    birriasdr_dev_t *dev;
    int fd;
    bool is_stdout;
    uint64_t limit;
    uint64_t samples_queued;
    uint64_t bytes_written;

    uint8_t *ring;
    size_t cap;
    size_t head;
    size_t tail;
    size_t used;
    size_t peak;

    pthread_mutex_t mutex;
    pthread_cond_t not_empty;
    bool producer_done;
    bool ring_overrun;
    int write_error;
    int write_errno;
    uint32_t gaps;
};

static void copy_le16(uint8_t *dst, const int16_t *src, size_t n_words)
{
#if defined(__BYTE_ORDER__) && __BYTE_ORDER__ == __ORDER_BIG_ENDIAN__
    for (size_t i = 0; i < n_words; ++i) {
        uint16_t v = (uint16_t)src[i];
        dst[2 * i] = (uint8_t)v;
        dst[2 * i + 1] = (uint8_t)(v >> 8);
    }
#else
    memcpy(dst, src, n_words * sizeof(int16_t));
#endif
}

static void on_samples(const int16_t *iq, uint32_t count, uint64_t first, void *context)
{
    struct recorder *rec = context;
    (void)first;

    if (rec->limit) {
        if (rec->samples_queued >= rec->limit) {
            birriasdr_cancel_async(rec->dev);
            return;
        }
        uint64_t rem = rec->limit - rec->samples_queued;
        if (count > rem)
            count = (uint32_t)rem;
    }

    size_t nbytes = (size_t)count * 4u;

    pthread_mutex_lock(&rec->mutex);
    if (rec->write_error || rec->ring_overrun) {
        pthread_mutex_unlock(&rec->mutex);
        birriasdr_cancel_async(rec->dev);
        return;
    }
    if (nbytes > rec->cap - rec->used) {
        rec->ring_overrun = true;
        pthread_mutex_unlock(&rec->mutex);
        birriasdr_cancel_async(rec->dev);
        return;
    }

    if (nbytes > 0) {
        size_t first_bytes = rec->cap - rec->tail;
        if (first_bytes > nbytes)
            first_bytes = nbytes;
        copy_le16(rec->ring + rec->tail, iq, first_bytes / 2u);
        if (nbytes > first_bytes) {
            size_t rest_bytes = nbytes - first_bytes;
            copy_le16(rec->ring, iq + (first_bytes / 2u), rest_bytes / 2u);
        }
        rec->tail = (rec->tail + nbytes) % rec->cap;
        rec->used += nbytes;
        if (rec->used > rec->peak)
            rec->peak = rec->used;
        rec->samples_queued += count;
        pthread_cond_signal(&rec->not_empty);
    }
    pthread_mutex_unlock(&rec->mutex);

    if (interrupted || (rec->limit && rec->samples_queued >= rec->limit))
        birriasdr_cancel_async(rec->dev);
}

static void *writer_main(void *context)
{
    struct recorder *rec = context;

    for (;;) {
        pthread_mutex_lock(&rec->mutex);
        while (rec->used == 0 && !rec->producer_done && !rec->write_error)
            pthread_cond_wait(&rec->not_empty, &rec->mutex);

        if (rec->write_error || (rec->used == 0 && rec->producer_done)) {
            pthread_mutex_unlock(&rec->mutex);
            break;
        }

        size_t avail = rec->cap - rec->head;
        size_t chunk = rec->used < avail ? rec->used : avail;
        if (chunk > MAX_WRITE_CHUNK)
            chunk = MAX_WRITE_CHUNK;
        size_t off = rec->head;
        pthread_mutex_unlock(&rec->mutex);

        size_t done = 0;
        while (done < chunk) {
            ssize_t w = write(rec->fd, rec->ring + off + done, chunk - done);
            if (w < 0) {
                if (errno == EINTR)
                    continue;
                pthread_mutex_lock(&rec->mutex);
                rec->write_error = 1;
                rec->write_errno = errno;
                pthread_mutex_unlock(&rec->mutex);
                birriasdr_cancel_async(rec->dev);
                return NULL;
            }
            if (w == 0) {
                pthread_mutex_lock(&rec->mutex);
                rec->write_error = 1;
                rec->write_errno = EIO;
                pthread_mutex_unlock(&rec->mutex);
                birriasdr_cancel_async(rec->dev);
                return NULL;
            }
            done += (size_t)w;
        }

        pthread_mutex_lock(&rec->mutex);
        rec->head = (rec->head + chunk) % rec->cap;
        rec->used -= chunk;
        rec->bytes_written += chunk;
        pthread_mutex_unlock(&rec->mutex);
    }

    return NULL;
}

static void on_recovery(const struct birriasdr_recovery_event *event, void *context)
{
    struct recorder *rec = context;
    ++rec->gaps;
    fprintf(stderr, "gap attempt=%u next_sample=%llu error=%s fw_state=%u\n",
            event->attempt, (unsigned long long)event->next_sample,
            birriasdr_strerror(event->error), event->previous.firmware_state);
}

static int list_devices(void)
{
    int count = birriasdr_get_device_count();
    if (count < 0) {
        fprintf(stderr, "%s\n", birriasdr_strerror(count));
        return 1;
    }
    for (int i = 0; i < count; ++i) {
        struct birriasdr_device_info info;
        if (birriasdr_get_device_info((uint32_t)i, &info))
            return 1;
        printf("%d: %04x:%04x %s [%s]\n", i, info.vid, info.pid, info.name,
               info.capabilities & BIRRIASDR_CAP_RX ? "RX implemented" : "unsupported");
    }
    return 0;
}

static int parse_u64(const char *text, uint64_t *value, bool allow_zero)
{
    char *end;
    unsigned long long number;
    if (!text || *text < '0' || *text > '9')
        return -1;
    errno = 0;
    number = strtoull(text, &end, 10);
    if (errno || *end || (!allow_zero && number == 0) || number > UINT64_MAX)
        return -1;
    *value = (uint64_t)number;
    return 0;
}

static int parse_gain(const char *text, bool *manual, struct birriasdr_gain *gain)
{
    if (!strcmp(text, "default")) {
        *manual = false;
        return 0;
    }
    char *end = NULL;
    unsigned long vals[3];
    const char *p = text;
    for (int i = 0; i < 3; ++i) {
        if (*p < '0' || *p > '9')
            return -1;
        errno = 0;
        vals[i] = strtoul(p, &end, 10);
        if (errno)
            return -1;
        if (i < 2) {
            if (*end != ',')
                return -1;
            p = end + 1;
        } else {
            if (*end != '\0')
                return -1;
        }
    }
    if (vals[0] > 5 || vals[1] > 8 || vals[2] > 12)
        return -1;
    *manual = true;
    gain->lna = (uint8_t)vals[0];
    gain->lpf = (uint8_t)vals[1];
    gain->digital = (uint8_t)vals[2];
    return 0;
}

struct arguments {
    uint64_t frequency;
    uint32_t rate;
    uint32_t buffer_mb;
    bool manual_gain;
    struct birriasdr_gain gain;
    bool recover;
    const char *output;
    uint64_t limit;
};

static int parse_arguments(int argc, char **argv, struct arguments *args)
{
    int i = 1;
    memset(args, 0, sizeof(*args));
    args->buffer_mb = DEFAULT_BUFFER_MB;

    while (i < argc && !strncmp(argv[i], "--", 2)) {
        const char *flag = argv[i];
        if (!strcmp(flag, "--recover")) {
            args->recover = true;
            ++i;
            continue;
        }
        if (i + 1 >= argc)
            return -1;
        const char *val = argv[i + 1];
        if (!strcmp(flag, "--frequency")) {
            if (parse_u64(val, &args->frequency, false))
                return -1;
        } else if (!strcmp(flag, "--rate")) {
            uint64_t r;
            if (parse_u64(val, &r, false) || r > UINT32_MAX)
                return -1;
            args->rate = (uint32_t)r;
        } else if (!strcmp(flag, "--gain")) {
            if (parse_gain(val, &args->manual_gain, &args->gain))
                return -1;
        } else if (!strcmp(flag, "--buffer-mb")) {
            uint64_t mb;
            if (parse_u64(val, &mb, false) || mb < MIN_BUFFER_MB || mb > MAX_BUFFER_MB)
                return -1;
            args->buffer_mb = (uint32_t)mb;
        } else {
            return -1;
        }
        i += 2;
    }

    if (argc - i < 1 || argc - i > 2)
        return -1;
    args->output = argv[i];
    if (argc - i == 2 && parse_u64(argv[i + 1], &args->limit, false))
        return -1;
    if (args->recover && args->limit != 0) {
        fprintf(stderr, "--recover is only valid for continuous captures (no sample limit)\n");
        return -1;
    }
    return 0;
}

static void print_usage(const char *prog)
{
    fprintf(stderr,
            "Usage: %s --list |\n"
            "       %s [--frequency HZ] [--rate 10000000|20000000|40000000|80000000]\n"
            "          [--gain default|LNA,LPF,DIG] [--buffer-mb MB] [--recover] OUTPUT [SAMPLES]\n",
            prog, prog);
}

int main(int argc, char **argv)
{
    struct arguments args;
    birriasdr_dev_t *dev = NULL;
    struct recorder rec = {0};
    struct birriasdr_stream_stats stats = {0};
    pthread_t writer;
    bool writer_started = false;
    int result = 0, close_result = 0;

    if (argc == 2 && !strcmp(argv[1], "--list"))
        return list_devices();

    if (parse_arguments(argc, argv, &args)) {
        print_usage(argv[0]);
        return 1;
    }

    signal(SIGPIPE, SIG_IGN);
    signal(SIGINT, on_signal);
    signal(SIGTERM, on_signal);

    rec.fd = -1;
    rec.cap = (size_t)args.buffer_mb * 1024u * 1024u;
    rec.ring = malloc(rec.cap);
    if (!rec.ring) {
        fprintf(stderr, "Failed to allocate %u MiB ring buffer\n", args.buffer_mb);
        return 1;
    }
    memset(rec.ring, 0, rec.cap);

    if (pthread_mutex_init(&rec.mutex, NULL)) {
        free(rec.ring);
        return 1;
    }
    if (pthread_cond_init(&rec.not_empty, NULL)) {
        pthread_mutex_destroy(&rec.mutex);
        free(rec.ring);
        return 1;
    }

    if (!strcmp(args.output, "-")) {
        rec.fd = STDOUT_FILENO;
        rec.is_stdout = true;
    } else {
        rec.fd = open(args.output, O_WRONLY | O_CREAT | O_EXCL, 0644);
        if (rec.fd < 0) {
            perror("Output (must not already exist)");
            pthread_cond_destroy(&rec.not_empty);
            pthread_mutex_destroy(&rec.mutex);
            free(rec.ring);
            return 1;
        }
#ifdef F_NOCACHE
        if (fcntl(rec.fd, F_NOCACHE, 1) < 0)
            perror("Warning: fcntl(F_NOCACHE)");
#endif
    }

    result = birriasdr_open(&dev, 0);
    if (result < 0) {
        fprintf(stderr, "Open: %s\n", birriasdr_strerror(result));
        goto fail_io;
    }
    rec.dev = dev;
    rec.limit = args.limit;

    if (args.rate) {
        result = birriasdr_set_sample_rate(dev, args.rate);
        if (result < 0) {
            fprintf(stderr, "Rate: %s\n", birriasdr_strerror(result));
            goto fail_dev;
        }
    }
    if (args.frequency) {
        result = birriasdr_set_center_freq(dev, args.frequency);
        if (result < 0) {
            fprintf(stderr, "Frequency: %s\n", birriasdr_strerror(result));
            goto fail_dev;
        }
    }
    if (args.manual_gain) {
        fprintf(stderr, "gain=manual:%u,%u,%u\n", args.gain.lna, args.gain.lpf, args.gain.digital);
        result = birriasdr_set_tuner_gain_mode(dev, 1);
        if (!result)
            result = birriasdr_set_gain_codes(dev, &args.gain);
        if (result < 0) {
            fprintf(stderr, "Gain: %s\n", birriasdr_strerror(result));
            goto fail_dev;
        }
    } else {
        fprintf(stderr, "gain=default\n");
    }

    if (args.recover) {
        result = birriasdr_set_recovery(dev, MAX_RECOVERY_FAULTS, on_recovery, &rec);
        if (result < 0) {
            fprintf(stderr, "Recovery: %s\n", birriasdr_strerror(result));
            goto fail_dev;
        }
    }

    if (pthread_create(&writer, NULL, writer_main, &rec)) {
        fprintf(stderr, "Failed to start writer thread\n");
        result = BIRRIASDR_ERROR_IO;
        goto fail_dev;
    }
    writer_started = true;

    result = birriasdr_read_async(dev, on_samples, &rec, 0, STREAM_BUFFER_SAMPLES);

    pthread_mutex_lock(&rec.mutex);
    rec.producer_done = true;
    pthread_cond_broadcast(&rec.not_empty);
    pthread_mutex_unlock(&rec.mutex);

    if (writer_started)
        pthread_join(writer, NULL);

    birriasdr_get_stream_stats(dev, &stats);
    close_result = birriasdr_close(dev);
    dev = NULL;

    if (!rec.is_stdout && rec.fd >= 0) {
        if (close(rec.fd) < 0 && !rec.write_error) {
            rec.write_error = 1;
            rec.write_errno = errno;
        }
        rec.fd = -1;
    }

    if (rec.write_error)
        fprintf(stderr, "Write error: %s\n", strerror(rec.write_errno));

    fprintf(stderr,
            "Saved %llu complex samples; stream=%s; firmware state=%u; stage=%d; reset=%s;"
            " ring_peak_mb=%.1f/%u; ring_overrun=%d; gaps=%u\n",
            (unsigned long long)(rec.bytes_written / 4u),
            birriasdr_strerror(result),
            stats.firmware_state,
            stats.stage,
            birriasdr_strerror(stats.reset_error),
            (double)rec.peak / (1024.0 * 1024.0),
            args.buffer_mb,
            rec.ring_overrun ? 1 : 0,
            rec.gaps);

    pthread_cond_destroy(&rec.not_empty);
    pthread_mutex_destroy(&rec.mutex);
    free(rec.ring);
    return (result || close_result || rec.write_error || rec.ring_overrun) ? 1 : 0;

fail_dev:
    birriasdr_close(dev);
fail_io:
    if (!rec.is_stdout && rec.fd >= 0)
        close(rec.fd);
    pthread_cond_destroy(&rec.not_empty);
    pthread_mutex_destroy(&rec.mutex);
    free(rec.ring);
    return 1;
}
