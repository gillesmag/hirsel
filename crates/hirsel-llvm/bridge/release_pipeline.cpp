#include <version>
#ifdef __GLIBC__
#if !__GLIBC_PREREQ(2, 30)
#undef _GLIBCXX_USE_PTHREAD_COND_CLOCKWAIT
#undef _GLIBCXX_USE_PTHREAD_MUTEX_CLOCKLOCK
#undef _GLIBCXX_USE_PTHREAD_RWLOCK_CLOCKLOCK
#endif
#endif

#include "aggregate_phi.h"
#include "context_register.h"
#include "counted_exit.h"
#include "counter_range.h"
#include "frame_bound.h"
#include "guarded_check.h"
#include "pass_cost.h"

#include <llvm-c/Core.h>
#include <llvm-c/TargetMachine.h>
#include <llvm/ADT/MapVector.h>
#include <llvm/ADT/ScopeExit.h>
#include <llvm/Analysis/CFG.h>
#include <llvm/Analysis/CGSCCPassManager.h>
#include <llvm/Analysis/InlineCost.h>
#include <llvm/Analysis/LoopInfo.h>
#include <llvm/Analysis/MemoryDependenceAnalysis.h>
#include <llvm/Analysis/MemorySSA.h>
#include <llvm/Analysis/ValueTracking.h>
#include <llvm/IR/DiagnosticHandler.h>
#include <llvm/IR/DiagnosticInfo.h>
#include <llvm/IR/Dominators.h>
#include <llvm/IR/InstIterator.h>
#include <llvm/IR/IntrinsicInst.h>
#include <llvm/IR/Instructions.h>
#include <llvm/IR/Module.h>
#include <llvm/IR/ValueHandle.h>
#include <llvm/Bitcode/BitcodeReader.h>
#include <llvm/Linker/Linker.h>
#include <llvm/Support/MemoryBuffer.h>
#include <llvm/Target/TargetMachine.h>
#include <llvm/Passes/PassBuilder.h>
#include <llvm/Passes/StandardInstrumentations.h>
#include <llvm/Transforms/IPO/AlwaysInliner.h>
#include <llvm/Transforms/IPO/ElimAvailExtern.h>
#include <llvm/Transforms/IPO/GlobalDCE.h>
#include <llvm/Transforms/IPO/Inliner.h>
#include <llvm/Analysis/AssumptionCache.h>
#include <llvm/Analysis/CaptureTracking.h>
#include <llvm/IR/MDBuilder.h>
#include <llvm/Analysis/OptimizationRemarkEmitter.h>
#include <llvm/Analysis/ScalarEvolution.h>
#include <llvm/Analysis/ScalarEvolutionExpressions.h>
#include <llvm/Analysis/TargetTransformInfo.h>
#include <llvm/Transforms/InstCombine/InstCombine.h>
#include <llvm/Transforms/Scalar/LICM.h>
#include <llvm/Transforms/Scalar/LoopPassManager.h>
#include <llvm/Transforms/Scalar/LoopUnrollPass.h>
#include <llvm/Transforms/Utils/LoopPeel.h>
#include <llvm/Transforms/Utils/LoopSimplify.h>
#include <llvm/Transforms/Utils/LoopUtils.h>
#include <llvm/Transforms/Utils/UnrollLoop.h>
#include <llvm/Transforms/Scalar/SROA.h>
#include <llvm/Transforms/Scalar/SimpleLoopUnswitch.h>
#include <llvm/Transforms/Utils/Cloning.h>
#include <llvm/Transforms/Utils/Local.h>
#include <llvm/Transforms/Utils/SSAUpdater.h>
#include <llvm/Transforms/Utils/ExtraPassManager.h>
#include <llvm/Transforms/Vectorize/VectorCombine.h>

using namespace llvm;

extern "C" void hirsel_llvm_prepay_step_trees(void *module);
extern "C" void hirsel_llvm_promote_step_window_only(void *module);
extern "C" void hirsel_llvm_note_tail_change(LLVMValueRef function);
extern "C" LLVMBool hirsel_llvm_defer_specialized_unroll(LLVMValueRef function);
extern "C" LLVMBool hirsel_llvm_resume_deferred_unroll(LLVMValueRef function);

namespace {

void limit_recursive_entry_inlining(Module &module) {
    for (Function &function : module) {
        if (function.isDeclaration()) continue;
        unsigned self_calls = 0;
        SmallVector<CallBase *, 4> entries;
        for (Use &use : function.uses()) {
            auto *call = dyn_cast<CallBase>(use.getUser());
            if (!call || !call->isCallee(&use)) continue;
            if (call->getCaller() == &function)
                ++self_calls;
            else
                entries.push_back(call);
        }
        // An outside caller would copy the body and all four recursive edges.
        // The recursive edges remain eligible for leaf specialization.
        if (self_calls < 4) continue;
        for (CallBase *call : entries) {
            if (!call->hasFnAttr(Attribute::AlwaysInline)) call->addFnAttr(Attribute::NoInline);
        }
    }
}

// Follow register reads back through installs and saved-register restores. The
// only identities shared across loop iterations are function arguments and
// the incoming pin (represented by the function). A cyclic set of reaching
// definitions needs a concrete source and all its sources must agree.
class FrameContext {
    Function &function;
    StringRef pin;
    DenseMap<Value *, Value *> identities;

    Value *resolve(Value *value, Instruction *at) {
        SmallVector<Value *, 8> values;
        SmallVector<Instruction *, 8> reads;
        SmallPtrSet<Value *, 16> seen;
        SmallPtrSet<Instruction *, 16> visited;
        if (value) values.push_back(value);
        if (at) reads.push_back(at);
        Value *identity = nullptr;
        while (!values.empty() || !reads.empty()) {
            if (!reads.empty()) {
                Instruction *before = reads.pop_back_val();
                if (!visited.insert(before).second) continue;
                BasicBlock *block = before->getParent();
                bool installed = false;
                for (auto &i : reverse(make_range(block->begin(), before->getIterator()))) {
                    auto *call = dyn_cast<IntrinsicInst>(&i);
                    if (!call) continue;
                    auto id = call->getIntrinsicID();
                    if (id != Intrinsic::write_register && id != Intrinsic::write_volatile_register)
                        continue;
                    if (!hirsel_llvm::context_register::namesRegister(*call, pin)) continue;
                    if (id == Intrinsic::write_volatile_register) return nullptr;
                    values.push_back(call->getArgOperand(1));
                    installed = true;
                    break;
                }
                if (installed) continue;
                if (block->isEntryBlock()) values.push_back(&function);
                for (BasicBlock *pred : predecessors(block))
                    reads.push_back(pred->getTerminator());
                continue;
            }
            Value *v = values.pop_back_val();
            if (!seen.insert(v).second) continue;
            if (v == &function || isa<Argument>(v)) {
                if (identity && identity != v) return nullptr;
                identity = v;
            } else if (auto *ptr = dyn_cast<IntToPtrInst>(v);
                       ptr && ptr->getOperand(0)->getType()->isIntegerTy(64)) {
                values.push_back(ptr->getOperand(0));
            } else if (auto *bits = dyn_cast<PtrToIntInst>(v);
                       bits && bits->getType()->isIntegerTy(64)) {
                values.push_back(bits->getPointerOperand());
            } else if (hirsel_llvm::context_register::readsContext(dyn_cast<Instruction>(v), pin)) {
                reads.push_back(cast<Instruction>(v));
            } else if (auto *phi = dyn_cast<PHINode>(v)) {
                append_range(values, phi->incoming_values());
            } else if (auto *sel = dyn_cast<SelectInst>(v)) {
                values.push_back(sel->getTrueValue());
                values.push_back(sel->getFalseValue());
            } else {
                return nullptr;
            }
        }
        return identity;
    }

public:
    explicit FrameContext(Function &f)
        : function(f), pin(hirsel_llvm::context_register::targetRegister(*f.getParent())) {}

    Value *identity(Value *value) {
        auto [it, fresh] = identities.try_emplace(value, nullptr);
        if (fresh) it->second = resolve(value, nullptr);
        return it->second;
    }

    Value *incomingAt(CallBase &call) { return resolve(nullptr, &call); }
};

// FAIL-17: drop a redundant inlined callee entry stack check when an earlier
// check on the same task dominates it, the frame is fixed, and the later limit
// is no higher (either the earlier check is the function's own entry check
// before any call, or both loads share the same reaching memory definition).
class SharedFrameCheckPass : public PassInfoMixin<SharedFrameCheckPass> {
    static CallBase *firstCall(BasicBlock &block) {
        for (Instruction &i : block)
            if (auto *call = dyn_cast<CallBase>(&i); call && !isa<IntrinsicInst>(i)) return call;
        return nullptr;
    }

    // HotColdSplit can outline the direct call into a local cold arm.
    static CallBase *stackOut(CallBase *first) {
        if (!first) return nullptr;
        Function *callee = first->getCalledFunction();
        if (!callee) return nullptr;
        if (callee->getName() == "hirsel_core_stack_out") return first;
        if (callee->isDeclaration() || !callee->hasLocalLinkage()) return nullptr;
        auto *call = firstCall(callee->getEntryBlock());
        if (!call || !call->getCalledFunction() ||
            call->getCalledFunction()->getName() != "hirsel_core_stack_out") return nullptr;
        return call;
    }

public:
    static BranchInst *check_of(BasicBlock &refusal) {
        if (!stackOut(firstCall(refusal))) return nullptr;
        BasicBlock *from = refusal.getSinglePredecessor();
        auto *branch = from ? dyn_cast<BranchInst>(from->getTerminator()) : nullptr;
        if (!branch || !branch->isConditional() ||
            branch->getSuccessor(0) == branch->getSuccessor(1))
            return nullptr;
        return branch;
    }

private:
    // Inlining this function into a checked caller removes its entry check,
    // so the inliner's threshold for it rises by what the check costs there:
    // the limit load, the stack pointer read, the compare and the branch,
    // then the refusal block and its call penalty of 25.
    static void price(BasicBlock &refusal) {
        for (Instruction &i : refusal) {
            auto *call = dyn_cast<CallBase>(&i);
            if (!call || isa<IntrinsicInst>(i)) continue;
            if (!call->hasFnAttr("call-threshold-bonus")) {
                const unsigned cost = InlineConstants::getInstrCost() * (4 + refusal.size()) + 25;
                call->addFnAttr(Attribute::get(call->getContext(), "call-threshold-bonus",
                                               std::to_string(cost)));
            }
            return;
        }
    }

