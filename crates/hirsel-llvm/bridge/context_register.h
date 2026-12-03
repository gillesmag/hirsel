#pragma once

#include <llvm/IR/InstIterator.h>
#include <llvm/IR/IntrinsicInst.h>
#include <llvm/IR/Module.h>

namespace hirsel_llvm::context_register {
using namespace llvm;

// The producer records the register on every private body, including
// declarations in another partition. A nested C entry can switch the register.
static StringRef contextRegister(const Function &F) {
  auto Attr = F.getFnAttribute("hirsel-context-register");
  return Attr.isValid() ? Attr.getValueAsString() : StringRef();
}

// hirsel_core_layout::Target::context_register
static StringRef targetRegister(const Module &M) {
  switch (M.getTargetTriple().getArch()) {
  case Triple::x86_64: return "r15";
  case Triple::aarch64: return "x21";
  default: return StringRef();
  }
}

static bool namesRegister(const IntrinsicInst &Call, StringRef Register) {
  auto *Node = dyn_cast<MDNode>(cast<MetadataAsValue>(Call.getArgOperand(0))->getMetadata());
  auto *Name = Node && Node->getNumOperands() == 1 ? dyn_cast<MDString>(Node->getOperand(0)) : nullptr;
  return Name && Name->getString() == Register;
}

static bool readsContext(const Instruction *I, StringRef Register) {
  auto *Read = dyn_cast_or_null<IntrinsicInst>(I);
  if (Register.empty() || !Read || Read->getIntrinsicID() != Intrinsic::read_register)
    return false;
  return namesRegister(*Read, Register);
}

// Calls (including a wait and resume) preserve the current pin. Only an
// inlined external entry can switch it in the middle of this function.
static bool switches(const Function &F) {
  return any_of(instructions(F), [](const Instruction &I) {
    auto *Call = dyn_cast<IntrinsicInst>(&I);
    return Call && (Call->getIntrinsicID() == Intrinsic::write_register ||
                    Call->getIntrinsicID() == Intrinsic::write_volatile_register);
  });
}

// After a boundary wrapper is inlined, even its restore can sit at a join.
// If every write selects bits read from this pin, induction on the executed
// writes proves that the incoming pin is the only value ever installed.
static bool removeIdentityWrites(Function &F, StringRef Register) {
  SmallVector<IntrinsicInst *, 8> Writes;
  SmallVector<Value *, 8> Values;
  for (Instruction &I : instructions(F)) {
    auto *Call = dyn_cast<IntrinsicInst>(&I);
    if (!Call || (Call->getIntrinsicID() != Intrinsic::write_register &&
                  Call->getIntrinsicID() != Intrinsic::write_volatile_register)) continue;
    if (Call->getIntrinsicID() == Intrinsic::write_volatile_register ||
        !namesRegister(*Call, Register)) return false;
    Writes.push_back(Call);
    Values.push_back(Call->getArgOperand(1));
  }
  SmallPtrSet<Value *, 16> Seen;
  while (!Values.empty()) {
    Value *V = Values.pop_back_val();
    if (!Seen.insert(V).second || readsContext(dyn_cast<Instruction>(V), Register)) continue;
    if (auto *Phi = dyn_cast<PHINode>(V)) {
      append_range(Values, Phi->incoming_values());
    } else if (auto *Sel = dyn_cast<SelectInst>(V)) {
      Values.push_back(Sel->getTrueValue());
      Values.push_back(Sel->getFalseValue());
    } else {
      return false;
    }
  }
  for (auto *Write : Writes) Write->eraseFromParent();
  return !Writes.empty();
}

// Inlining and tail recursion can move a body's read into another block or
// leave several reads. Recover the single incoming SSA value on either path.
static bool hoistReads(Function &F) {
  auto Register = contextRegister(F);
  if (Register.empty()) return false;
  bool RemovedWrites = removeIdentityWrites(F, Register);
  if (!RemovedWrites && switches(F)) return false;
  SmallVector<Instruction *, 4> Reads;
  for (Instruction &I : instructions(F))
    if (readsContext(&I, Register)) Reads.push_back(&I);
  if (Reads.empty()) return RemovedWrites;
  auto *First = Reads.front();
  auto Pos = F.getEntryBlock().getFirstInsertionPt();
  bool Moved = First != &*Pos;
  if (Moved) First->moveBefore(Pos);
  for (Instruction *Read : drop_begin(Reads)) {
    Read->replaceAllUsesWith(First);
    Read->eraseFromParent();
  }
  // The pointer is as invariant as its bits, and there is one of it: each
  // inlined body brought its own view of the bits, and the Step window is
  // promoted by the pointer that names it, so a debit through a second view
  // would be lost under the first one's cached window. Frame-check hoisting
  // must not make a path bypass the definition either.
  SmallVector<IntToPtrInst *, 4> Casts;
  for (User *U : First->users())
    if (auto *Cast = dyn_cast<IntToPtrInst>(U)) Casts.push_back(Cast);
  if (!Casts.empty()) {
    auto *Pointer = Casts.front();
    if (Pointer->getPrevNode() != First) {
      Pointer->moveAfter(First);
      Moved = true;
    }
    for (auto *Cast : drop_begin(Casts)) {
      if (Cast->getType() != Pointer->getType()) {
        if (Cast->getParent() != First->getParent()) Cast->moveAfter(Pointer);
      } else {
        Cast->replaceAllUsesWith(Pointer);
        Cast->eraseFromParent();
      }
      Moved = true;
    }
  }
  return RemovedWrites || Moved || Reads.size() > 1;
}

// An external entry reads its caller's register once and writes it back at
// each return. Held in a register, that value takes a callee-saved register
// from the whole body (Etc::GameOfLife reloaded its grid width in the cell
// loop). It moves to a frame slot just before code generation: volatile
// accesses, since nothing after this may promote it again.
static void spillCallerRegister(Function &F) {
  // In a leaf the saved value can stay in a caller-saved register. Forcing
  // a spill there gives even register-only kernels a stack frame.
  if (F.isDeclaration() || none_of(instructions(F), [](const Instruction &I) {
        return isa<CallBase>(I) && !isa<IntrinsicInst>(I);
      })) return;
  auto Register = targetRegister(*F.getParent());
  SmallVector<IntrinsicInst *, 2> Saves;
  for (Instruction &I : instructions(F)) {
    if (!readsContext(&I, Register) || I.use_empty()) continue;
    if (all_of(I.uses(), [&](const Use &U) {
          auto *Write = dyn_cast<IntrinsicInst>(U.getUser());
          return Write && Write->getIntrinsicID() == Intrinsic::write_register &&
                 U.getOperandNo() == 1 && namesRegister(*Write, Register);
        }))
      Saves.push_back(cast<IntrinsicInst>(&I));
  }
  for (IntrinsicInst *Save : Saves) {
    auto *Slot = new AllocaInst(Save->getType(), F.getDataLayout().getAllocaAddrSpace(),
                                "caller.register", F.getEntryBlock().getFirstInsertionPt());
    SmallVector<Use *, 2> Restores(make_pointer_range(Save->uses()));
    for (Use *U : Restores)
      U->set(new LoadInst(Save->getType(), Slot, "", /*isVolatile=*/true,
                          cast<Instruction>(U->getUser())->getIterator()));
    new StoreInst(Save, Slot, /*isVolatile=*/true, std::next(Save->getIterator()));
  }
}
} // namespace hirsel_llvm::context_register
