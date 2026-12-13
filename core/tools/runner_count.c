#include "hirsel_core_rt_host.h"
#include "hirsel_core_rt_tasks.h"
#include "hirsel_core_rt_sites.h"
#ifdef HUNG_STEPS
#include "fault_fixture.h"
#endif
#include <pthread.h>
#include <stdlib.h>
#include <string.h>
#include <stdio.h>
#ifndef TRY_SENDS
#error "define TRY_SENDS"
#endif
static const HirselCoreSourceTable *source_table;
#ifdef HUNG_STEPS
static char source_dir[129], runner_dir[129];
#else
static const char source_dir[] = SOURCE_MANIFEST_DIR "/";
#ifdef SOURCE_RUNNER_DIR
static const char runner_dir[] = SOURCE_RUNNER_DIR "/";
#endif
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
static struct { const char *path; char *bytes; size_t len; } *file_cache;
static size_t file_cache_len;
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
    size_t prefix_len = path_data[0] == '/' ? 0 : strlen(source_dir);
#if defined(SOURCE_RUNNER_DIR) || defined(HUNG_STEPS)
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
        prefix_len = strlen(runner_dir);
    }
#endif
    char filename[prefix_len + path_len + 1];
    memcpy(filename, prefix, prefix_len);
    memcpy(filename + prefix_len, path_data, path_len);
    filename[prefix_len + path_len] = '\0';
    FILE *source = fopen(filename, "rb");
#ifdef HUNG_STEPS
    if (!source) perror(filename);
