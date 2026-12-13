#include "fault_fixture.h"
#include <errno.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

enum { Write = 2, Close = 3, Remove = 8, RemoveTree = 9, Stdout = 12, Stderr = 13,
       Rename = 14, Sync = 16, SyncDir = 17, Mkdir = 44, Stat = 46, Mkstemp = 119 };

typedef HirselCoreHostOutcome (*Operation)(
    HirselCoreContext *, uint8_t, uint64_t, HirselCoreBuffer *, uint8_t, uint64_t);
typedef HirselCoreHostOutcome (*RenameFile)(
    HirselCoreContext *, uint64_t, HirselCoreBuffer *, HirselCoreBuffer *, uint64_t);
extern bool hirsel_fault_law_host_calls(
    HirselCoreHostOutcome (*)(Operation, HirselCoreContext *, uint8_t, uint64_t, HirselCoreBuffer *, uint8_t, uint64_t),
    HirselCoreHostOutcome (*)(Operation, HirselCoreContext *, uint8_t, uint64_t, HirselCoreBuffer *, uint8_t, uint64_t),
    HirselCoreHostOutcome (*)(RenameFile, HirselCoreContext *, uint64_t, HirselCoreBuffer *, HirselCoreBuffer *, uint64_t),
    bool (*)(void));

static const uint8_t replace_faults[] = {
    Mkstemp, Write, Sync, Close, Rename, SyncDir, Rename, 0, Write, Write, 0
};
static size_t first, attempt, fired;
static uint8_t selected, fault;
static uint64_t probe_dir;
static const char *probe_name;
static _Thread_local bool pin_entropy;

static HirselCoreHostOutcome interrupted(size_t written) {
    HirselCoreHostOutcome out = {0};
    out.error.tag = 5;
    out.error.code = EIO;
    out.written = written;
    return out;
}

static HirselCoreHostOutcome prefix(Operation real, HirselCoreContext *ctx, uint8_t op,
    uint64_t handle, HirselCoreBuffer *buffer, uint8_t mode, uint64_t site, size_t count) {
    if (!count) return interrupted(0);
    HirselCoreBuffer bytes = {buffer->data, count, count};
    HirselCoreHostOutcome written = real(ctx, op, handle, &bytes, mode, site);
    if (written.error.tag || written.status || written.written != count) _exit(103);
    return interrupted(count);
}

static HirselCoreHostOutcome io(Operation real, HirselCoreContext *ctx, uint8_t op,
    uint64_t handle, HirselCoreBuffer *buffer, uint8_t mode, uint64_t site) {
    if (!selected && !fired && (op == Stdout || op == Stderr)) {
        fired++;
        return prefix(real, ctx, op, handle, buffer, mode, site, first < buffer->len ? first : buffer->len);
    }
    return real(ctx, op, handle, buffer, mode, site);
}

static bool path_is(const HirselCoreBuffer *buffer, const char *path) {
    return buffer && buffer->len == strlen(path) && memcmp(buffer->data, path, buffer->len) == 0;
}

static bool entropy(void) { return pin_entropy; }

static void observe_before_rename(HirselCoreContext *ctx, uint64_t site, const char *phase) {
    if (!probe_name) return;
    HirselCoreBuffer target = {(uint8_t *)probe_name, strlen(probe_name), 0};
    HirselCoreHostOutcome stat = hirsel_core_host_stat(ctx, Stat, probe_dir, &target, 0, site).outcome;
    if (stat.status || stat.error.tag > 1) _exit(103);
    if (!stat.error.tag) {
        fprintf(stderr, "replace exposed %llu destination bytes %s before rename\n",
                (unsigned long long)stat.value, phase);
        _exit(104);
    }
}

