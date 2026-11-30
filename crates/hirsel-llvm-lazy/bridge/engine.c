// The CoreIR object's LLVM phase, with the same target, pipeline and probe
// settings as hirsel-llvm's direct Context/Module/TargetMachine path.
#include <llvm-c/Core.h>
#include <llvm-c/DebugInfo.h>
#include <llvm-c/IRReader.h>
#include <llvm-c/Support.h>
#include <llvm-c/Error.h>
#include <llvm-c/Target.h>
#include <llvm-c/TargetMachine.h>
#include <llvm-c/Transforms/PassBuilder.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <pthread.h>
#include "aggregate_phi.h"
#include "failure_edges.h"
#include "source_remark.h"
extern void hirsel_llvm_promote_step_window(void *module);
extern void hirsel_llvm_promote_development_slots(void *module);
extern void hirsel_llvm_inline_recursive_leaves(void *module);
extern void hirsel_llvm_inline_snapshot_calls(void *module);
extern void hirsel_llvm_share_cold_sites(void *module);
extern void hirsel_llvm_if_convert_guarded_checks(LLVMModuleRef module);
extern void hirsel_llvm_guard_copy_loops(void *module, void *machine);
extern void hirsel_llvm_configure_codegen(LLVMModuleRef module, LLVMBool frame_pointers, uint64_t frame_limit);
extern LLVMBool hirsel_llvm_emit_object(LLVMTargetMachineRef machine, LLVMModuleRef module,
                                       char **message, LLVMMemoryBufferRef *buffer);
extern void hirsel_llvm_align_release_functions(LLVMModuleRef module);
typedef void (*HirselLlvmCounterRangeReport)(void *, const char *, size_t, unsigned);
extern void hirsel_llvm_share_cold_step_sync(void *module, void *machine,
    HirselLlvmSourceRemark source, void *receiver);
extern LLVMBool hirsel_llvm_release_partition(LLVMModuleRef module);
extern LLVMErrorRef hirsel_llvm_optimize_release_partition(LLVMModuleRef module, LLVMTargetMachineRef machine,
    HirselLlvmSourceRemark source, void *receiver);
extern LLVMErrorRef hirsel_llvm_optimize_release(LLVMModuleRef module, LLVMTargetMachineRef machine,
    LLVMBool prune, LLVMBool prepay_steps, HirselLlvmCounterRangeReport report, HirselLlvmSourceRemark source, void *receiver,
    const uint8_t *lent, size_t lent_len);
extern LLVMErrorRef hirsel_llvm_specialize_release(LLVMModuleRef module, LLVMTargetMachineRef machine,
    LLVMBool has_lent);
extern LLVMErrorRef hirsel_llvm_drop_lent(LLVMModuleRef module, LLVMTargetMachineRef machine);
extern LLVMErrorRef hirsel_llvm_cleanup_release(LLVMModuleRef module, LLVMTargetMachineRef machine);
extern LLVMErrorRef hirsel_llvm_sweep_release(LLVMModuleRef module, LLVMTargetMachineRef machine);
extern LLVMErrorRef hirsel_llvm_growth_arms_back(LLVMModuleRef module, LLVMTargetMachineRef machine);

typedef struct { uint8_t *data; size_t len; uint8_t failed; } HirselLlvmOutput;
typedef struct { const uint8_t *data; size_t len; LLVMModuleRef module; } HirselLlvmUnit;
extern void *hirsel_llvm_composer(LLVMModuleRef module);
extern int hirsel_llvm_compose(void *composer, LLVMModuleRef unit);
extern void hirsel_llvm_composer_free(void *composer);
extern void hirsel_llvm_merge_glue(LLVMModuleRef module);
typedef int (*HirselLlvmReuse)(void *, const char *, size_t, const char *, size_t, const uint8_t *, size_t);
typedef void (*HirselLlvmDeliver)(void *, const uint8_t *, size_t);
typedef int (*HirselLlvmFindTail)(void *, const char *, size_t, const uint8_t *, size_t, const uint8_t **, size_t *);
typedef void (*HirselLlvmKeepTail)(void *, const char *, size_t, const uint8_t *, size_t, const uint8_t *, size_t,
                                   const uint8_t *, size_t);
extern void hirsel_llvm_release_tails(LLVMModuleRef module, LLVMTargetMachineRef machine, unsigned jobs,
    HirselLlvmFindTail find, HirselLlvmKeepTail keep, void *context);
typedef void (*HirselLlvmCode)(void *, const char *, size_t, int, const uint8_t *, size_t);
extern int hirsel_llvm_emit_parts(LLVMModuleRef module, LLVMTargetMachineRef machine, unsigned jobs,
    HirselLlvmReuse reuse, HirselLlvmDeliver deliver, void *context, size_t lend_limit,
    const char *own, HirselLlvmDeliver lend, HirselLlvmCode code, char **error);
extern int hirsel_llvm_generate_parts(LLVMTargetMachineRef machine, const uint8_t *const *codes,
    const size_t *lens, size_t count, unsigned jobs, HirselLlvmDeliver deliver, void *context, char **error);