    struct Check {
        BranchInst *branch;
        BasicBlock *refusal;
        LoadInst *limit;
        Value *task;
        BasicBlock *success() const {
            return branch->getSuccessor(branch->getSuccessor(0) == refusal ? 1 : 0);
        }
    };

    static std::optional<Check> describe(BranchInst *branch, BasicBlock &refusal,
                                         FrameContext &contexts) {
        auto *cmp = dyn_cast<ICmpInst>(branch->getCondition());
        if (!cmp) return std::nullopt;
        auto pred = cmp->getPredicate();
        if (branch->getSuccessor(0) != &refusal) pred = ICmpInst::getInversePredicate(pred);
        // Normalize the refusal predicate to unsigned limit > stack pointer.
        bool swap = pred == ICmpInst::ICMP_ULT;
        if (!swap && pred != ICmpInst::ICMP_UGT) return std::nullopt;
        auto *load = dyn_cast<LoadInst>(cmp->getOperand(swap ? 1 : 0));
        auto *bits = dyn_cast<PtrToIntInst>(cmp->getOperand(swap ? 0 : 1));
        auto *sp = bits ? dyn_cast<IntrinsicInst>(bits->getPointerOperand()) : nullptr;
        if (!load || !load->isSimple() || !load->getType()->isIntegerTy(64) ||
            !sp || sp->getIntrinsicID() != Intrinsic::stacksave) return std::nullopt;
        int64_t offset = 0;
        Value *base = GetPointerBaseWithConstantOffset(load->getPointerOperand(), offset,
                                                       load->getDataLayout());
        // hirsel_core_layout::abi_layout::CONTEXT_STACK_LIMIT
        if (offset != 24) return std::nullopt;
        Value *task = contexts.identity(base);
        if (!task) return std::nullopt;
        auto *arm = firstCall(refusal);
        auto *out = stackOut(arm);
        Value *refused = out->getArgOperand(0);
        if (out != arm) {
            Function &helper = *out->getFunction();
            FrameContext inside(helper);
            Value *source = inside.identity(refused);
            if (source == &helper) {
                refused = contexts.incomingAt(*arm);
            } else if (auto *arg = dyn_cast_or_null<Argument>(source)) {
                refused = contexts.identity(arm->getArgOperand(arg->getArgNo()));
            } else {
                return std::nullopt;
            }
        } else {
            refused = contexts.identity(refused);
        }
        if (refused != task) return std::nullopt;
        return Check{branch, &refusal, load, task};
    }

public:
    PreservedAnalyses run(Function &f, FunctionAnalysisManager &analyses) {
        bool moved = hirsel_llvm::context_register::hoistReads(f);
        if (moved) analyses.invalidate(f, PreservedAnalyses::none());
        auto unchanged = moved ? PreservedAnalyses::none() : PreservedAnalyses::all();
        SmallVector<Check, 8> checks;
        FrameContext contexts(f);
        for (BasicBlock &block : f) {
            BranchInst *branch = check_of(block);
            if (!branch) continue;
            if (branch->getParent()->isEntryBlock()) price(block);
            if (auto check = describe(branch, block, contexts)) checks.push_back(*check);
        }
        if (checks.size() < 2) return unchanged;
        for (Instruction &i : instructions(f)) {
            if (auto *slot = dyn_cast<AllocaInst>(&i); slot && !slot->isStaticAlloca())
                return unchanged;
            if (auto *call = dyn_cast<CallBase>(&i); call && call->isInlineAsm())
                return unchanged;
            if (auto *intr = dyn_cast<IntrinsicInst>(&i);
                intr && intr->getIntrinsicID() == Intrinsic::stackrestore) return unchanged;
        }
        auto &dominators = analyses.getResult<DominatorTreeAnalysis>(f);
        const bool entryCalls = any_of(f.getEntryBlock(), [](const Instruction &i) {
            return isa<CallBase>(i) && !isa<IntrinsicInst>(i);
        });
        MemorySSA *memory = nullptr;
        // Equal across calls and stores that cannot modify the limit word.
        auto sameWord = [&](const Check &first, const Check &second) {
            if (!dominators.dominates(first.limit, second.limit)) return false;
            if (!memory) memory = &analyses.getResult<MemorySSAAnalysis>(f).getMSSA();
            auto *walker = memory->getWalker();
            return memory->getMemoryAccess(first.limit) && memory->getMemoryAccess(second.limit) &&
                   walker->getClobberingMemoryAccess(first.limit) ==
                       walker->getClobberingMemoryAccess(second.limit);
        };
        SmallVector<std::pair<BranchInst *, BasicBlock *>, 4> shared;
        for (const Check &second : checks) {
            for (const Check &first : checks) {
                if (first.task != second.task || first.branch == second.branch) continue;
                BasicBlockEdge passed(first.branch->getParent(), first.success());
                if (!dominators.dominates(passed, second.branch->getParent())) continue;
                const bool own = first.branch->getParent()->isEntryBlock() && !entryCalls;
                if (!own && !sameWord(first, second)) continue;
                shared.emplace_back(second.branch, second.refusal);
                break;
            }
        }
        if (shared.empty()) return unchanged;
        for (auto &[check, refusal] : shared) {
            BasicBlock *ready = check->getSuccessor(check->getSuccessor(0) == refusal ? 1 : 0);
            Value *condition = check->getCondition();
            refusal->removePredecessor(check->getParent());
            BranchInst::Create(ready, check->getIterator());
            check->eraseFromParent();
            RecursivelyDeleteTriviallyDeadInstructions(condition);
        }
        return PreservedAnalyses::none();
    }
};

struct DeferSpecializedUnrollPass : PassInfoMixin<DeferSpecializedUnrollPass> {
    PreservedAnalyses run(Function &f, FunctionAnalysisManager &) {
        hirsel_llvm_defer_specialized_unroll(wrap(&f));
        return PreservedAnalyses::all();
    }
};

struct DeferredUnrollPass : PassInfoMixin<DeferredUnrollPass> {
    PreservedAnalyses run(Function &f, FunctionAnalysisManager &analyses) {
        if (!hirsel_llvm_resume_deferred_unroll(wrap(&f))) return PreservedAnalyses::all();
        auto preserved = LoopUnrollPass(LoopUnrollOptions(3)).run(f, analyses);
        if (!preserved.areAllPreserved()) hirsel_llvm_note_tail_change(wrap(&f));
        return preserved;
    }
};

// FAIL-17: tail-recursion elimination branches back to the body's entry check,
// which cannot fail on the reused frame. Redirect back edges past the check
// when the header holds only phis and the check, exposing the body's own test
// for loop rotation and recursive-leaf inlining.
class FrameCheckHoistPass : public PassInfoMixin<FrameCheckHoistPass> {
public:
    PreservedAnalyses run(Function &f, FunctionAnalysisManager &analyses) {
        bool movedContext = hirsel_llvm::context_register::hoistReads(f);
        auto unchanged = movedContext ? PreservedAnalyses::none() : PreservedAnalyses::all();
        BasicBlock &entry = f.getEntryBlock();
        auto *enter = dyn_cast<BranchInst>(entry.getTerminator());
        if (!enter || enter->isConditional()) return unchanged;
        for (Instruction &i : instructions(f))
            if (auto *slot = dyn_cast<AllocaInst>(&i))
                if (!slot->isStaticAlloca()) return unchanged;
        if (hirsel_llvm::context_register::switches(f)) return unchanged;
        auto pin = hirsel_llvm::context_register::contextRegister(f);
        for (Instruction &i : entry) {
            if (&i == enter || isa<AllocaInst>(i)) continue;
            auto *cast = dyn_cast<IntToPtrInst>(&i);
            if (!hirsel_llvm::context_register::readsContext(
                    cast ? dyn_cast<Instruction>(cast->getOperand(0)) : &i, pin))
                return unchanged;
        }
        BasicBlock *header = enter->getSuccessor(0);
        auto *check = dyn_cast<BranchInst>(header->getTerminator());
        if (!check || !check->isConditional()) return unchanged;
        BasicBlock *refusal = nullptr;
        for (BasicBlock *next : successors(header))
            if (SharedFrameCheckPass::check_of(*next) == check) refusal = next;
        if (!refusal) return unchanged;
        BasicBlock *ready = check->getSuccessor(check->getSuccessor(0) == refusal ? 1 : 0);
        if (ready == header || ready->getSinglePredecessor() != header)
            return unchanged;
        for (Instruction &i : *header) {
            if (isa<PHINode>(i) || &i == check) continue;
            auto *read = dyn_cast<IntrinsicInst>(&i);
            if (i.mayHaveSideEffects() && !(read && read->getIntrinsicID() == Intrinsic::stacksave))
                return unchanged;
            for (User *user : i.users())
                if (cast<Instruction>(user)->getParent() != header) return unchanged;
        }
        auto &dominators = analyses.getResult<DominatorTreeAnalysis>(f);
        const BasicBlockEdge passed(header, ready);
        SmallVector<BasicBlock *, 4> again;
        for (BasicBlock *from : predecessors(header)) {
            if (from == &entry) continue;
            if (!dominators.dominates(passed, from) || !isa<BranchInst>(from->getTerminator()))
                return unchanged;
            if (is_contained(again, from)) return unchanged;
            again.push_back(from);
        }
        if (again.empty()) return unchanged;

        BasicBlock *body = BasicBlock::Create(f.getContext(), "frame.ready", &f, ready);
        BranchInst::Create(ready, body);
        check->replaceSuccessorWith(ready, body);
        SmallVector<std::pair<PHINode *, PHINode *>, 8> moved;
        for (PHINode &first : header->phis()) {
            auto *next = PHINode::Create(first.getType(), again.size() + 1, first.getName(),
                                         body->begin());
            next->addIncoming(&first, header);
            for (BasicBlock *from : again) next->addIncoming(first.getIncomingValueForBlock(from), from);
            moved.emplace_back(&first, next);
        }
        for (BasicBlock *from : again) {
            header->removePredecessor(from, true);
            from->getTerminator()->replaceSuccessorWith(header, body);
        }
        for (auto &[first, next] : moved) {
            SSAUpdater values;
            values.Initialize(first->getType(), first->getName());
            values.AddAvailableValue(header, first);
            values.AddAvailableValue(body, next);
            SmallVector<Use *, 16> uses;
            for (Use &use : first->uses()) {
                auto *user = cast<Instruction>(use.getUser());
                if (user->getParent() == header) continue;
                if (user == next && next->getIncomingBlock(use) == header) continue;
                uses.push_back(&use);
            }
            for (Use *use : uses) values.RewriteUse(*use);
        }
        return PreservedAnalyses::none();
    }
};

// GVN caches one MemoryDependence answer per pointer; once two reads carry
// different alias metadata (e.g. after inlining a `noalias` callee), later
// reads lose all metadata including TBAA. Forward reads using the metadata
// shared across accesses of that pointer without weakening GVN's first pass.
class SharedTagForwardPass : public PassInfoMixin<SharedTagForwardPass> {
    static Value *left_by(Instruction *at, Type *type) {
        if (auto *write = dyn_cast<StoreInst>(at))
            return write->isSimple() && write->getValueOperand()->getType() == type
                       ? write->getValueOperand()
                       : nullptr;
        auto *read = dyn_cast<LoadInst>(at);
        return read && read->isSimple() && read->getType() == type ? read : nullptr;
    }

public:
    PreservedAnalyses run(Function &f, FunctionAnalysisManager &analyses) {
        MapVector<Value *, SmallVector<LoadInst *, 4>> reads;
        for (Instruction &i : instructions(f))
            if (auto *read = dyn_cast<LoadInst>(&i))
                if (read->isSimple()) reads[read->getPointerOperand()].push_back(read);
        SmallVector<LoadInst *, 16> asked;
        SmallVector<std::pair<LoadInst *, AAMDNodes>, 16> narrowed;
        for (auto &[pointer, group] : reads) {
            AAMDNodes shared = group.front()->getAAMetadata();
            bool differ = false;
            for (LoadInst *read : drop_begin(group)) {
                differ |= read->getAAMetadata() != group.front()->getAAMetadata();
                shared = shared.intersect(read->getAAMetadata());
            }
            if (!differ || (!shared.TBAA && !shared.Scope && !shared.NoAlias)) continue;
            for (LoadInst *read : group) {
                asked.push_back(read);
                AAMDNodes own = read->getAAMetadata();
                if (own == shared) continue;
                narrowed.emplace_back(read, own);
                read->setAAMetadata(shared);
            }
        }
        if (asked.empty()) return PreservedAnalyses::all();
        // GVN's answers for these pointers are the ones without metadata.
        PreservedAnalyses stale = PreservedAnalyses::all();
        stale.abandon<MemoryDependenceAnalysis>();
        analyses.invalidate(f, stale);
        auto &dominators = analyses.getResult<DominatorTreeAnalysis>(f);
        auto &dependence = analyses.getResult<MemoryDependenceAnalysis>(f);
        SmallPtrSet<LoadInst *, 16> forwarded;
        for (LoadInst *read : asked) {
            if (!dominators.isReachableFromEntry(read->getParent()) ||
                !dependence.getDependency(read).isNonLocal())
                continue;
            SmallVector<NonLocalDepResult, 16> sources;
            dependence.getNonLocalPointerDependency(read, sources);
            SSAUpdater values;
            values.Initialize(read->getType(), read->getName());
            bool whole = !sources.empty() && sources.size() <= 100;
            for (const NonLocalDepResult &source : sources) {
                if (!whole) break;
                Instruction *at = source.getResult().isDef() ? source.getResult().getInst() : nullptr;
                Value *value = at && at != read ? left_by(at, read->getType()) : nullptr;
                whole = value && dominators.isReachableFromEntry(source.getBB());
                if (whole) values.AddAvailableValue(source.getBB(), value);
            }
            if (!whole) continue;
            read->replaceAllUsesWith(values.GetValueInMiddleOfBlock(read->getParent()));
            dependence.removeInstruction(read);
            read->eraseFromParent();
            forwarded.insert(read);
        }
        for (auto &[read, own] : narrowed)
            if (!forwarded.contains(read)) read->setAAMetadata(own);
        // The cached answers were computed with the shared metadata.
        PreservedAnalyses preserved = PreservedAnalyses::all();
        if (!forwarded.empty()) {
            preserved = PreservedAnalyses::none();
            preserved.preserveSet<CFGAnalyses>();
        }
        preserved.abandon<MemoryDependenceAnalysis>();
        return preserved;
    }
};

// Specialize the home group before inlining. Its group number and candidate
// mask can then simplify independently of the loop's packed bucket recurrence.
class MapHomeGroupPass : public OptionalPassInfoMixin<MapHomeGroupPass> {
public:
    PreservedAnalyses run(Function &f, FunctionAnalysisManager &analyses) {
        if (!f.hasFnAttribute("hirsel-map-probe")) return PreservedAnalyses::all();
        f.removeFnAttr("hirsel-map-probe");
        auto &dt = analyses.getResult<DominatorTreeAnalysis>(f);
        auto &loops = analyses.getResult<LoopAnalysis>(f);
        auto &assumptions = analyses.getResult<AssumptionAnalysis>(f);
        auto &evolution = analyses.getResult<ScalarEvolutionAnalysis>(f);
        if (loops.getTopLevelLoops().size() == 1) {
            Loop *probe = *loops.begin();
            simplifyLoop(probe, &dt, &loops, &evolution, &assumptions, nullptr, false);
            if (canPeel(probe)) {
                formLCSSARecursively(*probe, dt, &loops, &evolution);
                ValueToValueMapTy home;
                peelLoop(probe, 1, false, &loops, &evolution, dt, &assumptions, true, home);
            }
        }
        return PreservedAnalyses::none();
    }
};

// A library's lent bodies (hirsel_llvm_emit_parts) join the module for its
// inliner: each body a definition calls, and those they call, comes in
// `available_externally`. Its own passes do not run over it, the inliner may
// copy it into a caller, and `elim-avail-extern` then drops it, so each call
// left reaches the library's part. Keep them through the late inliners and
// drop them before per-definition cleanup and emission.
class LendPass : public PassInfoMixin<LendPass> {
    StringRef lent;
    std::string *failure;

public:
    LendPass(StringRef lent, std::string *failure) : lent(lent), failure(failure) {}
    PreservedAnalyses run(Module &m, ModuleAnalysisManager &) {
        auto library = getLazyBitcodeModule(MemoryBufferRef(lent, "hirsel-lent"), m.getContext());
        if (!library) {
            *failure = toString(library.takeError());
            return PreservedAnalyses::all();
        }
        if (Linker::linkModules(m, std::move(*library), Linker::LinkOnlyNeeded))
            *failure = "the lent bodies do not link";
        limit_recursive_entry_inlining(m);
        return PreservedAnalyses::none();
    }
    static bool isRequired() { return true; }
};

// Whether a pass is to run over `ir`: never over only lent bodies.
bool unlent(Any ir) {
    if (const auto *f = llvm::any_cast<const Function *>(&ir))
        return !(*f)->hasAvailableExternallyLinkage();
    if (const auto *scc = llvm::any_cast<const LazyCallGraph::SCC *>(&ir)) {
        for (const LazyCallGraph::Node &n : **scc)
            if (!n.getFunction().hasAvailableExternallyLinkage()) return true;
        return false;
    }
    if (const auto *loop = llvm::any_cast<const Loop *>(&ir))
        return !(*loop)->getHeader()->getParent()->hasAvailableExternallyLinkage();
    return true;
}

class ReleasePipeline {
    Module &module;
    PassInstrumentationCallbacks callbacks;
    LoopAnalysisManager loops;
    FunctionAnalysisManager functions;
    CGSCCAnalysisManager calls;
    ModuleAnalysisManager modules;
    StandardInstrumentations instrumentation;

public:
    PassBuilder builder;