static HirselCoreHostOutcome replace_op(Operation real, HirselCoreContext *ctx, uint8_t op,
    uint64_t handle, HirselCoreBuffer *buffer, uint8_t mode, uint64_t site) {
    if (op == Mkstemp) {
        if (attempt >= sizeof replace_faults || fault) _exit(103);
        fault = replace_faults[attempt++];
        if (attempt == 9) probe_name = ".hirsel-tmp-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        if (attempt >= 10) probe_name = ".hirsel-tmp-0aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        if (probe_name) {
            probe_dir = handle;
            observe_before_rename(ctx, site, "before create");
            pin_entropy = true;
            HirselCoreHostOutcome out = real(ctx, op, handle, buffer, mode, site);
            pin_entropy = false;
            observe_before_rename(ctx, site, "after create");
            return out;
        }
    }
    if (op != fault || !fault) return real(ctx, op, handle, buffer, mode, site);
    fault = 0;
    fired++;
    if (op == Write) {
        if (buffer->len < 2) _exit(103);
        HirselCoreHostOutcome out = prefix(real, ctx, op, handle, buffer, mode, site, 2);
        observe_before_rename(ctx, site, "after partial write");
        return out;
    }
    if (op == Close) {
        /* Failed close still consumes its handle. */
        HirselCoreHostOutcome out = real(ctx, op, handle, buffer, mode, site);
        if (out.error.tag || out.status) _exit(103);
    }
    return interrupted(0);
}

static HirselCoreHostOutcome op(Operation real, HirselCoreContext *ctx, uint8_t op,
    uint64_t handle, HirselCoreBuffer *buffer, uint8_t mode, uint64_t site) {
    if (selected == Mkstemp) return replace_op(real, ctx, op, handle, buffer, mode, site);
    if (op == Mkdir && selected == Mkdir) {
        if (!path_is(buffer, "base") && !path_is(buffer, "base/good") &&
            !path_is(buffer, "base/good/deep") && !path_is(buffer, "missing")) _exit(103);
        fired++;
    } else if (selected && op == selected && !fired) {
        fired++;
        if (op == Write) {
            return prefix(real, ctx, op, handle, buffer, mode, site, first < buffer->len ? first : buffer->len);
        }
        if (op == RemoveTree) {
            uint8_t path[512];
            if (buffer->len > sizeof path - 2) _exit(103);
            memcpy(path, buffer->data, buffer->len);
            memcpy(path + buffer->len, "/a", 2);
            HirselCoreBuffer child = {path, buffer->len + 2, sizeof path};
            HirselCoreHostOutcome removed = real(ctx, Remove, handle, &child, 0, site);
            if (removed.error.tag || removed.status) _exit(103);
            return interrupted(0);
        }
    }
    return real(ctx, op, handle, buffer, mode, site);
}

static HirselCoreHostOutcome rename_file(RenameFile real, HirselCoreContext *ctx, uint64_t handle,
    HirselCoreBuffer *from, HirselCoreBuffer *to, uint64_t site) {
    observe_before_rename(ctx, site, "after full write");
    probe_name = NULL;
    if (fault != Rename) return real(ctx, handle, from, to, site);
    fault = attempt == 7 ? Remove : 0;
    fired++;
    return interrupted(0);
}

static bool number(HirselCoreView arg, size_t *value) {
    if (arg.len == 0 || arg.len > 3) return false;
    *value = 0;
    for (size_t i = 0; i < arg.len; ++i) {
        if (arg.data[i] < '0' || arg.data[i] > '9') return false;
        *value = 10 * *value + arg.data[i] - '0';
    }
    return true;
}

uint8_t hirsel_fault_law_fixture_start(const HirselCoreOsConfig *input,
    const HirselCoreView *names, const HirselCoreSourceTable *sources, HirselCoreEntry entry, bool units, HirselFaultRun run, void *state) {
    (void)names;
    (void)sources;
    (void)entry;
    (void)units;
    size_t op_number;
    if (input->args_len != 2 || !number(input->args[0], &op_number) || !number(input->args[1], &first))
        return 120;
    if (op_number != 0 && op_number != Write && op_number != RemoveTree &&
        op_number != Mkdir && op_number != Mkstemp) return 120;
    selected = (uint8_t)op_number;
    if (!hirsel_fault_law_host_calls(io, op, rename_file, entropy)) return 120;
    HirselCoreOsConfig config = *input;
    config.args = NULL;
    config.args_len = 0;
    uint8_t status = run(state, &config);
    if (status) return status;
    if (selected == Mkstemp) return attempt == sizeof replace_faults && fired == 10 && !fault ? 0 : 120;
    return fired ? 0 : 120;
}
