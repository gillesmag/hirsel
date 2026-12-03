/* L3's native count (RUNNER-SPEC v2.6): linked through
 * --wrap=hirsel_core_os_run_with_sources into the test executable of one case, it counts
 * CONC-10 TRY_SEND events (the case's body, once per run, and the publisher, once per
 * answer it tells, and the owner retirement wake) and fails the run (status 105) unless there are exactly TRY_SENDS. */
#include "hirsel_core_rt_host.h"
#include "hirsel_core_rt_tasks.h"
#include "hirsel_core_rt_sites.h"
#include <pthread.h>
#include <stdlib.h>
#include <string.h>
#include <stdio.h>
#ifndef TRY_SENDS
#error "define TRY_SENDS"
#endif
// The socket owner and ingress add their own TRY_SENDs. Keep the original
// body/publisher/compute-marker observation by attributing their tasks and the
// marker's channel from native source sites. Count the lease wake on the head inbox.
static const HirselCoreSourceTable *source_table;
static const char source_dir[] = SOURCE_MANIFEST_DIR "/";
#ifdef SOURCE_RUNNER_DIR
static const char runner_dir[] = SOURCE_RUNNER_DIR "/";
#endif
static pthread_mutex_t observer_lock = PTHREAD_MUTEX_INITIALIZER;
static uint64_t head_task, publisher_task, retiring_task;
static int observed;
static _Thread_local int publisher_spawn, finalizing;
static uint64_t body_channel, marker_channel, head_channel;
static _Thread_local uint64_t *creating_channel;
#ifdef SHARED_VIEW_ONCE
static uint64_t query_channel;
static int query_runs;
#endif
#if defined(READY_BEFORE_ACCEPT) || defined(LAG_ADMISSION)
static _Thread_local int place_spawn;
static int places, publisher_live;
static int first_permits, second_permits, place_permits, premature_accept;
static uint64_t place_task, phase_channel, phases;
#endif
// A linked site is its file's start word plus the byte offset into the file
// (hirsel_core_rt_sites.h), so the item is the top-level declaration that
// begins before that offset. Compact positions retain byte coordinates but omit
// declaration text, so the file is read from disk, once per file row.
static struct { char *bytes; size_t len; int read; } *file_cache;
static uint64_t take_uleb(const uint8_t **p, const uint8_t *end) {
    uint64_t value = 0;
    unsigned shift = 0;
    while (*p < end) {
        uint8_t byte = *(*p)++;
        value |= (uint64_t)(byte & 0x7fu) << shift;
        if (byte < 0x80u) break;
        shift += 7;
    }
    return value;
}
static size_t point_line(const uint8_t *points, size_t len, uint32_t ordinal) {
    if (len < 5 || points[0] != 0xfe) return 0;
    const uint8_t *p = points + 1;
    size_t plen = len - 1;
    uint32_t count = 0;
    memcpy(&count, p, 4);
    if (4u + (size_t)count * 12u > plen) return 0;
    uint32_t target = ordinal / 64u;
    size_t lo = 0, hi = count;
    while (lo < hi) {
        size_t mid = lo + (hi - lo) / 2;
        uint32_t blk = 0;
        memcpy(&blk, p + 4u + mid * 12u, 4);
        if (blk < target) lo = mid + 1;
        else hi = mid;
    }
    if (lo == count) return 0;
    uint32_t blk = 0;
    uint64_t off = 0;
    memcpy(&blk, p + 4u + lo * 12u, 4);
    if (blk != target) return 0;
    memcpy(&off, p + 8u + lo * 12u, 8);
    if (off + 8u > plen) return 0;
    uint64_t mask = 0;
    memcpy(&mask, p + off, 8);
    uint64_t bit = 1ull << (ordinal % 64u);
    if ((mask & bit) == 0) return 0;
    unsigned steps = (unsigned)__builtin_popcountll(mask & (bit - 1u)) + 1u;
    const uint8_t *cur = p + off + 8u, *end = p + plen;
    uint64_t line = 0;
    for (unsigned s = 0; s < steps && cur < end; s++) {
        uint64_t code = *cur++;
        if (code == 0) {
            uint64_t marker = take_uleb(&cur, end);
            if (marker & 1u) {
                line += marker >> 1;
                (void)take_uleb(&cur, end);
            }
        } else if (code >= 64u) {
            line += code / 64u;
        }
    }
    return (size_t)line;
}
static FILE *open_source_path(const char *path_data, size_t path_len) {
    const char *prefix = source_dir;
    size_t prefix_len = path_data[0] == '/' ? 0 : sizeof(source_dir) - 1;
#ifdef SOURCE_RUNNER_DIR
    static const char toolchain_runner[] = "@toolchain/runner@1/";
    static const char module_prefix[] = "@module/";
    if (path_len > sizeof(toolchain_runner) - 1
        && !memcmp(path_data, toolchain_runner, sizeof(toolchain_runner) - 1)) {
        path_data += sizeof(toolchain_runner) - 1;
        path_len -= sizeof(toolchain_runner) - 1;
        if (path_len > sizeof(module_prefix) - 1
            && !memcmp(path_data, module_prefix, sizeof(module_prefix) - 1)) {
            path_data += sizeof(module_prefix) - 1;
            path_len -= sizeof(module_prefix) - 1;
            const char *slash = memchr(path_data, '/', path_len);
            if (slash) {
                size_t skip = (size_t)(slash - path_data) + 1u;
                path_data += skip;
                path_len -= skip;
            }
        }
        prefix = runner_dir;
        prefix_len = sizeof(runner_dir) - 1;
    }
#endif
    char filename[prefix_len + path_len + 1];
    memcpy(filename, prefix, prefix_len);
    memcpy(filename + prefix_len, path_data, path_len);
    filename[prefix_len + path_len] = '\0';
    return fopen(filename, "rb");
}
static int source_item_named(uint64_t site, const char *name) {
    if (!source_table || !site) return 0;
    size_t row = 0;
    while (row < source_table->files_len && source_table->files[row].start <= site) row++;
    if (!row--) return 0;
    if (!file_cache) file_cache = calloc(source_table->files_len, sizeof *file_cache);
    if (!file_cache) return 0;
    if (!file_cache[row].read) {
        file_cache[row].read = 1;
        // Source names are relative to the fixture manifest or @toolchain/runner@1/.
        HirselCoreSourceView path = source_table->files[row].path;
        if (!path.len) return 0;
        // Views are byte ranges from the start of the files allocation.
        const char *path_data = (const char *)source_table->files + path.offset;
        FILE *file = open_source_path(path_data, path.len);
        if (!file) return 0;
        if (fseek(file, 0, SEEK_END) == 0) {
            long size = ftell(file);
            char *bytes = size > 0 ? malloc((size_t)size) : NULL;
            if (bytes && fseek(file, 0, SEEK_SET) == 0
                && fread(bytes, 1, (size_t)size, file) == (size_t)size) {
                file_cache[row].bytes = bytes;
                file_cache[row].len = (size_t)size;
            } else {
                free(bytes);
            }
        }
        fclose(file);
    }
    const char *source = file_cache[row].bytes;
    uint64_t offset = site - source_table->files[row].start;
    if (!source) return 0;
    size_t line = 0;
    HirselCoreSourceView pos_view = source_table->files[row].source;
    const uint8_t *pos_data = pos_view.len ? (const uint8_t *)source_table->files + pos_view.offset : NULL;
    if (pos_data && pos_data[0] == 0xfe) {
        size_t target_line = point_line(pos_data, pos_view.len, (uint32_t)offset);
        if (!target_line) return 0;
        size_t cur_line = 1;
        while (cur_line < target_line && line < file_cache[row].len) {
            if (source[line++] == '\n') cur_line++;
        }
        if (cur_line != target_line || line >= file_cache[row].len) return 0;
    } else {
        if (offset >= file_cache[row].len) return 0;
        line = (size_t)offset;
    }
    // Items begin at column 0; bodies, continuations and comments do not
    // begin with a letter there.
    for (;;) {
        while (line && source[line - 1] != '\n') line--;
        char c = source[line];
        if ((c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z')) break;
        if (!line) return 0;
        line--;
    }
    enum { PREFIX = 32 };
    size_t n = strlen(name), len = file_cache[row].len - line;
    const char *item = source + line;
    for (size_t i = 0; i + 3 < len && i < PREFIX && item[i] != '\n'; i++) {
        if (!memcmp(item + i, "fn ", 3)) {
            size_t at = i + 3;
            return at + n < len && !memcmp(item + at, name, n)
                && (item[at+n] == '(' || item[at+n] == '[');
        }
    }
    return 0;
}
static int item_named(uint64_t site, const char *name) {
    pthread_mutex_lock(&observer_lock);
    int matched = source_item_named(site, name);
    pthread_mutex_unlock(&observer_lock);
    return matched;
}
extern HirselCoreSpawn __real_hirsel_core_spawn(HirselCoreContext *, uint64_t, uint64_t, void *, HirselCoreTaskBody, HirselCoreTaskLayout, uint64_t);
HirselCoreSpawn __wrap_hirsel_core_spawn(HirselCoreContext *ctx, uint64_t tasks, uint64_t bytes, void *input, HirselCoreTaskBody body, HirselCoreTaskLayout layout, uint64_t site) {
    publisher_spawn = item_named(site, "start_publisher");
#if defined(READY_BEFORE_ACCEPT) || defined(LAG_ADMISSION)
    place_spawn = item_named(site, "try_start_managed");
#endif
    HirselCoreSpawn out = __real_hirsel_core_spawn(ctx, tasks, bytes, input, body, layout, site);
    publisher_spawn = 0;
#if defined(READY_BEFORE_ACCEPT) || defined(LAG_ADMISSION)
    place_spawn = 0;
#endif
    return out;
}
extern HirselCoreChannelNew __real_hirsel_core_channel_new(HirselCoreContext *, uint64_t, HirselCoreValueLayout, uint64_t);
HirselCoreChannelNew __wrap_hirsel_core_channel_new(HirselCoreContext *ctx, uint64_t capacity, HirselCoreValueLayout layout, uint64_t site) {
    if (item_named(site, "answer")) creating_channel = &marker_channel;
    else if (item_named(site, "tally") || item_named(site, "hung")) creating_channel = &body_channel;
    else if (item_named(site, "calls_inbox")) creating_channel = &head_channel;
#if defined(READY_BEFORE_ACCEPT) || defined(LAG_ADMISSION)
    else if (item_named(site, "status_watch")) creating_channel = &phase_channel;
#endif
#ifdef SHARED_VIEW_ONCE
    else if (item_named(site, "shared_count_query")) creating_channel = &query_channel;
#endif
    HirselCoreChannelNew out = __real_hirsel_core_channel_new(ctx, capacity, layout, site);
    creating_channel = NULL;
    return out;
}
// HeadLease publishes its closed lease and sends OwnerLeft during finalization.
// Normal requests from the same owner also use this inbox.
extern void __real_hirsel_core_finalizer_begin(HirselCoreContext *, void *);
extern void __real_hirsel_core_finalizer_end(HirselCoreContext *, void *);
void __wrap_hirsel_core_finalizer_begin(HirselCoreContext *ctx, void *resource) {
    finalizing++;
    __real_hirsel_core_finalizer_begin(ctx, resource);
}
void __wrap_hirsel_core_finalizer_end(HirselCoreContext *ctx, void *resource) {
    __real_hirsel_core_finalizer_end(ctx, resource);
    finalizing--;
}
#if defined(READY_BEFORE_ACCEPT) || defined(LAG_ADMISSION)
extern HirselCoreTransfer __real_hirsel_core_send(HirselCoreContext *, HirselCoreChannel *, void *, uint64_t);
HirselCoreTransfer __wrap_hirsel_core_send(HirselCoreContext *ctx, HirselCoreChannel *channel,
    void *input, uint64_t site) {
    HirselCoreTransfer sent = __real_hirsel_core_send(ctx, channel, input, site);
    if (!sent.transferred) return sent;
    pthread_mutex_lock(&observer_lock);
    if (source_item_named(site, "grant_front_accept")) {
        if (place_permits++ == 0 && phases != 5) premature_accept++;
        if (places == 1) first_permits++;
        if (places == 2) second_permits++;
    }
    pthread_mutex_unlock(&observer_lock);
    return sent;
}
#endif
static uint64_t try_sends;
#ifdef HUNG_STEPS
static struct { uint64_t object, task, count, first; int marker, retirement; } senders[4];
static size_t sender_count;
static uint64_t slice_task, slices, slice_at;
static int too_many_senders, hung_laws, bad_hung;
static uint64_t first_hung_count;

static void finish_hung(void) {
    uint64_t steps = HUNG_STEPS + 2 * hung_laws;
    size_t body = 4, marker = 4, told = 4, retirement = 4;
    for (size_t k = 0; k < sender_count; k++) {
        if (senders[k].count == 1 && senders[k].marker) marker = k;
        else if (senders[k].count == 1 && senders[k].retirement) retirement = k;
        else if (senders[k].count == HUNG_TOLDS && senders[k].task == publisher_task) told = k;
        else if (senders[k].task == head_task) body = k;
    }
    if (too_many_senders || sender_count != 4 || slices != 1 ||
        body == 4 || marker == 4 || told == 4 || retirement == 4 ||
        senders[body].count < 1 || senders[body].count > (steps + 1) / 2 ||
        senders[body].task != slice_task || senders[marker].task == slice_task ||
        senders[marker].first >= senders[told].first ||
        slice_at >= senders[told].first || senders[told].first >= senders[retirement].first) {
        bad_hung = 1;
        return;
    }
    uint64_t count = senders[body].count;
    fprintf(stderr, "runner_count: %llu steps, %llu hung sends\n",
            (unsigned long long)steps, (unsigned long long)count);
    if (hung_laws++ == 0) first_hung_count = count;
    else if (count != first_hung_count + 1) bad_hung = 1;
    memset(senders, 0, sizeof senders);
    sender_count = slices = try_sends = 0;
}
#endif
static void record_event(HirselCoreEvent e) {
    // channel_new announces the fresh channel with its first sender.
    if (e.kind == HIRSEL_CORE_EVENT_SENDERS && e.value == 1 && creating_channel) {
        *creating_channel = e.object;
        creating_channel = NULL;
    }
    int marker_send = marker_channel && e.object == marker_channel;
    int retirement_send = finalizing && head_channel && e.object == head_channel;
#ifdef SHARED_VIEW_ONCE
    if (e.kind == HIRSEL_CORE_EVENT_TRY_SEND && query_channel && e.object == query_channel) query_runs++;
#endif
#if defined(READY_BEFORE_ACCEPT) || defined(LAG_ADMISSION)
    if (e.kind == HIRSEL_CORE_EVENT_SPAWN && place_spawn) {
        places++;
        place_task = e.object;
        phases = 0;
        place_permits = 0;
    }
    if (e.kind == HIRSEL_CORE_EVENT_TRY_SEND && e.value == 0 && e.task == place_task
        && phase_channel && e.object == phase_channel) {
        phases++;
    }
    if (e.kind == HIRSEL_CORE_EVENT_SPAWN && publisher_spawn) publisher_live = 1;
    if (e.kind == HIRSEL_CORE_EVENT_END && e.object == publisher_task) publisher_live = 0;
#endif
    if (e.kind == HIRSEL_CORE_EVENT_SPAWN && publisher_spawn) {
#ifdef HUNG_STEPS
        if (observed) finish_hung();
#endif
        publisher_task = e.object;
        head_task = e.task;
        observed = 1;
    }
    // The owner publishes its closed lease before offering a wake on the head inbox.
    if (e.kind == HIRSEL_CORE_EVENT_LATEST_PUBLISH && finalizing && observed
        && e.task != head_task && e.task != publisher_task) {
        retiring_task = e.task;
    }
    if (e.kind == HIRSEL_CORE_EVENT_TRY_SEND && observed
        && ((e.task == head_task && body_channel && e.object == body_channel)
            || e.task == publisher_task || marker_send
            || (retirement_send && e.task == retiring_task))) {
        try_sends++;
#ifdef HUNG_STEPS
        size_t i = 0;
        while (i < sender_count && senders[i].object != e.object) i++;
        if (i == 4) { too_many_senders = 1; return; }
        if (i == sender_count) {
            sender_count++;
            senders[i].object = e.object;
            senders[i].task = e.task;
            senders[i].first = try_sends;
            senders[i].marker = marker_send;
            senders[i].retirement = retirement_send && e.task == retiring_task;
        }
        senders[i].count++;
#endif
    }
#ifdef HUNG_STEPS
    if (e.kind == HIRSEL_CORE_EVENT_STEP_SLICE) {
        slice_task = e.task;
        slice_at = try_sends;
        slices++;
    }
#endif
}
static void event(void *state, HirselCoreEvent e) {
    (void)state;
    pthread_mutex_lock(&observer_lock);
    record_event(e);
    pthread_mutex_unlock(&observer_lock);
}
#ifdef HUNG_STEPS
extern uint8_t hirsel_core_test_run_last(const HirselCoreProcessConfig *, HirselCoreEntry);
#endif
static uint8_t run_counted(const HirselCoreOsConfig *input, const HirselCoreSourceTable *sources,
    HirselCoreEntry entry, int with_units) {
    source_table = sources;
    HirselCoreOpenProcess open = hirsel_core_os_process_new(input);
    if (!open.process) return HIRSEL_CORE_NOT_STARTED;
    hirsel_core_os_process_set_sources(open.process, sources);
    HirselCoreProcessConfig cfg = *hirsel_core_os_process_config(open.process);
    cfg.scheduler.event = event;
#ifdef HUNG_STEPS
    uint8_t status = with_units
        ? hirsel_core_os_run_config_with_units(input, &cfg, entry, hirsel_core_test_run_last)
        : hirsel_core_test_run_last(&cfg, entry);
#else
    uint8_t status = with_units
        ? hirsel_core_os_run_config_with_units(input, &cfg, entry, NULL)
        : hirsel_core_run(&cfg, entry);
#endif
    hirsel_core_os_process_free(open.process);
#ifdef SHARED_VIEW_ONCE
    if (status) return status;
    if (query_runs != 2) {
        fprintf(stderr, "shared view: expected 2 query runs, saw %d\n", query_runs);
        return 105;
    }
    return 0;
#elif defined(READY_BEFORE_ACCEPT)
    if (status) return status;
    if (places != 3 || publisher_live) {
        fprintf(stderr, "ready: incomplete place cleanup (%d starts, %d live publishers)\n", places, publisher_live);
        return 105;
    }
    /* The first place grants its initial permit and renews it after the status probe. */
    if (first_permits != 2 || second_permits != 0 || place_permits != 0 || premature_accept) {
        fprintf(stderr, "ready: accept enabled %d times, %d outside Ready\n", first_permits, premature_accept);
        return 105;
    }
    return 0;
#elif defined(LAG_ADMISSION)
    if (status) return status;
    if (places != 2 || first_permits != 2 || second_permits > 1) {
        fprintf(stderr, "lag: expected two accept permits in the lag case and at most one in the clipped case; saw %d and %d\n", first_permits, second_permits);
        return 105;
    }
    return 0;
#elif defined(HUNG_STEPS)
    if (status) return status;
    if (observed) finish_hung();
    return !bad_hung && hung_laws == 2 ? 0 : 105;
#else
    dprintf(2, "runner_count: try_send %llu, want %llu\n", (unsigned long long)try_sends,
            (unsigned long long)TRY_SENDS);
    if (status) return status;
    return try_sends == TRY_SENDS ? 0 : 105;
#endif
}
uint8_t __wrap_hirsel_core_os_run_with_sources(const HirselCoreOsConfig *input,
    const HirselCoreView *names, const HirselCoreSourceTable *sources, HirselCoreEntry entry) {
    (void)names;
    return run_counted(input, sources, entry, 0);
}
uint8_t __wrap_hirsel_core_os_run_with_units(const HirselCoreOsConfig *input,
    const HirselCoreView *names, const HirselCoreSourceTable *sources, HirselCoreEntry entry,
    bool omit_digest) {
    (void)names; (void)omit_digest;
    return run_counted(input, sources, entry, 1);
}
