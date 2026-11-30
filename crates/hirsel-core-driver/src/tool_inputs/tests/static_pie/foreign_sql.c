#define _GNU_SOURCE
#include <assert.h>
#include <fcntl.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <unistd.h>

extern void *hsq_open_memory(uint8_t *, uint64_t);
extern void *hsq_open(int, uint32_t, const uint8_t *, uint64_t, uint8_t *, uint64_t);
extern int32_t hsq_exec(void *, const uint8_t *, uint64_t, uint8_t *, uint64_t);
extern void *hsq_prepare(void *, const uint8_t *, uint64_t, uint8_t *, uint64_t);
extern int32_t hsq_step(void *, uint8_t *, uint64_t), hsq_finalize(void *), hsq_close(void *);
extern int64_t hsq_column_i64(void *, uint32_t);

int main(void) {
    uint8_t error[260];
    void *memory = hsq_open_memory(error, sizeof error);
    assert(memory && !hsq_close(memory));
    int dir = open(".", O_DIRECTORY | O_CLOEXEC);
    assert(dir >= 0);
    const uint8_t leaf[] = "trace.db";
    void *db = hsq_open(dir, 1, leaf, sizeof leaf - 1, error, sizeof error);
    assert(db);
    const uint8_t create[] = "pragma journal_mode=wal; create table t(x); insert into t values(17)";
    assert(!hsq_exec(db, create, sizeof create - 1, error, sizeof error));
    const uint8_t query[] = "select x from t";
    void *stmt = hsq_prepare(db, query, sizeof query - 1, error, sizeof error);
    assert(stmt && hsq_step(stmt, error, sizeof error) == 100);
    assert(hsq_column_i64(stmt, 0) == 17 && hsq_step(stmt, error, sizeof error) == 101);
    assert(!hsq_finalize(stmt));
    const uint8_t extension[] = "select load_extension('unavailable')";
    assert(hsq_exec(db, extension, sizeof extension - 1, error, sizeof error) != 0);
    assert(!hsq_close(db));
    puts("ready");
    fflush(stdout);
    (void)getchar();
    return 0;
}