    ReleasePipeline(LLVMModuleRef raw_module, LLVMTargetMachineRef raw_machine)
        : module(*unwrap(raw_module)), instrumentation(module.getContext(),false),
          builder(reinterpret_cast<TargetMachine *>(raw_machine), PipelineTuningOptions(),
                  std::nullopt, &callbacks) {
        builder.registerLoopAnalyses(loops);
        builder.registerFunctionAnalyses(functions);
        builder.registerCGSCCAnalyses(calls);
        builder.registerModuleAnalyses(modules);
        builder.crossRegisterProxies(loops, functions, calls, modules);
        instrumentation.registerCallbacks(callbacks, &modules);
    }

    // Lent bodies keep the code their library's optimizer made.
    void skip_lent() {
        callbacks.registerShouldRunOptionalPassCallback([](StringRef, Any ir) { return unlent(ir); });
    }

    void track_inlining() {
        // InlinerPass erases the call on success. A WeakVH observes deletion
        // even when the returned value replaces the call's uses. A deleted
        // caller can lose its whole body and has no tail to run.
        struct Sites {
            WeakVH caller;
            SmallVector<WeakVH, 4> calls;
        };
        auto sites = std::make_shared<SmallVector<Sites, 4>>();
        callbacks.registerBeforeNonSkippedPassCallback([sites](StringRef pass, Any ir) {
            if (pass != InlinerPass::name()) return;
            for (const auto &node : *any_cast<const LazyCallGraph::SCC *>(ir)) {
                Function &function = node.getFunction();
                Sites &entry = sites->emplace_back(Sites{&function, {}});
                for (Instruction &instruction : instructions(function))
                    if (auto *call = dyn_cast<CallBase>(&instruction))
                        if (auto *callee = call->getCalledFunction(); callee && !callee->isDeclaration())
                            entry.calls.emplace_back(call);
            }
        });
        auto finish = [sites](StringRef pass) {
            if (pass != InlinerPass::name()) return;
            for (const auto &entry : *sites)
                if (entry.caller && any_of(entry.calls, [](const WeakVH &call) { return !call; }))
                    hirsel_llvm_note_tail_change(wrap(static_cast<Value *>(entry.caller)));
            sites->clear();
        };
        callbacks.registerAfterPassCallback(
            [finish](StringRef pass, Any, const PreservedAnalyses &) { finish(pass); });
        callbacks.registerAfterPassInvalidatedCallback(
            [finish](StringRef pass, const PreservedAnalyses &) { finish(pass); });
    }

