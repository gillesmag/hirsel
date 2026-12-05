// Interpose only in the ad-hoc signed qualification fixture.
#include <errno.h>
#include <fcntl.h>
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mount.h>
#include <sys/param.h>
#include <sys/stat.h>
#include <unistd.h>

static const char *store_path(int fd, char path[MAXPATHLEN]) {
    const char *root = getenv("CHAOS_STORE");
    if (!root || fcntl(fd, F_GETPATH, path) < 0) return NULL;
    size_t len = strlen(root);
    if (strncmp(root, path, len)) return NULL;
    if (!path[len]) return ".";
    if (path[len] == '/') return path + len + 1;
    return NULL;
}

int apfs_fullsync(int fd) {
    char path[MAXPATHLEN];
    const char *name = store_path(fd, path);
    struct stat st;
    int known = fstat(fd, &st) == 0;
    int rc = fcntl(fd, F_FULLFSYNC);
    int saved = errno;
    if (name) {
        dprintf(2, "APFS FULLFSYNC %s %s %d %d\n", name,
                !known ? "unknown" : S_ISDIR(st.st_mode) ? "directory" : "file",
                rc, rc < 0 ? saved : 0);
    }
    errno = saved;
    return rc;
}

// Forward all other variadic calls with their registers and stack intact.
extern int apfs_fcntl(int, int, ...);
_Static_assert(F_FULLFSYNC == 51, "arm64 Darwin F_FULLFSYNC");
__asm__(".text\n.globl _apfs_fcntl\n_apfs_fcntl:\n"
        "cmp w1, #51\nb.ne 1f\nb _apfs_fullsync\n1: b _fcntl\n");

static int apfs_rename(int from, const char *a, int to, const char *b) {
    static unsigned ordinal;
    char path[MAXPATHLEN];
    const char *name = store_path(to, path);
    bool manifest = name && !strcmp(name, ".") && !strcmp(a, "MANIFEST.tmp") &&
                    (!strcmp(b, "MANIFEST.a") || !strcmp(b, "MANIFEST.b"));
    const char *cut = getenv("CHAOS_CUT");
    char phase[32];
    if (manifest) {
        ordinal++;
        snprintf(phase, sizeof(phase), "%u-before", ordinal);
        if (cut && !strcmp(cut, phase)) {
            dprintf(2, "APFS CUT %u before %s\n", ordinal, b);
            _exit(86);
        }
    }
    int rc = renameat(from, a, to, b);
    int saved = errno;
    if (manifest) {
        dprintf(2, "APFS RENAME %u %s %d %d\n", ordinal, b, rc, rc < 0 ? saved : 0);
        snprintf(phase, sizeof(phase), "%u-after", ordinal);
        if (rc == 0 && cut && !strcmp(cut, phase)) {
            dprintf(2, "APFS CUT %u after %s\n", ordinal, b);
            _exit(86);
        }
    }
    errno = saved;
    return rc;
}

// Fill the mounted disposable image while the Store has MANIFEST.tmp open.
// Forward the real write and witness its kernel result, including a partial write.
static bool pressure_target(int fd) {
    char path[MAXPATHLEN];
    const char *name = store_path(fd, path);
    const char *fill = getenv("CHAOS_FILL");
    return fill && *fill && name && !strcmp(name, "MANIFEST.tmp");
}

static size_t fill_until_full(int fd, const char *block, size_t size) {
    size_t total = 0;
    ssize_t n;
    while ((n = write(fd, block, size)) > 0) total += (size_t)n;
    if (n != -1 || errno != ENOSPC) _exit(91);
    return total;
}

// APFS returns blocks freed by earlier transactions only after a later commit,
// so a single pass can stop short and leave room for the manifest. Refill after
// each F_FULLFSYNC until a committed volume admits no further byte.
static int fill_image(size_t write_size) {
    static bool filled;
    if (filled) return -1;
    filled = true;
    int fd = open(getenv("CHAOS_FILL"), O_WRONLY | O_CREAT | O_EXCL, 0600);
    if (fd < 0) _exit(90);
    static const char block[1024 * 1024] = {1};
    size_t total = 0, added;
    unsigned rounds = 0;
    do {
        if (++rounds > 32) {
            dprintf(2, "APFS filler did not converge after %zu bytes\n", total);
            _exit(93);
        }
        added = fill_until_full(fd, block, sizeof(block));
        added += fill_until_full(fd, block, 64 * 1024);
        added += fill_until_full(fd, block, 4096);
        // APFS can admit a manifest-sized write after refusing the bulk allocation.
        if (write_size > 0 && write_size < 4096)
            added += fill_until_full(fd, block, write_size);
        total += added;
        // A full volume can lack the metadata space to commit the filler itself;
        // that refusal is the pressure being sought, and the Store's own write decides.
        if (fcntl(fd, F_FULLFSYNC) < 0) {
            if (errno == ENOSPC) break;
            dprintf(2, "APFS filler F_FULLFSYNC failed: %d\n", errno);
            _exit(92);
        }
    } while (added > 0);
    struct statfs fs;
    if (fstatfs(fd, &fs) < 0) _exit(94);
    dprintf(2, "APFS FILL %zu %d %u %llu\n", total, ENOSPC, rounds,
            (unsigned long long)fs.f_bavail * fs.f_bsize);
    return fd;
}

static ssize_t note_write(bool pressure, int filler, ssize_t rc) {
    int saved = errno;
    if (pressure) dprintf(2, "APFS WRITE MANIFEST.tmp %zd %d\n", rc, rc < 0 ? saved : 0);
    // Darwin releases the descriptor even when close reports the full volume.
    if (filler >= 0 && close(filler) < 0 && errno != ENOSPC) _exit(92);
    errno = saved;
    return rc;
}

static ssize_t apfs_write(int fd, const void *buf, size_t count) {
    bool pressure = pressure_target(fd);
    int filler = pressure ? fill_image(count) : -1;
    return note_write(pressure, filler, write(fd, buf, count));
}

static ssize_t apfs_pwrite(int fd, const void *buf, size_t count, off_t offset) {
    bool pressure = pressure_target(fd);
    int filler = pressure ? fill_image(count) : -1;
    return note_write(pressure, filler, pwrite(fd, buf, count, offset));
}

__attribute__((used, section("__DATA,__interpose")))
static const struct { const void *replacement; const void *original; } hooks[] = {
    { (const void *)apfs_fcntl, (const void *)fcntl },
    { (const void *)apfs_rename, (const void *)renameat },
    { (const void *)apfs_write, (const void *)write },
    { (const void *)apfs_pwrite, (const void *)pwrite },
};