extern _Noreturn void hirsel_llvm_allocation_failed(const char *what);
static pthread_once_t initialized = PTHREAD_ONCE_INIT;
static void initialize(void) {
    // Dense control flow leaves many copies of the same rematerializable
    // register. Batch its live-interval updates before the coalescer visits
    // every copy separately.
    // Hirsel's debug info is line rows only; it emits no variable records.
    // Instruction-referencing variable locations still run a machine-location
    // dataflow over every block and stack slot for them. The DBG_VALUE-based
    // tracker has nothing to do without variable records.
    const char *options[] = {"hirsel", "-late-remat-update-threshold=16",
        "-experimental-debug-variable-locations=false"};
    LLVMParseCommandLineOptions(3, options, NULL);
    LLVMInitializeX86TargetInfo(); LLVMInitializeX86Target();
    LLVMInitializeX86TargetMC(); LLVMInitializeX86AsmPrinter();
    LLVMInitializeX86AsmParser();
    LLVMInitializeAArch64TargetInfo(); LLVMInitializeAArch64Target();
    LLVMInitializeAArch64TargetMC(); LLVMInitializeAArch64AsmPrinter();
}
static void copy(HirselLlvmOutput *out, const void *data, size_t len, uint8_t failed) {
    out->data = malloc(len ? len : 1);
    if (!out->data) hirsel_llvm_allocation_failed("Engine output allocation failed");
    memcpy(out->data, data, len); out->len = len; out->failed = failed;
}
static void error(HirselLlvmOutput *out, const char *message) {
    copy(out, message, strlen(message), 1);
}
extern int hirsel_llvm_join_lent(const HirselLlvmUnit *, size_t, HirselLlvmDeliver, void *, char **);

static void deliver_bytes(void *out, const uint8_t *data, size_t len) {
    copy(out, data, len, 0);
}

__attribute__((visibility("default")))
void hirsel_llvm_join_lent_v1(const HirselLlvmUnit *units, size_t count, HirselLlvmOutput *out) {
    char *message = NULL;
    if (hirsel_llvm_join_lent(units, count, deliver_bytes, out, &message)) {
        error(out, message);
        free(message);
    }
}

__attribute__((visibility("default")))
void hirsel_llvm_output_free_v1(uint8_t *data) { free(data); }

// Private ABI workers still own source-independent debug scopes. Their callers
// and inlined bodies keep ordinary LLVM locations; generated instructions use 0.
static LLVMMetadataRef worker_scope(LLVMModuleRef module,
                                   LLVMDIBuilderRef *debug, LLVMValueRef function,
                                   LLVMMetadataRef original) {
    if (!original) return NULL;
    LLVMMetadataRef file = LLVMDIScopeGetFile(original);
    if (!*debug) {
        *debug = LLVMCreateDIBuilder(module);
        LLVMDIBuilderCreateCompileUnit(*debug, LLVMDWARFSourceLanguageRust, file,
            "Hirsel", 6, 1, "", 0, 0, "", 0, LLVMDWARFEmissionFull, 0, 1, 0, "", 0, "", 0);
    }
    unsigned name_len;
    size_t linkage_len;
    const char *name = LLVMDIFileGetFilename(file, &name_len);
    const char *linkage = LLVMGetValueName2(function, &linkage_len);
    unsigned line = LLVMDISubprogramGetLine(original);
    LLVMMetadataRef type = LLVMDIBuilderCreateSubroutineType(*debug, file, NULL, 0, LLVMDIFlagZero);
    LLVMMetadataRef scope = LLVMDIBuilderCreateFunction(*debug, file, name, name_len,
        linkage, linkage_len, file, line, type, 1, 1, line, LLVMDIFlagZero, 1);
    LLVMSetSubprogram(function, scope);
    return scope;
}

static LLVMMetadataRef worker_location(LLVMDIBuilderRef debug, LLVMContextRef context,
                                      LLVMMetadataRef location, LLVMMetadataRef scope) {
    if (!location) return NULL;
    LLVMMetadataRef at = LLVMDILocationGetInlinedAt(location);
    LLVMMetadataRef source_scope = LLVMDILocationGetScope(location);
    if (at) at = worker_location(debug, context, at, scope);
    else {
        LLVMMetadataRef file = LLVMDIScopeGetFile(source_scope);
        source_scope = file == LLVMDIScopeGetFile(scope) ? scope
            : LLVMDIBuilderCreateLexicalBlockFile(debug, scope, file, 0);
    }
    return LLVMDIBuilderCreateDebugLocation(context, LLVMDILocationGetLine(location),
        LLVMDILocationGetColumn(location), source_scope, at);
}