    void run(ModulePassManager &pipeline, StringRef phase) {
        hirsel_llvm::PassCost cost(phase, module);
        cost.registerCallbacks(callbacks);
        pipeline.run(module, modules);
    }
};

LLVMErrorRef runPasses(LLVMModuleRef module, LLVMTargetMachineRef machine,
                       StringRef phase, StringRef pipeline_text) {
    ReleasePipeline release(module, machine);
    ModulePassManager pipeline;
    if (auto error = release.builder.parsePassPipeline(pipeline, pipeline_text))
        return wrap(std::move(error));
    release.run(pipeline, phase);
    return LLVMErrorSuccess;
}

// HotColdSplit outlines growth arms before inlining so the inliner prices hot
// loops. After the last inliner, re-inline an arm whose sequence lives behind
// a non-owned pointer (so the loop shares header loads); leave caller-alloca
// sequence arms outlined to avoid loop register pressure.
class GrowthArmsBackPass : public OptionalPassInfoMixin<GrowthArmsBackPass> {
public:
    PreservedAnalyses run(Module &module, ModuleAnalysisManager &) {
        // Each arm's header parameter, arms in module order.
        MapVector<Function *, unsigned> arms;
        for (Function &f : module) {
            if (f.isDeclaration() || !f.getName().contains(".cold.")) continue;
            bool growth = false;
            SmallPtrSet<Value *, 4> loaded, stored;
            for (BasicBlock &block : f)
                for (Instruction &i : block) {
                    if (auto *call = dyn_cast<CallBase>(&i))
                        if (call->hasFnAttr(Attribute::Cold) && call->getCalledFunction() &&
                            !call->getCalledFunction()->isDeclaration())
                            growth = true;
                    if (auto *load = dyn_cast<LoadInst>(&i)) loaded.insert(load->getPointerOperand());
                    if (auto *store = dyn_cast<StoreInst>(&i)) stored.insert(store->getPointerOperand());
                }
            if (!growth) continue;
            int header = -1;
            for (Argument &arg : f.args())
                if (loaded.contains(&arg) && stored.contains(&arg)) header = arg.getArgNo();
            if (header < 0) continue;
            arms[&f] = header;
        }
        // Each arm's calls in module order, not its use list's: a body restored
        // from the release tail cache lists its uses in another order than one
        // optimized in place, and the order the arms go back in is the order
        // the caller's context lists its new uses, which a part's key records.
        MapVector<Function *, SmallVector<CallBase *, 4>> calls;
        for (auto &[arm, header] : arms) calls[arm];
        for (Function &f : module)
            for (BasicBlock &block : f)
                for (Instruction &i : block)
                    if (auto *call = dyn_cast<CallBase>(&i)) {
                        auto arm = arms.find(call->getCalledFunction());
                        if (arm != arms.end() &&
                            !isa<AllocaInst>(getUnderlyingObject(call->getArgOperand(arm->second))))
                            calls[arm->first].push_back(call);
                    }
        SmallVector<CallBase *> back;
        for (auto &[arm, sites] : calls) back.append(sites.begin(), sites.end());
        for (CallBase *call : back) {
            InlineFunctionInfo info;
            InlineFunction(*call, info,false,nullptr,
                           false);
        }
        return back.empty() ? PreservedAnalyses::all() : PreservedAnalyses::none();
    }
};

class PrepayStepTreesPass : public OptionalPassInfoMixin<PrepayStepTreesPass> {
public:
    PreservedAnalyses run(Module &module, ModuleAnalysisManager &) {
        hirsel_llvm_prepay_step_trees(&module);
        return PreservedAnalyses::none();
    }
};

// Unroll an innermost single-exit call-free loop by C (power of two in [2, 16])
// when every static-alloca access indexes by `(P + k) & (C - 1)` for a unit-step
// header phi P starting at a multiple of C (<= 64 insts, <= 320 unrolled), so
// indices fold to constants, cells stay in registers, and SLP can vectorize.
// Runs `separateCells` first when no cell alloca is captured, then instcombine
// and LICM.
class MaskedCellUnrollPass : public OptionalPassInfoMixin<MaskedCellUnrollPass> {
    static constexpr unsigned MaxBody = 64, MaxCopied = 320;

    static unsigned cellWidth(const Value *pointer, Value **counted = nullptr) {
        auto *gep = dyn_cast<GetElementPtrInst>(pointer);
        if (!gep || gep->getNumIndices() == 0) return 0;
        auto *alloca = dyn_cast<AllocaInst>(gep->getPointerOperand()->stripPointerCasts());
        if (!alloca || !alloca->isStaticAlloca()) return 0;
        Value *index = *std::prev(gep->idx_end());
        Value *x;
        const APInt *mask;
        if (!PatternMatch::match(index, PatternMatch::m_And(PatternMatch::m_Value(x),
                                                            PatternMatch::m_APInt(mask))))
            return 0;
        if (!(*mask + 1).isPowerOf2() || mask->ugt(15) || mask->isZero()) return 0;
        if (counted) *counted = x;
        return unsigned(mask->getZExtValue()) + 1;
    }

    static unsigned width(Loop &loop, ScalarEvolution &scev) {
        BasicBlock *latch = loop.getLoopLatch(), *header = loop.getHeader();
        BasicBlock *preheader = loop.getLoopPreheader();
        if (!latch || !preheader || loop.getExitingBlock() != latch) return 0;
        unsigned body = 0, cells = 0;
        SmallDenseMap<const Value *, unsigned, 4> widths;
        for (BasicBlock *block : loop.blocks())
            for (Instruction &i : *block) {
                if (isa<PHINode>(i) || i.isDebugOrPseudoInst()) continue;
                if (++body > MaxBody || isa<CallBase>(i)) return 0;
                Value *pointer = getLoadStorePointerOperand(&i);
                if (!pointer) {
                    if (i.mayReadOrWriteMemory()) return 0;
                    continue;
                }
                if (auto *load = dyn_cast<LoadInst>(&i); load && !load->isSimple()) return 0;
                if (auto *store = dyn_cast<StoreInst>(&i); store && !store->isSimple()) return 0;
                auto *alloca = dyn_cast<AllocaInst>(getUnderlyingObject(pointer));
                if (!alloca || !alloca->isStaticAlloca()) continue;
                Value *x = nullptr;
                unsigned c = cellWidth(pointer, &x);
                if (!c) return 0;
                // x is P or P + k for a header phi P counting up by 1 from a
                // constant multiple of C.
                Value *counter = x;
                PatternMatch::match(x, PatternMatch::m_Add(PatternMatch::m_Value(counter),
                                                           PatternMatch::m_ConstantInt()));
                auto *phi = dyn_cast<PHINode>(counter);
                if (!phi || phi->getParent() != header) return 0;
                auto *start = dyn_cast<ConstantInt>(phi->getIncomingValueForBlock(preheader));
                if (!start || start->getValue().urem(c) != 0) return 0;
                auto *rec = dyn_cast<SCEVAddRecExpr>(scev.getSCEV(phi));
                if (!rec || rec->getLoop() != &loop || !rec->isAffine() || !rec->getStepRecurrence(scev)->isOne())
                    return 0;
                unsigned &seen = widths[alloca];
                if (seen && seen != c) return 0;
                seen = c;
                cells = std::max(cells, c);
            }
        if (!cells || body * cells > MaxCopied) return 0;
        // All of an alloca's accesses use one C; with two allocas of
        // different C, unrolling by the larger keeps each index constant.
        for (auto &[alloca, c] : widths)
            if (cells % c) return 0;
        return cells;
    }

