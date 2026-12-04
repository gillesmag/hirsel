#ifndef HIRSEL_LLVM_PART_SPOOL_H
#define HIRSEL_LLVM_PART_SPOOL_H

#include <llvm/ADT/SmallVector.h>
#include <llvm/ADT/StringRef.h>
#include <llvm/Support/xxhash.h>
#include <algorithm>
#include <cerrno>
#include <condition_variable>
#include <cstdint>
#include <cstring>
#include <limits>
#include <mutex>
#include <string>
#include <unistd.h>

namespace hirsel_llvm {

class PartFile {
public:
    explicit PartFile(int fd) : descriptor(fd) {}
    PartFile(const PartFile &) = delete;
    PartFile &operator=(const PartFile &) = delete;
    ~PartFile() { ::close(descriptor); }
    int fd() const { return descriptor; }

private:
    int descriptor;
};

/// The composer appends encoded inputs in order. Workers read only sealed
/// ranges and use positional I/O, so they share no file cursor.
class PartSpool {
public:
    struct Range {
        off_t offset = 0;
        size_t length = 0;
        uint64_t check = 0;
    };

    explicit PartSpool(int fd) : fd(fd) {}

    bool append(llvm::StringRef bytes, Range &range, std::string &error) {
        const auto first = end;
        if (bytes.size() > static_cast<uint64_t>(std::numeric_limits<off_t>::max() - first)) {
            error = "LLVM part spool exceeds file offsets";
            return false;
        }
        size_t written = 0;
        while (written < bytes.size()) {
            auto n = pwrite(fd, bytes.data() + written, std::min(bytes.size() - written, chunk),
                            first + static_cast<off_t>(written));
            if (n < 0 && errno == EINTR) continue;
            if (n <= 0) {
                error = n == 0 ? "short write to LLVM part spool" : std::strerror(errno);
                return false;
            }
            written += static_cast<size_t>(n);
        }
        end = first + static_cast<off_t>(bytes.size());
        range = {first, bytes.size(), llvm::xxh3_64bits(bytes)};
        return true;
    }

    bool read(Range range, llvm::SmallVectorImpl<char> &bytes, std::string &error) const {
        bytes.resize_for_overwrite(range.length);
        size_t read = 0;
        while (read < bytes.size()) {
            auto n = pread(fd, bytes.data() + read, std::min(bytes.size() - read, chunk),
                           range.offset + static_cast<off_t>(read));
            if (n < 0 && errno == EINTR) continue;
            if (n <= 0) {
                error = n == 0 ? "truncated LLVM part spool" : std::strerror(errno);
                return false;
            }
            read += static_cast<size_t>(n);
        }
        if (llvm::xxh3_64bits(llvm::StringRef(bytes.data(), bytes.size())) != range.check) {
            error = "LLVM part spool checksum mismatch";
            return false;
        }
        return true;
    }

private:
    // The Store uses the same write size to avoid large folio allocations on
    // fragmented hosts.
    static constexpr size_t chunk = size_t(256) << 10;
    int fd;
    off_t end = 0;
};

/// Byte credits are shared by workers. An indivisible record bigger
/// than the window runs alone, under the existing process limit.
class PartBytes {
public:
    class Credit {
    public:
        Credit(PartBytes &pool, size_t bytes) : pool(pool), bytes(pool.take(bytes)) {}
        Credit(const Credit &) = delete;
        Credit &operator=(const Credit &) = delete;
        ~Credit() { pool.release(bytes); }

    private:
        PartBytes &pool;
        size_t bytes;
    };

private:
    static constexpr size_t capacity = size_t(64) << 20;
    std::mutex mutex;
    std::condition_variable released;
    size_t used = 0;
    size_t exclusive_waiters = 0;

    size_t take(size_t bytes) {
        std::unique_lock lock(mutex);
        if (bytes >= capacity) {
            ++exclusive_waiters;
            released.wait(lock, [&] { return used == 0; });
            --exclusive_waiters;
        } else {
            released.wait(lock, [&] {
                return exclusive_waiters == 0 && used <= capacity - bytes;
            });
        }
        used += bytes;
        return bytes;
    }

    void release(size_t bytes) {
        {
            std::lock_guard lock(mutex);
            used -= bytes;
        }
        released.notify_all();
    }
};

} // namespace hirsel_llvm
#endif