static void finish_worker_debug(LLVMDIBuilderRef debug) {
    if (debug) { LLVMDIBuilderFinalize(debug); LLVMDisposeDIBuilder(debug); }
}
// The parameters a function marks "hirsel-carriers" = "I:K[:N],...": LLVM parameter
// I points to a sequence header (data pointer, length, capacity) lent as K, where
// `m` (mut or take) comes back and `v` (view) does not. N, when present, is the
// exclusive bound of its length and capacity words (FORM #113's `!range`).
#define MAX_CARRIERS 8
typedef struct { unsigned index; char kind; uint64_t bound; } Carrier;
static unsigned carriers_of(LLVMValueRef f, Carrier *out) {
    LLVMAttributeRef marker = LLVMGetStringAttributeAtIndex(f, LLVMAttributeFunctionIndex,
        "hirsel-carriers", 15);
    if (!marker) return 0;
    unsigned len, n = 0, field = 0;
    uint64_t number = 0;
    const char *text = LLVMGetStringAttributeValue(marker, &len);
    for (unsigned i = 0; i <= len && n < MAX_CARRIERS; ++i) {
        char c = i < len ? text[i] : ',';
        if (c >= '0' && c <= '9') number = number * 10 + (uint64_t)(c - '0');
        else if (c == 'm' || c == 'v') out[n].kind = c;
        else if (c == ':') {
            if (field == 0) { out[n].index = (unsigned)number; out[n].bound = 0; }
            number = 0; ++field;
        } else if (c == ',') {
            if (field == 2) out[n].bound = number;
            if (field) ++n;
            number = 0; field = 0;
        }
    }
    return n;
}
static void set_carriers(LLVMContextRef context, LLVMValueRef f, const Carrier *cs, unsigned n) {
    char text[MAX_CARRIERS * 40];
    int at = 0;
    for (unsigned i = 0; i < n; ++i) {
        at += snprintf(text + at, sizeof(text) - (size_t)at, "%s%u:%c", i ? "," : "",
                       cs[i].index, cs[i].kind);
        if (cs[i].bound)
            at += snprintf(text + at, sizeof(text) - (size_t)at, ":%llu",
                           (unsigned long long)cs[i].bound);
    }
    LLVMRemoveStringAttributeAtIndex(f, LLVMAttributeFunctionIndex, "hirsel-carriers", 15);
    if (n) LLVMAddAttributeAtIndex(f, LLVMAttributeFunctionIndex,
        LLVMCreateStringAttribute(context, "hirsel-carriers", 15, text, (unsigned)at));
}
static unsigned direct_calls(LLVMValueRef f, LLVMValueRef **out) {
    unsigned calls = 0;
    for (LLVMUseRef use = LLVMGetFirstUse(f); use; use = LLVMGetNextUse(use)) {
        LLVMValueRef call = LLVMGetUser(use);
        if (LLVMIsACallInst(call) && LLVMGetCalledValue(call) == f &&
            LLVMGetOperandUse(call, LLVMGetNumOperands(call)-1) == use) ++calls;
    }
    if (!calls) return 0;
    *out = malloc(calls * sizeof(**out));
    unsigned at = 0;
    for (LLVMUseRef use = LLVMGetFirstUse(f); use; use = LLVMGetNextUse(use)) {
        LLVMValueRef call = LLVMGetUser(use);
        if (LLVMIsACallInst(call) && LLVMGetCalledValue(call) == f &&
            LLVMGetOperandUse(call, LLVMGetNumOperands(call)-1) == use) (*out)[at++] = call;
    }
    return calls;
}
static unsigned return_words(LLVMTypeRef t) {
    switch (LLVMGetTypeKind(t)) {
    case LLVMVoidTypeKind: return 0;
    case LLVMStructTypeKind: {
        unsigned n = 0;
        for (unsigned i = 0, c = LLVMCountStructElementTypes(t); i < c; ++i)
            n += return_words(LLVMStructGetTypeAtIndex(t, i));
        return n;
    }
    case LLVMArrayTypeKind: return 99;
    default: return 1;
    }
}

// The attributes `f` gives its index `from` (a parameter's is its number plus
// one, the result's LLVMAttributeReturnIndex), added at index `to` of `target`:
// a call site's when `site`, else a function's.
static void copy_attributes(LLVMValueRef f, unsigned from, LLVMValueRef target, unsigned to,
                            int site) {
    unsigned na = LLVMGetAttributeCountAtIndex(f, from);
    LLVMAttributeRef *attrs = malloc((na + 1) * sizeof(*attrs));
    LLVMGetAttributesAtIndex(f, from, attrs);
    for (unsigned j = 0; j < na; ++j) {
        if (site) LLVMAddCallSiteAttribute(target, to, attrs[j]);
        else LLVMAddAttributeAtIndex(target, to, attrs[j]);
    }
    free(attrs);
}

// One call of a carrier twin: each carried header's words are loaded from its
// pointer, and a `mut` header's words are stored back before anything reads the
// call's status. Returns the call's original result (or the call when void).
static LLVMValueRef call_twin(LLVMBuilderRef builder, LLVMContextRef context,
                              LLVMValueRef twin, LLVMTypeRef new_ty, LLVMValueRef *args,
                              unsigned count, const int *carried, const uint64_t *bounds,
                              unsigned outs, int has_ret, LLVMValueRef *new_args, unsigned np) {
    LLVMTypeRef i64 = LLVMInt64TypeInContext(context), i8 = LLVMInt8TypeInContext(context);
    LLVMTypeRef word_ty[3] = {LLVMPointerTypeInContext(context, 0), i64, i64};
    LLVMValueRef back[MAX_CARRIERS];
    unsigned nb = 0, a = 0;
    for (unsigned i = 0; i < count; ++i) {
        if (!carried[i]) { new_args[a++] = args[i]; continue; }
        for (unsigned w = 0; w < 3; ++w) {
            LLVMValueRef offset = LLVMConstInt(i64, w * 8, 0);
            LLVMValueRef p = LLVMBuildGEP2(builder, i8, args[i], &offset, 1, "at");
            LLVMValueRef word = LLVMBuildLoad2(builder, word_ty[w], p, "word");
            LLVMSetAlignment(word, 1);
            if (w && bounds[i]) {
                LLVMValueRef ends[2] = {LLVMConstInt(i64, 0, 0), LLVMConstInt(i64, bounds[i], 0)};
                LLVMSetMetadata(word, LLVMGetMDKindIDInContext(context, "range", 5),
                    LLVMMDNodeInContext(context, ends, 2));
            }
            new_args[a++] = word;
        }
        if (carried[i] == 'm') back[nb++] = args[i];
    }
    LLVMValueRef r = LLVMBuildCall2(builder, new_ty, twin, new_args, np, "");
    LLVMSetInstructionCallConv(r, LLVMGetFunctionCallConv(twin));
    // The call states the twin's parameter ABI (extensions, `sret`, word
    // ranges), and its result's while the result is the definition's.
    for (unsigned j = 0; j < np; ++j) copy_attributes(twin, j + 1, r, j + 1, 1);
    if (!outs) copy_attributes(twin, LLVMAttributeReturnIndex, r, LLVMAttributeReturnIndex, 1);
    if (!outs) return r;
    unsigned at = has_ret ? 1 : 0;
    for (unsigned b = 0; b < nb; ++b)
        for (unsigned w = 0; w < 3; ++w) {
            LLVMValueRef offset = LLVMConstInt(i64, w * 8, 0);
            LLVMValueRef p = LLVMBuildGEP2(builder, i8, back[b], &offset, 1, "at");
            LLVMValueRef s = LLVMBuildStore(builder, LLVMBuildExtractValue(builder, r, at++, "word"), p);
            LLVMSetAlignment(s, 1);
        }
    return has_ret ? LLVMBuildExtractValue(builder, r, 0, "inner") : r;
}