    // Tag uncaptured cell allocas with a fresh alias scope that non-cell accesses
    // are noalias to, so LICM can sink cell stores past phi-of-phi loads that
    // BasicAA cannot disambiguate.
    static bool separateCells(Loop &loop) {
        SmallVector<Instruction *, 32> cells, others;
        SmallPtrSet<const Value *, 4> allocas;
        for (BasicBlock *block : loop.blocks())
            for (Instruction &i : *block)
                if (const Value *pointer = getLoadStorePointerOperand(&i)) {
                    if (cellWidth(pointer)) {
                        cells.push_back(&i);
                        allocas.insert(getUnderlyingObject(pointer));
                    } else {
                        others.push_back(&i);
                    }
                }
        if (cells.empty() || others.empty()) return false;
        for (const Value *alloca : allocas)
            if (PointerMayBeCaptured(alloca,true)) return false;
        for (Instruction *i : others) {
            SmallVector<const Value *, 4> objects;
            getUnderlyingObjects(getLoadStorePointerOperand(i), objects, nullptr,0);
            for (const Value *object : objects)
                if (allocas.contains(object) || getUnderlyingObject(object, 0) != object) return false;
        }
        LLVMContext &context = loop.getHeader()->getContext();
        MDBuilder build(context);
        MDNode *domain = build.createAnonymousAliasScopeDomain("hirsel.cells");
        MDNode *scope = MDNode::get(context, build.createAnonymousAliasScope(domain, "cells"));
        for (Instruction *i : cells)
            i->setMetadata(LLVMContext::MD_alias_scope,
                           MDNode::concatenate(i->getMetadata(LLVMContext::MD_alias_scope), scope));
        for (Instruction *i : others)
            i->setMetadata(LLVMContext::MD_noalias,
                           MDNode::concatenate(i->getMetadata(LLVMContext::MD_noalias), scope));
        return true;
    }

public:
    PreservedAnalyses run(Function &f, FunctionAnalysisManager &analyses) {
        if (none_of(instructions(f), [](Instruction &i) {
                const Value *pointer = getLoadStorePointerOperand(&i);
                return pointer && cellWidth(pointer);
            }))
            return PreservedAnalyses::all();
        LoopInfo &loops = analyses.getResult<LoopAnalysis>(f);
        DominatorTree &tree = analyses.getResult<DominatorTreeAnalysis>(f);
        ScalarEvolution &scev = analyses.getResult<ScalarEvolutionAnalysis>(f);
        AssumptionCache &assumptions = analyses.getResult<AssumptionAnalysis>(f);
        const TargetTransformInfo &target = analyses.getResult<TargetIRAnalysis>(f);
        OptimizationRemarkEmitter &remarks = analyses.getResult<OptimizationRemarkEmitterAnalysis>(f);
        SmallVector<std::pair<Loop *, unsigned>, 2> chosen;
        for (Loop *loop : loops.getLoopsInPreorder())
            if (loop->isInnermost())
                if (unsigned c = width(*loop, scev)) chosen.push_back({loop, c});
        bool changed = false;
        for (auto [loop, c] : chosen) {
            changed |= simplifyLoop(loop, &tree, &loops, &scev, &assumptions, nullptr, true);
            changed |= formLCSSARecursively(*loop, tree, &loops, &scev);
            changed |= separateCells(*loop);
            UnrollLoopOptions options;
            options.Count = c;
            options.Force = false;
            options.Runtime = true;
            options.AllowExpensiveTripCount = false;
            options.UnrollRemainder = false;
            options.ForgetAllSCEV = false;
            options.SCEVExpansionBudget = 4;
            LoopUnrollResult result = UnrollLoop(loop, options, &loops, &scev, &tree, &assumptions,
                                                 &target, &remarks,true);
            if (result == LoopUnrollResult::Unmodified) continue;
            if (result == LoopUnrollResult::PartiallyUnrolled) loop->setLoopAlreadyUnrolled();
            changed = true;
        }
        if (!changed) return PreservedAnalyses::all();
        analyses.invalidate(f, PreservedAnalyses::none());
        FunctionPassManager cleanup;
        cleanup.addPass(InstCombinePass());
        cleanup.addPass(createFunctionToLoopPassAdaptor(LICMPass(LICMOptions()),true));
        cleanup.run(f, analyses);
        return PreservedAnalyses::none();
    }
};

// Keep the price before nontrivial unswitching duplicates an infallible
// helper's loop. The late inliner still checks the full size of each copy.
class PriceUnswitchPass : public OptionalPassInfoMixin<PriceUnswitchPass> {
    SimpleLoopUnswitchPass unswitch{true};

public:
    PreservedAnalyses run(Loop &loop, LoopAnalysisManager &analyses,
                          LoopStandardAnalysisResults &results, LPMUpdater &updater) {
        Function &f = *loop.getHeader()->getParent();
        if (!f.getName().ends_with(".infallible") || f.hasFnAttribute("hirsel.pre-unswitch-size"))
            return unswitch.run(loop, analyses, results, updater);
        unsigned before = f.getInstructionCount();
        auto preserved = unswitch.run(loop, analyses, results, updater);
        if (!preserved.areAllPreserved() && f.getInstructionCount() > before) {
            f.addFnAttr("hirsel.pre-unswitch-size", std::to_string(before));
        }
        return preserved;
    }
};

// LLVM's unroller prices memcpy/memset as one call, but SROA then splits each
// copied slice into individual stores, causing nested aggregate repeats to
// explode into tens of thousands of stores. Keep loops moving more bytes than
// the O3 full-unroll threshold (300 insts at 8 B/store) rolled.
class BulkCopyUnrollLimitPass : public OptionalPassInfoMixin<BulkCopyUnrollLimitPass> {
    static constexpr uint64_t Limit = 300 * 8;

    // The bytes `loop` moves in all its iterations, saturating at Limit + 1,
    // or 0 when it has no constant trip bound and so is never fully unrolled.
    static uint64_t moved(Loop &loop, LoopInfo &loops, ScalarEvolution &evolution) {
        uint64_t each = 0;
        for (BasicBlock *block : loop.blocks()) {
            if (loops.getLoopFor(block) != &loop) continue;
            for (Instruction &i : *block)
                if (auto *bulk = dyn_cast<MemIntrinsic>(&i))
                    if (auto *length = dyn_cast<ConstantInt>(bulk->getLength()))
                        each = std::min(Limit + 1, each + length->getValue().getLimitedValue(Limit + 1));
        }
        for (Loop *inner : loop) {
            uint64_t bytes = moved(*inner, loops, evolution);
            if (!bytes && any_of(inner->blocks(), [](BasicBlock *b) {
                    return any_of(*b, [](Instruction &i) { return isa<MemIntrinsic>(i); });
                }))
                bytes = Limit + 1;
            each = std::min(Limit + 1, each + bytes);
        }
        if (!each) return 0;
        uint64_t trips = evolution.getSmallConstantMaxTripCount(&loop);
        if (!trips) return 0;
        return each > (Limit + 1) / trips ? Limit + 1 : each * trips;
    }

public:
    PreservedAnalyses run(Function &f, FunctionAnalysisManager &analyses) {
        LoopInfo &loops = analyses.getResult<LoopAnalysis>(f);
        if (loops.empty()) return PreservedAnalyses::all();
        ScalarEvolution &evolution = analyses.getResult<ScalarEvolutionAnalysis>(f);
        for (Loop *loop : loops.getLoopsInPreorder())
            if (loop->getLoopLatch() && !getBooleanLoopAttribute(loop, "llvm.loop.unroll.disable") &&
                moved(*loop, loops, evolution) > Limit)
                addStringMetadataToLoop(loop, "llvm.loop.unroll.disable", 1);
        // Loop metadata is not an analysis input.
        return PreservedAnalyses::all();
    }
};

// These LLVM 23.1 O3 pass settings have no equivalent in the pipeline parser.
using CounterRangeReport = void (*)(void *, const char *, size_t, unsigned);

void registerReleasePasses(PassBuilder &builder, CounterRangeReport report, hirsel_llvm::SourceRemark source, void *receiver) {
    builder.registerPipelineParsingCallback(
        [report, source, receiver](StringRef name, FunctionPassManager &passes, ArrayRef<PassBuilder::PipelineElement>) {
            if (name == "counter-range") {
                passes.addPass(hirsel_llvm::CounterRangePass(report, source, receiver));
                return true;
            }
            if (name == "counter-range<version>") {
                passes.addPass(hirsel_llvm::CounterRangePass(report, source, receiver,true));
                return true;
            }
            if (name == "counted-exit-split") {
                passes.addPass(hirsel_llvm::CountedExitSplitPass());
                return true;
            }
            if (name == "bulk-copy-unroll-limit") {
                passes.addPass(BulkCopyUnrollLimitPass());
                return true;
            }
            if (name == "masked-cell-unroll") {
                passes.addPass(MaskedCellUnrollPass());
                return true;
            }
            if (name == "defer-specialized-unroll") {
                passes.addPass(DeferSpecializedUnrollPass());
                return true;
            }
            if (name == "shared-frame-check") {
                passes.addPass(SharedFrameCheckPass());
                return true;
            }
            if (name == "shared-tag-forward") {
                passes.addPass(SharedTagForwardPass());
                return true;
            }
            if (name == "frame-check-hoist") {
                passes.addPass(FrameCheckHoistPass());
                return true;
            }
            if (name != "early-vector-combine") return false;
            passes.addPass(VectorCombinePass(true));
            return true;
        });
    builder.registerPipelineParsingCallback(
        [](StringRef name, LoopPassManager &passes, ArrayRef<PassBuilder::PipelineElement>) {
            if (name == "priced-unswitch") {
                passes.addPass(PriceUnswitchPass());
                return true;
            }
            if (name == "full-unroll") {
                passes.addPass(LoopFullUnrollPass(3));
                return true;
            }
            if (name == "extra-unswitch") {
                ExtraLoopPassManager<ShouldRunExtraSimpleLoopUnswitch> extra;
                extra.addPass(PriceUnswitchPass());
                passes.addPass(std::move(extra));
                return true;
            }
            return false;
        });
}

}