#endif
    return source;
}
#define LINKED_TABLE ((size_t)-1)
static int linked_line(uint64_t site, const char **path, size_t *path_len, size_t *line) {
    const uint8_t *base = (const uint8_t *)source_table->files;
    uint64_t size = 0, end = 0;
    memcpy(&size, base + 8, 8);
    memcpy(&end, base + 16, 8);
    if (end < 24 || end > size || (end - 24) % 16) return 0;
    size_t lo = 0, hi = (size_t)(end - 24) / 16;
    while (lo < hi) {
        size_t mid = lo + (hi - lo) / 2;
        uint32_t at = 0;
        memcpy(&at, base + 24 + mid * 16, 4);
        if (at < site) lo = mid + 1;
        else hi = mid;
    }
    const uint8_t *row = base + 24 + lo * 16;
    uint32_t at = 0, row_line = 0, path_bytes = 0;
    int32_t rel = 0;
    if (lo == (size_t)(end - 24) / 16 || (memcpy(&at, row, 4), at != site)) return 0;
    memcpy(&row_line, row + 4, 4);
    memcpy(&rel, row + 12, 4);
    const uint8_t *file = row + 12 + rel;
    if (file < base || file + 36 > base + size) return 0;
    memcpy(&path_bytes, file, 4);
    if (file + 36 + path_bytes > base + size) return 0;
    *path = (const char *)file + 36;
    *path_len = path_bytes;
    *line = row_line;
    return row_line != 0;
}
static int source_item_named(uint64_t site, const char *name) {
    if (!source_table || !site) return 0;
    const char *path_data;
    size_t path_len, target_line = 0;
    uint64_t offset = 0;
    if (source_table->files_len == LINKED_TABLE) {
        if (!linked_line(site, &path_data, &path_len, &target_line)) return 0;
    } else {
        size_t row = 0;
        while (row < source_table->files_len && source_table->files[row].start <= site) row++;
        if (!row--) return 0;
        HirselCoreSourceView path = source_table->files[row].path;
        path_data = (const char *)source_table->files + path.offset;
        path_len = path.len;
        offset = site - source_table->files[row].start;
        HirselCoreSourceView pos_view = source_table->files[row].source;
        const uint8_t *pos_data = pos_view.len ? (const uint8_t *)source_table->files + pos_view.offset : NULL;
        if (pos_data && pos_data[0] == 0xfe) {
            target_line = point_line(pos_data, pos_view.len, (uint32_t)offset);
            if (!target_line) return 0;
        }
    }
    if (!path_len) return 0;
    size_t cached = 0;
    while (cached < file_cache_len && file_cache[cached].path != path_data) cached++;
    if (cached == file_cache_len) {
        void *grown = realloc(file_cache, (file_cache_len + 1) * sizeof *file_cache);
        if (!grown) return 0;
        file_cache = grown;
        file_cache[cached].path = path_data;
        file_cache[cached].bytes = NULL;
        file_cache[cached].len = 0;
        file_cache_len++;
        FILE *file = open_source_path(path_data, path_len);
        if (!file) return 0;
        if (fseek(file, 0, SEEK_END) == 0) {
            long size = ftell(file);
            char *bytes = size > 0 ? malloc((size_t)size) : NULL;
            if (bytes && fseek(file, 0, SEEK_SET) == 0
                && fread(bytes, 1, (size_t)size, file) == (size_t)size) {
                file_cache[cached].bytes = bytes;
                file_cache[cached].len = (size_t)size;
            } else {
                free(bytes);
            }
        }
        fclose(file);
    }
    const char *source = file_cache[cached].bytes;
    size_t source_len = file_cache[cached].len;
    if (!source) return 0;
    size_t line = 0;
    if (target_line) {
        size_t cur_line = 1;
        while (cur_line < target_line && line < source_len) {
            if (source[line++] == '\n') cur_line++;
        }
        if (cur_line != target_line || line >= source_len) return 0;
    } else {
        if (offset >= source_len) return 0;
        line = (size_t)offset;
    }
    for (;;) {
        while (line && source[line - 1] != '\n') line--;
        char c = source[line];
        if ((c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z')) break;
        if (!line) return 0;
        line--;
    }
    enum { PREFIX = 32 };
    size_t n = strlen(name), len = source_len - line;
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
#ifdef HUNG_STEPS
static void site_point(uint8_t kind, uint64_t site, bool entering) {
    switch (kind) {
    case FAULT_SPAWN_SITE:
        publisher_spawn = entering && item_named(site, "start_publisher_with_staging");
        break;
    case FAULT_CHANNEL_SITE:
        if (!entering) creating_channel = NULL;
        else if (item_named(site, "answer")) creating_channel = &marker_channel;
        else if (item_named(site, "tally") || item_named(site, "hung")) creating_channel = &body_channel;
        else if (item_named(site, "calls_inbox")) creating_channel = &head_channel;
        break;
    case FAULT_FINALIZER_SITE:
        finalizing += entering ? 1 : -1;
        break;
    }
}
#else
extern HirselCoreSpawn __real_hirsel_core_spawn(HirselCoreContext *, uint64_t, uint64_t, void *, HirselCoreTaskBody, HirselCoreTaskLayout, uint64_t);
HirselCoreSpawn __wrap_hirsel_core_spawn(HirselCoreContext *ctx, uint64_t tasks, uint64_t bytes, void *input, HirselCoreTaskBody body, HirselCoreTaskLayout layout, uint64_t site) {
    publisher_spawn = item_named(site, "start_publisher_with_staging");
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
        fprintf(stderr, "runner_count: %zu senders, %llu slices, body %zu, marker %zu, publisher %zu, retirement %zu\n",
                sender_count, (unsigned long long)slices, body, marker, told, retirement);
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
    if (bad_hung || hung_laws != 2)
        fprintf(stderr, "runner_count: %d of 2 hung runs met the send and slice oracle\n", hung_laws);
    return !bad_hung && hung_laws == 2 ? 0 : 105;
#else
    dprintf(2, "runner_count: try_send %llu, want %llu\n", (unsigned long long)try_sends,
            (unsigned long long)TRY_SENDS);
    if (status) return status;
    return try_sends == TRY_SENDS ? 0 : 105;
#endif
}
#ifdef HUNG_STEPS
static bool source_prefix(HirselCoreView input, char *out, size_t capacity) {
    if (!input.len || input.len > capacity - 2 || input.data[0] != '/') return false;
    memcpy(out, input.data, input.len);
    out[input.len] = '/';
    out[input.len + 1] = '\0';
    return true;
}

uint8_t hirsel_fault_law_fixture_start(const HirselCoreOsConfig *input,
    const HirselCoreView *names, const HirselCoreSourceTable *sources, HirselCoreEntry entry, bool units, HirselFaultRun next, void *next_state) {
    (void)next;
    (void)next_state;
    (void)names;
    if (input->args_len != 2 ||
        !source_prefix(input->args[0], source_dir, sizeof source_dir) ||
        !source_prefix(input->args[1], runner_dir, sizeof runner_dir) ||
        !hirsel_fault_law_site_points(site_point)) return 120;
    HirselCoreOsConfig cfg = *input;
    cfg.args = NULL;
    cfg.args_len = 0;
    return run_counted(&cfg, sources, entry, units);
}
#else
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
#endif
