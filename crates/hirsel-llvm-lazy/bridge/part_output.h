#ifndef HIRSEL_LLVM_PART_OUTPUT_H
#define HIRSEL_LLVM_PART_OUTPUT_H

#include "part_spool.h"
#include <llvm/ADT/ArrayRef.h>
#include <llvm/Support/Error.h>
#include <llvm/Support/FileSystem.h>
#include <llvm/Support/raw_ostream.h>
#include <memory>

namespace hirsel_llvm {

struct ObjectRange {
    std::shared_ptr<PartFile> file;
    PartSpool::Range range;

    bool read(llvm::SmallVectorImpl<char> &bytes, std::string &error) const {
        return PartSpool(file->fd()).read(range, bytes, error);
    }
};

// LLVM patches offsets relative to the object it is writing. Keep that
// object's stream position while appending to a worker-owned file.
class ObjectStream : public llvm::raw_pwrite_stream {
public:
    explicit ObjectStream(std::shared_ptr<PartFile> file)
        : file(std::move(file)) { SetBuffer(buffer, sizeof buffer); }

    size_t size() const { return static_cast<size_t>(tell()); }

    template <typename Patch>
    ObjectRange finish(bool patch_elf, Patch patch, std::string &io_error, std::string &backend_error) {
        size_t length = size();
        ObjectRange result{file, {base, length, 0}};
        auto seal = [&](llvm::MutableArrayRef<char> bytes) {
            if (patch_elf && !bytes.empty())
                if (llvm::Error error = patch(bytes)) backend_error = llvm::toString(std::move(error));
            if (backend_error.empty())
                result.range.check = llvm::xxh3_64bits(llvm::StringRef(bytes.data(), bytes.size()));
        };
        // Most parts fit entirely in the worker's buffer. Patch and checksum
        // those bytes before flushing rather than mapping them back from disk.
        if (pos == 0) {
            if (failed.empty() && (backend_error.empty() || patch_elf)) seal({buffer, length});
            flush();
        } else {
            flush();
            if (failed.empty() && (backend_error.empty() || patch_elf)) {
                using Map = llvm::sys::fs::mapped_file_region;
                const auto prefix = static_cast<size_t>(base % Map::alignment());
                std::error_code error;
                Map map(file->fd(), Map::readwrite, prefix + length, base - prefix, error);
                if (error) failed = error.message();
                else seal({map.data() + prefix, length});
            }
        }
        // An unsuccessful record owns no range. The next output may reuse
        // its start; no earlier completed object overlaps it.
        io_error = std::move(failed);
        failed.clear();
        if (io_error.empty() && backend_error.empty()) {
            auto end = static_cast<uint64_t>(base) + pos;
            auto padding = (8 - end % 8) % 8;
            if (padding > static_cast<uint64_t>(std::numeric_limits<off_t>::max()) - end)
                io_error = "LLVM object spool exceeds file offsets";
            else
                base = static_cast<off_t>(end + padding);
        }
        pos = 0;
        return result;
    }

private:
    std::shared_ptr<PartFile> file;
    off_t base = 0;
    uint64_t pos = 0;
    std::string failed;
    char buffer[16 << 10];

    uint64_t current_pos() const override { return pos; }

    void write_impl(const char *data, size_t size) override {
        write_at(data, size, pos);
        pos += size;
    }

    void pwrite_impl(const char *data, size_t size, uint64_t offset) override {
        if (offset >= pos && offset <= tell() && size <= tell() - offset) {
            std::memcpy(buffer + (offset - pos), data, size);
            return;
        }
        // A patch may straddle the flushed prefix and the buffered tail.
        flush();
        write_at(data, size, offset);
    }

    void write_at(const char *data, size_t size, uint64_t offset) {
        if (!failed.empty()) return;
        const auto room = static_cast<uint64_t>(std::numeric_limits<off_t>::max() - base);
        if (offset > room || size > room - offset) {
            failed = "LLVM object spool exceeds file offsets";
            return;
        }
        constexpr size_t chunk = size_t(256) << 10;
        size_t written = 0;
        while (written < size) {
            auto n = ::pwrite(file->fd(), data + written, std::min(size - written, chunk),
                            base + static_cast<off_t>(offset + written));
            if (n < 0 && errno == EINTR) continue;
            if (n <= 0) {
                failed = n == 0 ? "short write to LLVM object spool" : std::strerror(errno);
                return;
            }
            written += static_cast<size_t>(n);
        }
    }
};

} // namespace hirsel_llvm
#endif