extern "C" void hirsel_llvm_configure_codegen(LLVMModuleRef module, LLVMBool frame_pointers, uint64_t frame_limit) {
    Module &m = *unwrap(module);
    const bool x86 = m.getTargetTriple().getArch() == Triple::x86_64;
    // Probe a page at a time: the fiber guard is one page of the target,
    // 16 KiB on Darwin and 4 KiB on Linux (hirsel_core_layout::Target::page_log2).
    const char *probe = m.getTargetTriple().isOSDarwin() ? "16384" : "4096";
    for (Function &f : m) {
        if (f.isDeclaration()) continue;
        // The v3 schedule reduces spills in packed floating-point code.
        // Tune after optimization so the instruction features and IR stay fixed.
        if (x86 && any_of(instructions(f), [](const Instruction &i) {
                return isa<BinaryOperator>(i) && i.getType()->isVectorTy() &&
                       i.getType()->getScalarType()->isFloatingPointTy();
            }))
            f.addFnAttr("tune-cpu", "x86-64-v3");
        // Hirsel failures propagate through the call ABI with source sites.
        f.setUWTableKind(UWTableKind::Async);
        f.setDoesNotThrow();
        if (frame_pointers) f.addFnAttr("frame-pointer", "all");
        f.addFnAttr("hirsel-native-frame-limit", std::to_string(frame_limit));
        f.addFnAttr("probe-stack", "inline-asm");
        f.addFnAttr("stack-probe-size", probe);
    }
}

// Align hot loops to 64 B so uop-cache layout does not shift with preceding
// functions.
extern "C" void hirsel_llvm_align_release_functions(LLVMModuleRef module) {
    SmallVector<std::pair<const BasicBlock *, const BasicBlock *>, 8> backedges;
    for (Function &f : *unwrap(module)) {
        if (f.isDeclaration()) continue;
        if (f.hasFnAttribute(Attribute::Cold)) {
            // Let the emitter give each definition its own cold section.
            // An explicit section would make a lending library unsplittable.
            if (!f.hasSection()) f.setSectionPrefix("unlikely");
            continue;
        }
        if (f.hasOptSize() || f.getAlign().valueOrOne() >= Align(64)) continue;
        backedges.clear();
        FindFunctionBackedges(f, backedges);
        if (!backedges.empty() || f.hasFnAttribute(Attribute::Hot)) f.setAlignment(Align(64));
    }
}

namespace {

// A partition of a release unit too large to optimise whole
// (`core::emit_release_unit`): its bodies take the bounded partition release
// pipeline (full function-level release passes plus always-inline helpers
// within `inlining::PARTITION_ALWAYS_LIMIT` and cross-partition imports,
// without cross-function CGSCC inlining), and the bodies it shares with the
// unit's other partitions stay hidden globals.
constexpr StringLiteral PartitionMark = "hirsel.partition";

// Run a FunctionPassManager one function at a time, clearing all cached
// function analyses right after each function so peak RSS stays O(1 function)
// instead of holding analyses for every function in a large partition.
class PerFunctionPass : public PassInfoMixin<PerFunctionPass> {
    FunctionPassManager passes;

public:
    explicit PerFunctionPass(FunctionPassManager passes) : passes(std::move(passes)) {}

    PreservedAnalyses run(Module &m, ModuleAnalysisManager &modules) {
        auto &functions = modules.getResult<FunctionAnalysisManagerModuleProxy>(m).getManager();
        for (Function &f : m) {
            if (f.isDeclaration()) continue;
            passes.run(f, functions);
            functions.clear(f, f.getName());
        }
        return PreservedAnalyses::none();
    }
};

// Bounded per-function release pass runner for partitioned builds:
// - Normal functions (<= 128 blocks, <= 2048 insts): full function-level O3
//   passes including jump-threading and correlated-propagation.
// - Large functions (<= 256 blocks, <= 4096 insts): full function-level O3
//   (GVN, LICM, loop opts, vectorizers, unroll, DSE) without jump-threading,
//   which goes quadratic on large generated CFGs.
// - Huge generated functions (> 256 blocks or > 4096 insts): linear-time
//   cleanup + loop-hoist passes so compile time and RSS stay bounded.
// Clears FunctionAnalysisManager after every function so peak analysis RSS is
// O(1 function).
class PartitionFunctionPass : public PassInfoMixin<PartitionFunctionPass> {
    static constexpr unsigned JumpThreadMaxBlocks = 128;
    static constexpr unsigned JumpThreadMaxInsts = 2048;
    static constexpr unsigned FullMaxBlocks = 256;
    static constexpr unsigned FullMaxInsts = 4096;

    FunctionPassManager full_threaded;
    FunctionPassManager full_no_thread;
    FunctionPassManager huge_linear;

public:
    PartitionFunctionPass(FunctionPassManager full_threaded, FunctionPassManager full_no_thread,
                          FunctionPassManager huge_linear)
        : full_threaded(std::move(full_threaded)), full_no_thread(std::move(full_no_thread)),
          huge_linear(std::move(huge_linear)) {}

    PreservedAnalyses run(Module &m, ModuleAnalysisManager &modules) {
        auto &functions = modules.getResult<FunctionAnalysisManagerModuleProxy>(m).getManager();
        for (Function &f : m) {
            if (f.isDeclaration()) continue;
            const unsigned blocks = f.size();
            const unsigned insts = f.getInstructionCount();
            if (blocks <= JumpThreadMaxBlocks && insts <= JumpThreadMaxInsts)
                full_threaded.run(f, functions);
            else if (blocks <= FullMaxBlocks && insts <= FullMaxInsts)
                full_no_thread.run(f, functions);
            else
                huge_linear.run(f, functions);
            functions.clear(f, f.getName());
        }
        return PreservedAnalyses::none();
    }
};

// Only run early SROA ahead of PrepayStepTrees on functions that are recursive
// or call a recursive function in this partition with a constant integer arg.
bool hasPrepayCandidate(const Module &m) {
    for (const Function &f : m) {
        if (f.isDeclaration() || f.hasAvailableExternallyLinkage()) continue;
        bool recursive = false, const_entry = false;
        for (const Use &u : f.uses()) {
            const auto *call = dyn_cast<CallInst>(u.getUser());
            if (!call || !call->isCallee(&u)) continue;
            if (call->getFunction() == &f)
                recursive = true;
            else if (any_of(call->args(), [](const Use &arg) { return isa<ConstantInt>(arg.get()); }))
                const_entry = true;
        }
        if (recursive && const_entry) return true;
    }
    return false;
}

std::string releasePrimaryFunctionPasses(bool size) {
    const auto growth = [size](const char *passes) { return size ? std::string() : std::string(passes); };
    return "shared-frame-check,sroa<modify-cfg>,early-cse<memssa>,jump-threading,correlated-propagation,"
           "jump-table-to-switch,simplifycfg<switch-range-to-icmp>,instcombine<no-verify-fixpoint>,"
           "aggressive-instcombine,libcalls-shrinkwrap,tailcallelim,frame-check-hoist,"
           "simplifycfg<switch-range-to-icmp>,reassociate,constraint-elimination,"
           "loop-mssa(loop-instsimplify,loop-simplifycfg,licm<no-allowspeculation>,"
                     "loop-rotate,licm<allowspeculation>" + growth(",priced-unswitch") + "),"
           "simplifycfg<switch-range-to-icmp>,instcombine<no-verify-fixpoint>,counted-exit-split,bulk-copy-unroll-limit,"
           "loop(loop-idiom,indvars,simple-loop-unswitch<trivial>," + growth("extra-unswitch,") + "loop-deletion" + growth(",full-unroll") + "),counter-range,"
           "sroa<modify-cfg>," + growth("early-vector-combine,") + "mldst-motion,gvn,shared-tag-forward,sccp,bdce,instcombine<no-verify-fixpoint>,"
           "dfa-jump-threading,jump-threading,correlated-propagation,adce,memcpyopt,dse,"
           "loop-mssa(licm<allowspeculation>),"
           "simplifycfg<switch-range-to-icmp;switch-to-arithmetic;hoist-common-insts;sink-common-insts>,"
           "instcombine<no-verify-fixpoint>";
}

// Single-round function-level release pipeline for partitioned units: keeps all
// high-ROI O3 scalar, loop, memory, and vectorization passes while skipping the
// redundant duplicate rounds that full release only needs around CGSCC inlining
// and the bitcode-round-tripping release tail.
std::string releasePartitionFunctionPasses(bool size, bool jump_threading) {
    const auto growth = [size](const char *passes) { return size ? std::string() : std::string(passes); };
    const char *threading = jump_threading ? "jump-threading,correlated-propagation," : "";
    return std::string("shared-frame-check,sroa<modify-cfg>,early-cse<memssa>,"
           "jump-table-to-switch,simplifycfg<switch-range-to-icmp>,instcombine<no-verify-fixpoint>,") +
           threading +
           "aggressive-instcombine,libcalls-shrinkwrap,tailcallelim,frame-check-hoist,"
           "reassociate,constraint-elimination,"
           "loop-mssa(loop-instsimplify,loop-simplifycfg,licm<no-allowspeculation>,"
                     "loop-rotate,licm<allowspeculation>" + growth(",priced-unswitch") + "),"
           "simplifycfg<switch-range-to-icmp>,counted-exit-split,bulk-copy-unroll-limit,"
           "loop(loop-idiom,indvars,simple-loop-unswitch<trivial>,loop-deletion" + growth(",full-unroll") + "),"
           "counter-range<version>,sroa<modify-cfg>," + growth("early-vector-combine,") +
           "mldst-motion,gvn,shared-tag-forward,sccp,bdce,instcombine<no-verify-fixpoint>,"
           "adce,memcpyopt,dse,drop-unnecessary-assumes,float2int,lower-constant-intrinsics,"
            + growth("masked-cell-unroll,inject-tli-mappings,loop-vectorize,") +
           "drop-unnecessary-assumes<drop-deref>,infer-alignment,loop-load-elim,"
           "simplifycfg<forward-switch-cond;switch-range-to-icmp;switch-to-arithmetic;"
                       "switch-to-lookup;no-keep-loops;hoist-common-insts;sink-common-insts>,"
            + growth("slp-vectorizer,vector-combine,loop-unroll<O3>,") +
           "instcombine<no-verify-fixpoint>,loop-mssa(licm<allowspeculation>),alignment-from-assumptions,"
           "loop-sink,instsimplify,div-rem-pairs,mergeicmps,expand-memcmp,"
           "simplifycfg<switch-range-to-icmp;switch-to-arithmetic;"
                       "hoist-loads-stores-with-cond-faulting;speculate-unpredictables>";
}

std::string releaseHugePartitionFunctionPasses() {
    return "shared-frame-check,sroa<modify-cfg>,early-cse,"
           "simplifycfg<switch-range-to-icmp;switch-to-arithmetic;hoist-common-insts;sink-common-insts>,"
           "instcombine<no-verify-fixpoint>,tailcallelim,frame-check-hoist,"
           "loop-mssa(licm<allowspeculation>,loop-rotate),loop(indvars,loop-deletion),"
           "sccp,adce,dce,"
           "simplifycfg<switch-range-to-icmp;switch-to-arithmetic>";
}

class PreparePartitionFunctionsPass : public PassInfoMixin<PreparePartitionFunctionsPass> {
public:
    PreservedAnalyses run(Module &m, ModuleAnalysisManager &) {
        LLVMModuleRef raw = wrap(&m);
        hirsel_llvm_promote_step_window_only(raw);
        hirsel_scalarize_aggregate_phis(raw, wrap(&m.getContext()), 0);
        return PreservedAnalyses::none();
    }
};

std::string releaseLateFunctionPasses(bool size, bool defer_specialized_unroll) {
    const auto growth = [size](const char *passes) { return size ? std::string() : std::string(passes); };
    const char *unroll = defer_specialized_unroll ? "defer-specialized-unroll,loop-unroll<O3>,"
                                                  : "loop-unroll<O3>,";
    return "drop-unnecessary-assumes,float2int,lower-constant-intrinsics,"
           "loop(loop-rotate<check-exit-count>,loop-deletion,loop-interchange)," + growth("masked-cell-unroll,") + "counter-range<version>,"
            + growth("inject-tli-mappings,loop-vectorize,") + "drop-unnecessary-assumes<drop-deref>,"
           "infer-alignment,loop-load-elim,instcombine<no-verify-fixpoint>,"
           "simplifycfg<forward-switch-cond;switch-range-to-icmp;switch-to-arithmetic;"
                       "switch-to-lookup;no-keep-loops;hoist-common-insts;sink-common-insts>,"
            + growth("slp-vectorizer,vector-combine,") + "instcombine<no-verify-fixpoint>,"
            + growth(unroll) +
           "sroa<preserve-cfg;aggregate-to-vector>,instcombine<no-verify-fixpoint>,"
           "loop-mssa(licm<allowspeculation>),alignment-from-assumptions,"
           "loop-sink,instsimplify,div-rem-pairs,mergeicmps,expand-memcmp,tailcallelim,frame-check-hoist,"
           "simplifycfg<switch-range-to-icmp;switch-to-arithmetic;"
                       "hoist-loads-stores-with-cond-faulting;speculate-unpredictables>";
}

class VectorRemarks : public DiagnosticHandler {
    hirsel_llvm::SourceRemark report;
    void *receiver;
    hirsel_llvm::ReleaseVariant variant;
    DiagnosticHandler *previous;

