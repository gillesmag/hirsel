#pragma once

#include <stddef.h>

typedef struct {
    const char *reason;
    size_t reason_len;
    unsigned pipeline, pass, vector_width, interleave;
} HirselLlvmRemarkDetails;

typedef void (*HirselLlvmSourceRemark)(void *, unsigned, const char *, size_t, const char *, size_t,
                                      const char *, size_t, unsigned, const HirselLlvmRemarkDetails *);

#ifdef __cplusplus
#include <llvm/IR/DebugInfoMetadata.h>
#include <llvm/IR/Instruction.h>

namespace hirsel_llvm {
enum RemarkKind : uint32_t {
    BoundsCheck, OverflowCheck, StepSync, VectorPassed, VectorMissed, VectorAnalysis, PipelineSelected
};
enum ReleaseVariant : unsigned { FullRelease, LargePartition };
enum Vectorizer : unsigned { NoVectorizer, LoopVectorizer, SLPVectorizer };
using SourceRemark = HirselLlvmSourceRemark;

inline void remark(SourceRemark report, void *receiver, RemarkKind kind,
                   llvm::StringRef name, llvm::StringRef linkage, llvm::StringRef file,
                   unsigned line, const HirselLlvmRemarkDetails *details = nullptr) {
    if (!line || name.empty() || linkage.empty() || file.empty()) return;
    report(receiver, kind, name.data(), name.size(), linkage.data(), linkage.size(),
           file.data(), file.size(), line - 1, details);
}

inline void remark(SourceRemark report, void *receiver, RemarkKind kind,
                   const llvm::Instruction &instruction) {
    if (!report) return;
    const auto &loc = instruction.getDebugLoc();
    if (!loc || !loc.getLine()) return;
    if (auto *scope = loc->getScope()->getSubprogram())
        remark(report, receiver, kind, scope->getName(), scope->getLinkageName(),
               loc->getFilename(), loc.getLine());
}
}
#endif
