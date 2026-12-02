#pragma once

#include <llvm-c/Error.h>
#include <llvm-c/TargetMachine.h>
#include <stdint.h>
#include "source_remark.h"

typedef void (*HirselLlvmCounterRangeReport)(void *, const char *, size_t, unsigned);
typedef void (*HirselLlvmRunTail)(LLVMModuleRef, LLVMTargetMachineRef, void *);

#ifdef __cplusplus
extern "C" {
#endif

LLVMTargetMachineRef hirsel_llvm_target_machine(const char *triple, const char *cpu,
    const char *features, LLVMBool speed, char **message);
LLVMErrorRef hirsel_llvm_run_release(LLVMModuleRef module, LLVMTargetMachineRef machine,
    LLVMBool prune, HirselLlvmCounterRangeReport report, HirselLlvmSourceRemark source,
    void *receiver, const uint8_t *lent, size_t lent_len, HirselLlvmRunTail tail, void *tail_request);
LLVMErrorRef hirsel_llvm_run_standalone_release(LLVMModuleRef module, LLVMTargetMachineRef machine);
LLVMBool hirsel_llvm_release_partition(LLVMModuleRef module);
LLVMErrorRef hirsel_llvm_optimize_release_partition(LLVMModuleRef module, LLVMTargetMachineRef machine,
    HirselLlvmSourceRemark source, void *receiver);
void hirsel_llvm_prepare_codegen(LLVMModuleRef module, LLVMBool speed, uint64_t frame_limit);
LLVMBool hirsel_llvm_emit_object(LLVMTargetMachineRef machine, LLVMModuleRef module,
    char **message, LLVMMemoryBufferRef *buffer);

#ifdef __cplusplus
}
#endif