// Short carriers as words on cold edges. A call the front marked cold (the
// growth path) passes each marked sequence header as its three words, and a
// `mut` header comes back in the result, so the caller never takes its
// header's address for the call and the header stays in registers on the hot
// path. The cold edge calls a twin that holds the words in its own place for
// the definition, which keeps its body and its pointer ABI for every other
// call. The twin loads the words back after the call whatever its status, and
// the caller stores them before it tests the status: both edges see the
// callee's final header. A loan is exclusive or frozen for the whole call
// (OWN-11), so no other path observes the place while its words travel.
// `convention` and `registers` are the target's twin calling convention and how
// many words a twin returns. On x86-64 and AArch64 twins use preserve_most: the
// cold callee saves the registers the caller keeps live, so the hot path holds
// its values across the growth call and the cost sits in the twin. A twin
// returns up to four words, in registers on AArch64; on x86-64 three come back
// in registers and four come back through a caller slot.
static void register_carriers(LLVMModuleRef module, LLVMContextRef context,
                              LLVMCallConv convention, unsigned registers, int partition) {
    LLVMBuilderRef builder = LLVMCreateBuilderInContext(context);
    LLVMDIBuilderRef debug = NULL;
    LLVMTypeRef i64 = LLVMInt64TypeInContext(context), i8 = LLVMInt8TypeInContext(context);
    LLVMTypeRef pointer = LLVMPointerTypeInContext(context, 0);
    LLVMTypeRef word_ty[3] = {pointer, i64, i64};
    unsigned cold = LLVMGetEnumAttributeKindForName("cold", 4);
    unsigned sret = LLVMGetEnumAttributeKindForName("sret", 4);
    LLVMValueRef last = LLVMGetLastFunction(module);
    for (LLVMValueRef f = LLVMGetFirstFunction(module); f;) {
        LLVMValueRef next = f == last ? NULL : LLVMGetNextFunction(f);
        Carrier cs[MAX_CARRIERS];
        unsigned n = carriers_of(f, cs);
        LLVMLinkage linkage = LLVMGetLinkage(f);
        unsigned count = LLVMCountParams(f);
        set_carriers(context, f, cs, 0);
        // In a release partition, a hidden function is the program's own
        // body, this partition's or another's (declared here).
        int own = linkage == LLVMInternalLinkage || linkage == LLVMPrivateLinkage;
        int shared = partition && LLVMGetVisibility(f) == LLVMHiddenVisibility;
        if (!n || count > 64 || !(own || shared) || (!shared && !LLVMCountBasicBlocks(f))) {
            f = next;
            continue;
        }
        LLVMTypeRef old_ty = LLVMGlobalGetValueType(f), old_ret = LLVMGetReturnType(old_ty);
        // A `mut` header comes back only within the return registers, and
        // never from a function whose result already travels by `sret`.
        unsigned regs = return_words(old_ret);
        for (unsigned i = 0; i < count; ++i)
            if (LLVMGetEnumAttributeAtIndex(f, i + 1, sret)) regs = 99;
        unsigned kept = 0;
        for (unsigned i = 0; i < n; ++i) {
            if (cs[i].kind == 'm') {
                if (regs + 3 > registers) continue;
                regs += 3;
            }
            if (cs[i].index < count &&
                LLVMGetTypeKind(LLVMTypeOf(LLVMGetParam(f, cs[i].index))) == LLVMPointerTypeKind &&
                LLVMGetEnumAttributeAtIndex(f, cs[i].index + 1, sret) == NULL)
                cs[kept++] = cs[i];
        }
        n = kept;
        LLVMValueRef *sites = NULL;
        unsigned calls = n ? direct_calls(f, &sites) : 0, edges = 0;
        for (unsigned k = 0; k < calls; ++k)
            if (LLVMGetCallSiteEnumAttribute(sites[k], LLVMAttributeFunctionIndex, cold))
                sites[edges++] = sites[k];
        if (!edges) { free(sites); f = next; continue; }
        int carried[64] = {0};
        uint64_t bounds[64] = {0};
        unsigned outs = 0;
        for (unsigned i = 0; i < n; ++i) {
            carried[cs[i].index] = cs[i].kind;
            bounds[cs[i].index] = cs[i].bound;
            outs += cs[i].kind == 'm';
        }
        // Twin parameters: each carried pointer becomes three words.
        LLVMTypeRef *old_params = malloc(count * sizeof(*old_params));
        LLVMGetParamTypes(old_ty, old_params);
        LLVMTypeRef *params = malloc((count + 2 * n) * sizeof(*params));
        unsigned np = 0;
        for (unsigned i = 0; i < count; ++i) {
            if (carried[i]) for (unsigned w = 0; w < 3; ++w) params[np++] = word_ty[w];
            else params[np++] = old_params[i];
        }
        int has_ret = LLVMGetTypeKind(old_ret) != LLVMVoidTypeKind;
        LLVMTypeRef result = old_ret;
        if (outs) {
            LLVMTypeRef fields[1 + 3 * MAX_CARRIERS];
            unsigned nf = 0;
            if (has_ret) fields[nf++] = old_ret;
            for (unsigned k = 0; k < outs; ++k)
                for (unsigned w = 0; w < 3; ++w) fields[nf++] = word_ty[w];
            result = LLVMStructTypeInContext(context, fields, nf, 0);
        }
        LLVMTypeRef new_ty = LLVMFunctionType(result, params, np, 0);
        size_t len;
        const char *name = LLVMGetValueName2(f, &len);
        char *label = malloc(len + 8); memcpy(label, name, len); strcpy(label + len, ".words");
        LLVMValueRef twin = LLVMAddFunction(module, label, new_ty); free(label);
        LLVMSetLinkage(twin, LLVMInternalLinkage);
        LLVMSetFunctionCallConv(twin, convention);
        LLVMAddAttributeAtIndex(twin, LLVMAttributeFunctionIndex,
            LLVMCreateEnumAttribute(context, cold, 0));
        // The twin's words: lengths keep their bound; other parameters keep
        // the definition's attributes.
        unsigned range = LLVMGetEnumAttributeKindForName("range", 5), at = 0;
        for (unsigned i = 0; i < count; ++i) {
            if (!carried[i]) {
                copy_attributes(f, i + 1, twin, ++at, 0);
                continue;
            }
            for (unsigned w = 1; w < 3 && bounds[i]; ++w) {
                uint64_t low = 0, high = bounds[i];
                LLVMAddAttributeAtIndex(twin, at + w + 1,
                    LLVMCreateConstantRangeAttribute(context, range, 64, &low, &high));
            }
            at += 3;
        }
        if (!outs) copy_attributes(f, LLVMAttributeReturnIndex, twin, LLVMAttributeReturnIndex, 0);
        // The twin's body: the words into fresh places, the definition's call,
        // the `mut` words back out.
        LLVMMetadataRef scope = worker_scope(module, &debug, twin, LLVMGetSubprogram(f));
        LLVMPositionBuilderAtEnd(builder, LLVMAppendBasicBlockInContext(context, twin, "entry"));
        LLVMSetCurrentDebugLocation2(builder, scope
            ? LLVMDIBuilderCreateDebugLocation(context, 0, 0, scope, NULL) : NULL);
        LLVMTypeRef header = LLVMArrayType2(i8, 24);
        LLVMValueRef *args = malloc(count * sizeof(*args));
        LLVMValueRef places[MAX_CARRIERS];
        unsigned a = 0, nplace = 0;
        for (unsigned i = 0; i < count; ++i) {
            if (!carried[i]) { args[i] = LLVMGetParam(twin, a++); continue; }
            LLVMValueRef place = LLVMBuildAlloca(builder, header, "carrier");
            LLVMSetAlignment(place, 8);
            for (unsigned w = 0; w < 3; ++w) {
                LLVMValueRef offset = LLVMConstInt(i64, w * 8, 0);
                LLVMValueRef p = LLVMBuildGEP2(builder, i8, place, &offset, 1, "at");
                LLVMValueRef s = LLVMBuildStore(builder, LLVMGetParam(twin, a++), p);
                LLVMSetAlignment(s, 8);
            }
            args[i] = place;
            if (carried[i] == 'm') places[nplace++] = place;
        }
        LLVMValueRef inner = LLVMBuildCall2(builder, old_ty, f, args, count, "");
        LLVMSetInstructionCallConv(inner, LLVMGetFunctionCallConv(f));
        // The call states the definition's parameter and result ABI; a carried
        // parameter is the twin's own place, which meets its pointer facts.
        for (unsigned i = 0; i < count; ++i) copy_attributes(f, i + 1, inner, i + 1, 1);
        copy_attributes(f, LLVMAttributeReturnIndex, inner, LLVMAttributeReturnIndex, 1);
        // A call's tail kind starts as none, and LLVM marks no call `tail` that
        // is passed a caller's alloca, so the copy-back reads the places after f.
        if (!outs) {
            if (has_ret) LLVMBuildRet(builder, inner); else LLVMBuildRetVoid(builder);
        } else {
            LLVMValueRef output = LLVMGetPoison(result);
            unsigned slot = 0;
            if (has_ret) output = LLVMBuildInsertValue(builder, output, inner, slot++, "output");
            for (unsigned k = 0; k < nplace; ++k)
                for (unsigned w = 0; w < 3; ++w) {
                    LLVMValueRef offset = LLVMConstInt(i64, w * 8, 0);
                    LLVMValueRef p = LLVMBuildGEP2(builder, i8, places[k], &offset, 1, "at");
                    LLVMValueRef x = LLVMBuildLoad2(builder, word_ty[w], p, "word");
                    LLVMSetAlignment(x, 8);
                    output = LLVMBuildInsertValue(builder, output, x, slot++, "output");
                }
            LLVMBuildRet(builder, output);
        }
        // Each cold call: the caller's header words in, `mut` words back out.
        LLVMValueRef *new_args = malloc(np * sizeof(*new_args));
        for (unsigned k = 0; k < edges; ++k) {
            LLVMValueRef old_call = sites[k];
            LLVMPositionBuilderBefore(builder, old_call);
            LLVMSetCurrentDebugLocation2(builder, LLVMInstructionGetDebugLoc(old_call));
            for (unsigned i = 0; i < count; ++i) args[i] = LLVMGetArgOperand(old_call, i);
            LLVMValueRef r = call_twin(builder, context, twin, new_ty, args, count, carried,
                bounds, outs, has_ret, new_args, np);
            // The call's own hints (cold, noinline) stay on it.
            unsigned na = LLVMGetCallSiteAttributeCount(old_call, LLVMAttributeFunctionIndex);
            LLVMAttributeRef *attrs = malloc((na + 1) * sizeof(*attrs));
            LLVMGetCallSiteAttributes(old_call, LLVMAttributeFunctionIndex, attrs);
            for (unsigned j = 0; j < na; ++j) LLVMAddCallSiteAttribute(LLVMIsACallInst(r)
                ? r : LLVMGetOperand(r, 0), LLVMAttributeFunctionIndex, attrs[j]);
            free(attrs);
            if (has_ret) LLVMReplaceAllUsesWith(old_call, r);
            LLVMInstructionEraseFromParent(old_call);
        }
        free(new_args); free(args); free(params); free(old_params); free(sites);
        f = next;
    }
    finish_worker_debug(debug);
    LLVMDisposeBuilder(builder);
}