    static hirsel_llvm::Vectorizer vectorizer(StringRef pass) {
        if (pass == "loop-vectorize") return hirsel_llvm::LoopVectorizer;
        if (pass == "slp-vectorizer") return hirsel_llvm::SLPVectorizer;
        return hirsel_llvm::NoVectorizer;
    }

public:
    VectorRemarks(hirsel_llvm::SourceRemark report, void *receiver,
                  hirsel_llvm::ReleaseVariant variant, DiagnosticHandler *previous)
        : report(report), receiver(receiver), variant(variant), previous(previous) {}

    bool isAnyRemarkEnabled() const override { return true; }
    bool isPassedOptRemarkEnabled(StringRef pass) const override {
        return vectorizer(pass) || (previous && previous->isPassedOptRemarkEnabled(pass));
    }
    bool isMissedOptRemarkEnabled(StringRef pass) const override {
        return vectorizer(pass) || (previous && previous->isMissedOptRemarkEnabled(pass));
    }
    bool isAnalysisRemarkEnabled(StringRef pass) const override {
        return vectorizer(pass) || (previous && previous->isAnalysisRemarkEnabled(pass));
    }

    bool handleDiagnostics(const DiagnosticInfo &diagnostic) override {
        using namespace hirsel_llvm;
        const auto *opt = dyn_cast<DiagnosticInfoIROptimization>(&diagnostic);
        const auto pass = opt && diagnostic.getSeverity() == DS_Remark
            ? vectorizer(opt->getPassName()) : NoVectorizer;
        if (!pass) {
            if (!previous) return false;
            previous->HasErrors |= HasErrors;
            return previous->handleDiagnostics(diagnostic);
        }

        const auto &function = opt->getFunction();
        const auto *scope = function.getSubprogram();
        const auto loc = opt->getLocation();
        if (!scope || !loc.isValid() || !loc.getLine()) return true;
        auto reason = opt->getMsg();
        HirselLlvmRemarkDetails details{reason.data(), reason.size(), variant, pass, 0, 0};
        for (const auto &arg : opt->getArgs()) {
            if (arg.Key == "VectorizationFactor")
                StringRef(arg.Val).getAsInteger(10, details.vector_width);
            else if (arg.Key == "InterleaveCount")
                StringRef(arg.Val).getAsInteger(10, details.interleave);
        }
        auto kind = opt->isPassed() ? VectorPassed : opt->isMissed() ? VectorMissed : VectorAnalysis;
        remark(report, receiver, kind, scope->getName(), function.getName(),
               loc.getRelativePath(), loc.getLine(), &details);
        return true;
    }
};

void reportPipelineSelected(const Module &module, hirsel_llvm::SourceRemark report,
                            void *receiver, hirsel_llvm::ReleaseVariant variant) {
    using namespace hirsel_llvm;
    if (!report) return;
    const HirselLlvmRemarkDetails details{nullptr, 0, variant, NoVectorizer, 0, 0};
    for (const auto &function : module) {
        const auto *scope = function.getSubprogram();
        if (!scope) continue;
        for (const auto &instruction : instructions(function)) {
            const auto &loc = instruction.getDebugLoc();
            if (!loc || !loc.getLine()) continue;
            remark(report, receiver, PipelineSelected, scope->getName(), function.getName(),
                   loc->getFilename(), loc.getLine(), &details);
            break;
        }
    }
}

void runRelease(ReleasePipeline &release, ModulePassManager &pipeline, Module &module,
                hirsel_llvm::SourceRemark report, void *receiver, hirsel_llvm::ReleaseVariant variant) {
    if (!report) {
        release.run(pipeline, "release");
        return;
    }
    auto &context = module.getContext();
    auto previous = context.getDiagnosticHandler();
    context.setDiagnosticHandler(std::make_unique<VectorRemarks>(report, receiver, variant, previous.get()));
    auto restore = scope_exit([&] { context.setDiagnosticHandler(std::move(previous)); });
    release.run(pipeline, "release");
    reportPipelineSelected(module, report, receiver, variant);
}

}

// Whether `module` is a release partition. The mark stays for its parts
// (`with_part`); it names no node, so no object holds it.
extern "C" LLVMBool hirsel_llvm_release_partition(LLVMModuleRef module) {
    return unwrap(module)->getNamedMetadata(PartitionMark) != nullptr;
}

extern "C" LLVMErrorRef hirsel_llvm_optimize_release_partition(
    LLVMModuleRef raw_module, LLVMTargetMachineRef raw_machine, LLVMBool size,
    LLVMBool prepay_steps, CounterRangeReport report, hirsel_llvm::SourceRemark source,
    void *receiver) {
    using namespace hirsel_llvm;
    limit_recursive_entry_inlining(*unwrap(raw_module));
    ReleasePipeline release(raw_module, raw_machine);
    PassBuilder &builder = release.builder;
    registerReleasePasses(builder, report, source, receiver);

    ModulePassManager pipeline;
    pipeline.addPass(GlobalDCEPass());
    if (prepay_steps && hasPrepayCandidate(*unwrap(raw_module))) {
        FunctionPassManager early;
        early.addPass(SROAPass(SROAOptions::ModifyCFG));
        pipeline.addPass(PerFunctionPass(std::move(early)));
        pipeline.addPass(PrepayStepTreesPass());
    }
    if (auto error = builder.parsePassPipeline(pipeline, "inferattrs"))
        return wrap(std::move(error));
    {
        FunctionPassManager pre_inline;
        pre_inline.addPass(MapHomeGroupPass());
        pipeline.addPass(PerFunctionPass(std::move(pre_inline)));
    }
    // As the full pipeline does, specialize the home group, inline the
    // always-inline helpers (within PARTITION_ALWAYS_LIMIT, including
    // cross-partition imports) and drop imported definitions immediately so
    // the function passes optimize only this partition's own definitions.
    pipeline.addPass(AlwaysInlinerPass());
    pipeline.addPass(EliminateAvailableExternallyPass());
    pipeline.addPass(PreparePartitionFunctionsPass());
    if (auto error = builder.parsePassPipeline(pipeline, "rpo-function-attrs"))
        return wrap(std::move(error));

    FunctionPassManager full_threaded, full_no_thread, huge_linear;
    if (auto error = builder.parsePassPipeline(
            full_threaded, releasePartitionFunctionPasses(size,true)))
        return wrap(std::move(error));
    if (auto error = builder.parsePassPipeline(
            full_no_thread, releasePartitionFunctionPasses(size,false)))
        return wrap(std::move(error));
    if (auto error = builder.parsePassPipeline(huge_linear, releaseHugePartitionFunctionPasses()))
        return wrap(std::move(error));
    pipeline.addPass(PartitionFunctionPass(
        std::move(full_threaded), std::move(full_no_thread), std::move(huge_linear)));
    // Keep partitions alias-free for per-part splitting (skip mergefunc).
    if (auto error = builder.parsePassPipeline(pipeline,
            "globaldce,constmerge,rel-lookup-table-converter"))
        return wrap(std::move(error));

    runRelease(release, pipeline, *unwrap(raw_module), source, receiver, LargePartition);
    return LLVMErrorSuccess;
}