// A unit's public bodies: its root and the bodies it carries, which every unit
// that carries one defines weak by its code identity.
static int public_body(LLVMValueRef f) {
    LLVMLinkage linkage = LLVMGetLinkage(f);
    return LLVMCountBasicBlocks(f) && (linkage == LLVMExternalLinkage || linkage == LLVMWeakODRLinkage);
}

// The pinned LLVM's machine for `triple`, optimizing when `speed`, or NULL
// with `out` holding the error.
static LLVMTargetMachineRef target_machine(const char *triple, const char *cpu, const char *features,
                                           uint8_t speed, HirselLlvmOutput *out) {
    unsigned major, minor, patch;
    LLVMGetVersion(&major, &minor, &patch);
    if (major != 23 || minor != 1 || patch != 5) {
        error(out, "LLVM component requires pinned LLVM 23.1.5"); return NULL;
    }
    pthread_once(&initialized, initialize);
    LLVMTargetRef target = NULL;
    char *message = NULL;
    if (LLVMGetTargetFromTriple(triple, &target, &message)) {
        error(out, message); LLVMDisposeMessage(message); return NULL;
    }
    LLVMTargetMachineRef machine = LLVMCreateTargetMachine(target, triple, cpu, features,
        speed ? LLVMCodeGenLevelAggressive : LLVMCodeGenLevelNone, LLVMRelocPIC, LLVMCodeModelDefault);
    if (!machine) error(out, "LLVM could not create the target machine");
    return machine;
}

static void emit_program(const HirselLlvmUnit *units, size_t count,
                          const char *const *exports, size_t export_count,
                          uint8_t speed, uint64_t frame_limit, const char *triple, const char *cpu,
                          const char *features, unsigned jobs,
                          HirselLlvmFindTail find, HirselLlvmKeepTail keep,
                          HirselLlvmReuse reuse, HirselLlvmDeliver deliver,
                          HirselLlvmCounterRangeReport report, HirselLlvmSourceRemark source, void *receiver,
                          const uint8_t *lent, size_t lent_len, size_t lend_limit, const char *own,
                          HirselLlvmDeliver lend, HirselLlvmCode code, HirselLlvmOutput *out) {
    LLVMTargetMachineRef machine = target_machine(triple, cpu, features, speed, out);
    if (!machine) return;
    char *message = NULL;
    LLVMContextRef context = NULL;
    int own_context = 1, discard_names = 0;
    for (size_t i = 0; i < count; ++i) if (units[i].module) { context = LLVMGetModuleContext(units[i].module); own_context = 0; break; }
    if (!context) context = LLVMContextCreate();
    // Standalone emission keeps the original module and symbol order exactly.
    // Release composition goes through the linker, which may reorder globals.
    int standalone = count == 1 && !export_count;
    LLVMModuleRef module = standalone ? NULL : LLVMModuleCreateWithNameInContext("hirsel-core", context);
    void *composer = standalone ? NULL : hirsel_llvm_composer(module);
    LLVMMemoryBufferRef buffer = NULL;
    int failed;
    for (size_t i = 0; i < count; ++i) {
        LLVMModuleRef unit = units[i].module;
        if (unit) {
            if (LLVMGetModuleContext(unit) != context) {
                error(out, "LLVM modules use different contexts");
                goto done;
            }
            failed = 0;
        } else {
        buffer = LLVMCreateMemoryBufferWithMemoryRangeCopy((const char*)units[i].data, units[i].len, "hirsel-core");
        failed = LLVMParseIRInContext2(context, buffer, &unit, &message);
        LLVMDisposeMemoryBuffer(buffer);
        }
        if (failed || !unit) { error(out, message); LLVMDisposeMessage(message); goto done; }
        // The linker resolves each unit's instance-named declarations and
        // renames its private statics/helpers. It consumes the source module.
        if (standalone) module = unit;
        else if (hirsel_llvm_compose(composer, unit)) { error(out, "LLVM module composition failed"); goto done; }
    }
    hirsel_llvm_composer_free(composer);
    composer = NULL;
    // Local value names only label printed IR. Every unit is parsed, so the
    // optimizer and code generator stop naming the values they create.
    discard_names = !standalone && !LLVMContextShouldDiscardValueNames(context);
    if (discard_names) LLVMContextSetDiscardValueNames(context, 1);
    // A release partition's bodies are the program's alone, as a whole
    // unit's are once internal, but its other partitions call them by name:
    // they stay global and hidden.
    int partition = hirsel_llvm_release_partition(module);
    if (export_count) {
        for (LLVMValueRef f = LLVMGetFirstFunction(module); f; f = LLVMGetNextFunction(f)) {
            // A partition declares the bodies it calls in the others hidden;
            // an exported one keeps the default visibility it is defined with.
            int declared = partition && LLVMIsDeclaration(f) &&
                LLVMGetVisibility(f) == LLVMHiddenVisibility;
            if (!declared && !public_body(f)) continue;
            size_t len;
            const char *name = LLVMGetValueName2(f, &len);
            int exported = 0;
            for (size_t i = 0; i < export_count; ++i)
                if (strlen(exports[i]) == len && !memcmp(name, exports[i], len)) exported = 1;
            if (declared) {
                if (exported) LLVMSetVisibility(f, LLVMDefaultVisibility);
            } else if (!exported) {
                if (partition) LLVMSetVisibility(f, LLVMHiddenVisibility);
                else LLVMSetLinkage(f, LLVMInternalLinkage);
            }
        }
    }
    if (speed && export_count) {
        hirsel_llvm_merge_glue(module);
        int x86 = !strncmp(triple, "x86_64", 6), arm = !strncmp(triple, "aarch64", 7) ||
            !strncmp(triple, "arm64", 5);
        register_carriers(module, context, x86 || arm ? LLVMPreserveMostCallConv : LLVMFastCallConv,
            x86 || arm ? 4 : 2, partition);
    }
    LLVMSetTarget(module, triple);
    LLVMTargetDataRef layout = LLVMCreateTargetDataLayout(machine);
    LLVMSetModuleDataLayout(module, layout); LLVMDisposeTargetData(layout);
    LLVMErrorRef e = LLVMErrorSuccess;
    // A library (`lend`) is optimised whole however large: every program
    // runs its code and inlines its lent bodies, and it is lowered once.
    if (speed && !lend && partition) {
        e = hirsel_llvm_optimize_release_partition(module, machine, source, receiver);
    } else if (speed) {
        unsigned hint = LLVMGetEnumAttributeKindForName("inlinehint", 10);
        unsigned never = LLVMGetEnumAttributeKindForName("noinline", 8);
        // A `noinline` definition (a `cold fn`, LANG-8) takes no hint.
        for (LLVMValueRef f = LLVMGetFirstFunction(module); f; f = LLVMGetNextFunction(f))
            if (LLVMCountBasicBlocks(f)
                && !LLVMGetEnumAttributeAtIndex(f, LLVMAttributeFunctionIndex, never))
                LLVMAddAttributeAtIndex(f, LLVMAttributeFunctionIndex,
                    LLVMCreateEnumAttribute(context, hint, 0));
        // The optimizer infers nonrecursive cleanup attributes after argument
        // promotion. Revisit those arguments, then expose their local
        // carrier values and fold checks implied by the caller's room test.
        hirsel_llvm_inline_snapshot_calls(module);
        LLVMValueRef refill = LLVMGetNamedFunction(module, "hirsel_core_step_out");
        e = hirsel_llvm_optimize_release(module, machine, export_count != 0,
                                        refill && LLVMGetFirstUse(refill), report, source, receiver,
                                        lent, lent_len);
        if (!e) e = hirsel_llvm_specialize_release(module, machine, lent_len != 0);
        if (!e) {
            hirsel_llvm_inline_recursive_leaves(module);
            hirsel_llvm_guard_copy_loops(module, machine);
            hirsel_llvm_promote_step_window(module);
            if (lent_len) e = hirsel_llvm_drop_lent(module, machine);
        }
        if (!e) {
            hirsel_scalarize_aggregate_phis(module, context);
            e = hirsel_llvm_cleanup_release(module, machine);
        }
        if (!e) {
            // Each definition's tail, held per definition by the caller.
            hirsel_llvm_release_tails(module, machine, jobs, export_count ? find : NULL, keep, receiver);
            e = hirsel_llvm_sweep_release(module, machine);
        }
        if (!e) {
            hirsel_llvm_if_convert_guarded_checks(module);
            hirsel_llvm_share_cold_sites(module);
            hirsel_cold_failure_edges(module, context);
            hirsel_llvm_share_cold_step_sync(module, machine, source, receiver);
            e = hirsel_llvm_growth_arms_back(module, machine);
        }
    }
    if (e) {
        char *text = LLVMGetErrorMessage(e); error(out, text);
        LLVMDisposeErrorMessage(text); goto done;
    }
    if (speed) hirsel_llvm_align_release_functions(module);
    if (!speed) hirsel_llvm_promote_development_slots(module);
#ifdef HIRSEL_PROFILE_FRAME_POINTERS
    hirsel_llvm_configure_codegen(module, 1, frame_limit);
#else
    hirsel_llvm_configure_codegen(module, 0, frame_limit);
#endif
    buffer = NULL; message = NULL;
    // A program is keyed in parts, one per definition, and what no caller
    // holds is generated per part on `jobs` threads, or with `jobs` 0 as one
    // object to cut per part; a standalone module, which keeps its order, as
    // one object.
    if (export_count) failed = hirsel_llvm_emit_parts(module, machine, jobs, reuse, deliver, receiver,
                                                      lend_limit, own, lend, code, &message);
    else {
        failed = hirsel_llvm_emit_object(machine, module, &message, &buffer);
        if (!failed && buffer) {
            if (deliver) deliver(receiver, (const uint8_t *)LLVMGetBufferStart(buffer), LLVMGetBufferSize(buffer));
            else copy(out, LLVMGetBufferStart(buffer), LLVMGetBufferSize(buffer), 0);
            LLVMDisposeMemoryBuffer(buffer);
        }
    }
    if (failed) error(out, message ? message : "LLVM object emission failed");
    else if (deliver) copy(out, "", 0, 0);
    if (message) LLVMDisposeMessage(message);
done:
    if (composer) hirsel_llvm_composer_free(composer);
    if (module) LLVMDisposeModule(module);
    // A caller's context parses text units again in its next program.
    if (discard_names && !own_context) LLVMContextSetDiscardValueNames(context, 0);
    if (own_context) LLVMContextDispose(context); LLVMDisposeTargetMachine(machine);
}
// Emit units as parts (exports given) or as one standalone object: `find`
// is asked for each definition's release tail and `keep` gets each one run,
// `reuse` is asked first for each part, `deliver` gets each missed part's object on
// `jobs` threads, or with `jobs` 0 the one object generated, if any, and `out`
// is empty or holds the error. `lent` is a library's bodies (`lend` of an
// earlier program), offered to the optimizer's inliner and then dropped; with
// `lend`, this program is such a library, and `lend` gets its bodies of up to
// `lend_limit` instructions, local names suffixed with `own`. With `code`,
// no part is generated: `code` gets each part's name, whether its object
// defines the name strong, and its bitcode, which `hirsel_llvm_generate_v1`
// generates.
__attribute__((visibility("default")))
void hirsel_llvm_program_v13(const HirselLlvmUnit *units, size_t count,
                          const char *const *exports, size_t export_count,
                          uint8_t speed, uint64_t frame_limit, const char *triple, const char *cpu,
                          const char *features, unsigned jobs,
                          HirselLlvmFindTail find, HirselLlvmKeepTail keep,
                          HirselLlvmReuse reuse, HirselLlvmDeliver deliver,
                          HirselLlvmCounterRangeReport report, HirselLlvmSourceRemark source, void *receiver,
                          const uint8_t *lent, size_t lent_len, size_t lend_limit, const char *own,
                          HirselLlvmDeliver lend, HirselLlvmCode code, HirselLlvmOutput *out) {
    emit_program(units, count, exports, export_count, speed, frame_limit, triple, cpu, features, jobs, find, keep,
                 reuse, deliver, report, source, receiver, lent, lent_len, lend_limit, own, lend, code, out);
}