extern "C" void hirsel_llvm_size_attributes(LLVMModuleRef module) {
    for (Function &f : *unwrap(module)) {
        if (f.isDeclaration() || f.hasFnAttribute(Attribute::OptimizeNone)) continue;
        f.addFnAttr(Attribute::OptimizeForSize);
        f.addFnAttr(Attribute::MinSize);
    }
}

extern "C" LLVMErrorRef hirsel_llvm_optimize_release(
    LLVMModuleRef raw_module, LLVMTargetMachineRef raw_machine, LLVMBool size, LLVMBool prune,
    LLVMBool prepay_steps, CounterRangeReport report, hirsel_llvm::SourceRemark source, void *receiver, const uint8_t *lent,
    size_t lent_len) {
    limit_recursive_entry_inlining(*unwrap(raw_module));
    ReleasePipeline release(raw_module, raw_machine);
    PassBuilder &builder = release.builder;
    registerReleasePasses(builder, report, source, receiver);
    std::string lend_failure;
    if (lent_len) release.skip_lent();

    ModulePassManager pipeline;
    // Promote slots before outlining the cold metering path so the inliner
    // prices the hot body. A composed program can also discard unreachable bodies.
    if (prune) pipeline.addPass(GlobalDCEPass());
    pipeline.addPass(createModuleToFunctionPassAdaptor(SROAPass(SROAOptions::ModifyCFG)));
    if (prepay_steps) pipeline.addPass(PrepayStepTreesPass());
    if (auto error = builder.parsePassPipeline(pipeline,
        "hotcoldsplit,inferattrs,function<eager-inv>(simplifycfg,sroa<modify-cfg>,early-cse),"
        "ipsccp,globalopt,"
        "function<eager-inv>(mem2reg,instcombine<no-verify-fixpoint>,simplifycfg<switch-range-to-icmp>)"))
        return wrap(std::move(error));
    pipeline.addPass(createModuleToFunctionPassAdaptor(MapHomeGroupPass()));
    if (auto error = builder.parsePassPipeline(pipeline, "always-inline,function(shared-frame-check)"))
        return wrap(std::move(error));

    // Select the pinned Oz or O3 threshold before running the inliner.
    auto params = size ? getInlineParams(InlineConstants::OptMinSizeThreshold) : getInlineParamsFromOptLevel(3);
    ModuleInlinerWrapperPass inliner(params,false,
        InlineContext{ThinOrFullLTOPhase::None, InlinePass::CGSCCInliner},
        InliningAdvisorMode::Default,4);
    ModulePassManager inline_analyses;
    if (auto error = builder.parsePassPipeline(inline_analyses,
        "require<globals-aa>,function(invalidate<aa>),require<profile-summary>"))
        return wrap(std::move(error));
    inliner.addModulePass(std::move(inline_analyses));
    if (auto error = builder.parsePassPipeline(inliner.getPM(),
        "function-attrs<skip-non-recursive-function-attrs>,argpromotion,"
        "function<eager-inv;no-rerun>(" + releasePrimaryFunctionPasses(size) + "),"
        "function-attrs,function(require<should-not-run-function-passes>)"))
        return wrap(std::move(error));
    inliner.addLateModulePass(createModuleToFunctionPassAdaptor(
        InvalidateAnalysisPass<ShouldNotRunFunctionPassesAnalysis>()));
    if (lent_len) pipeline.addPass(LendPass(StringRef((const char *)lent, lent_len), &lend_failure));
    pipeline.addPass(std::move(inliner));

    if (auto error = builder.parsePassPipeline(pipeline,
        "deadargelim,globalopt,globaldce,rpo-function-attrs,recompute-globalsaa,"
        "function<eager-inv>(" + releaseLateFunctionPasses(size,true) + "),"
        "globaldce,constmerge,mergefunc,rel-lookup-table-converter"))
        return wrap(std::move(error));

    runRelease(release, pipeline, *unwrap(raw_module), source, receiver, hirsel_llvm::FullRelease);
    if (!lend_failure.empty())
        return wrap(make_error<StringError>(lend_failure, inconvertibleErrorCode()));
    return LLVMErrorSuccess;
}

extern "C" void hirsel_llvm_if_convert_guarded_checks(LLVMModuleRef module) {
    for (Function &function : *unwrap(module))
        if (!function.isDeclaration()) hirsel_llvm::ifConvertGuardedChecks(function);
}

extern "C" LLVMErrorRef hirsel_llvm_growth_arms_back(LLVMModuleRef module,
                                                     LLVMTargetMachineRef machine) {
    ReleasePipeline release(module, machine);
    ModulePassManager pipeline;
    pipeline.addPass(GrowthArmsBackPass());
    pipeline.addPass(GlobalDCEPass());
    release.run(pipeline, "growth-arms-back");
    return LLVMErrorSuccess;
}

// Keep the late inliner over the composed program or its still-lent library.
extern "C" LLVMErrorRef hirsel_llvm_specialize_release(LLVMModuleRef module,
                                                      LLVMTargetMachineRef machine,
                                                      LLVMBool has_lent) {
    ReleasePipeline release(module, machine);
    ModulePassManager pipeline;
    if (has_lent) release.skip_lent();
    release.track_inlining();
    if (auto error = release.builder.parsePassPipeline(pipeline,
        "cgscc(argpromotion),ipsccp,cgscc(inline)"))
        return wrap(std::move(error));
    pipeline.addPass(createModuleToFunctionPassAdaptor(SharedFrameCheckPass()));
    release.run(pipeline, "specialize");
    return LLVMErrorSuccess;
}

extern "C" LLVMErrorRef hirsel_llvm_drop_lent(LLVMModuleRef module, LLVMTargetMachineRef machine) {
    return runPasses(module, machine, "specialize", "elim-avail-extern");
}

extern "C" LLVMErrorRef hirsel_llvm_cleanup_release(LLVMModuleRef module,
                                                   LLVMTargetMachineRef machine, LLVMBool size) {
    // Specialize inlining leaves internal functions with no callers; dropping
    // them here spares each its release tail and its own part's code
    // generation. The tail (`hirsel_llvm_release_tail`) then runs per function.
    // The recursive-leaf inliner ran since: each inlined leaf brought its
    // entry check into the frame its recursive caller already checked.
    ReleasePipeline release(module, machine);
    ModulePassManager pipeline;
    if (!size) pipeline.addPass(createModuleToFunctionPassAdaptor(DeferredUnrollPass()));
    pipeline.addPass(createModuleToFunctionPassAdaptor(SharedFrameCheckPass()));
    if (auto error = release.builder.parsePassPipeline(pipeline, "cgscc(argpromotion),globaldce"))
        return wrap(std::move(error));
    release.run(pipeline, "cleanup");
    return LLVMErrorSuccess;
}

extern "C" LLVMErrorRef hirsel_llvm_sweep_release(LLVMModuleRef module,
                                                 LLVMTargetMachineRef machine) {
    // The tail leaves more internal functions with no callers.
    return runPasses(module, machine, "cleanup", "globaldce");
}

// Both object emitters call this on the module they are about to lower.
extern "C" void hirsel_llvm_spill_caller_registers(LLVMModuleRef module) {
    for (Function &f : *unwrap(module)) hirsel_llvm::context_register::spillCallerRegister(f);
}

extern "C" LLVMBool hirsel_llvm_emit_object(LLVMTargetMachineRef machine, LLVMModuleRef module,
                                          char **message, LLVMMemoryBufferRef *buffer) {
    // LLVM's legacy codegen pass manager exposes no before/after callbacks.
    hirsel_llvm::PassCost cost("object-emission", *unwrap(module));
    auto &tm = *reinterpret_cast<TargetMachine *>(machine);
    auto &m = *unwrap(module);
    // PACK reaches sections. A live unit body must not retain its unused weak adapters.
    if (m.getNamedMetadata("hirsel.function_sections")) tm.Options.FunctionSections = true;
    m.setDataLayout(tm.createDataLayout());
    hirsel_llvm_spill_caller_registers(module);
    SmallVector<char, 0> bytes;
    raw_svector_ostream stream(bytes);
    hirsel_llvm::FramePassManager passes;
    if (tm.addPassesToEmitFile(passes, stream, nullptr, CodeGenFileType::ObjectFile) || !passes.hasFrameBound()) {
        *message = LLVMCreateMessage("the target cannot emit an object with bounded machine frames");
        return 1;
    }
    passes.run(m);
    if (!passes.frameError.empty()) {
        *message = LLVMCreateMessage(passes.frameError.c_str());
        return 1;
    }
    *buffer = LLVMCreateMemoryBufferWithMemoryRangeCopy(bytes.data(), bytes.size(), "hirsel-core");
    return 0;
}