// Generate the `count` parts whose bitcode `parts` holds (`code` of a
// release program) for `triple` on up to `jobs` threads, as the program
// generates a part it does not defer: `deliver` gets each part's object, in
// order, and `out` is empty or holds the error.
__attribute__((visibility("default")))
void hirsel_llvm_generate_v1(const HirselLlvmUnit *parts, size_t count, const char *triple, const char *cpu,
                             const char *features, unsigned jobs, HirselLlvmDeliver deliver, void *receiver,
                             HirselLlvmOutput *out) {
    LLVMTargetMachineRef machine = target_machine(triple, cpu, features, 1, out);
    if (!machine) return;
    const uint8_t **codes = malloc(sizeof *codes * (count ? count : 1));
    size_t *lens = malloc(sizeof *lens * (count ? count : 1));
    if (!codes || !lens) { error(out, "out of memory"); goto done; }
    for (size_t i = 0; i < count; ++i) { codes[i] = parts[i].data; lens[i] = parts[i].len; }
    char *message = NULL;
    if (hirsel_llvm_generate_parts(machine, codes, lens, count, jobs, deliver, receiver, &message))
        error(out, message ? message : "LLVM object emission failed");
    else copy(out, "", 0, 0);
    free(message);
done:
    free(codes); free(lens);
    LLVMDisposeTargetMachine(machine);
}
__attribute__((visibility("default")))
void hirsel_llvm_compile_v3(const uint8_t *ir, size_t len, uint8_t speed, uint64_t frame_limit, const char *triple,
                           const char *cpu, const char *features, HirselLlvmOutput *out) {
    HirselLlvmUnit unit = { ir, len, NULL };
    emit_program(&unit, 1, NULL, 0, speed, frame_limit, triple, cpu, features, 0, NULL, NULL, NULL, NULL, NULL, NULL,
                 NULL, NULL, 0, 0, NULL, NULL, NULL, out);
}

extern const void *hirsel_llvm_no_folder_api(void);
__attribute__((visibility("default")))
const void *hirsel_llvm_builder_v2(void) { return hirsel_llvm_no_folder_api(); }

extern int hirsel_llvm_std_object_codec(const uint8_t *, size_t, size_t, HirselLlvmDeliver, void *, char **);

__attribute__((visibility("default")))
void hirsel_llvm_std_object_codec_v1(const uint8_t *data, size_t size, size_t decoded_size,
                                    HirselLlvmOutput *out) {
    char *message = NULL;
    if (hirsel_llvm_std_object_codec(data, size, decoded_size, deliver_bytes, out, &message)) {
        error(out, message);
        free(message);
    }
}
