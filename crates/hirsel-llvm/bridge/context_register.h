#pragma once

#include <llvm/IR/InstIterator.h>
#include <llvm/IR/IntrinsicInst.h>

namespace hirsel_llvm::context_register {
using namespace llvm;

// The producer records the register on every private body, including
// declarations in another partition. A nested C entry can switch the register.
static StringRef contextRegister(const Function &F) {
  auto Attr = F.getFnAttribute("hirsel-context-register");
  return Attr.isValid() ? Attr.getValueAsString() : StringRef();
}

static bool readsContext(const Instruction *I, StringRef Register) {
  auto *Read = dyn_cast_or_null<IntrinsicInst>(I);
  if (Register.empty() || !Read || Read->getIntrinsicID() != Intrinsic::read_register)
    return false;
  auto *Node = dyn_cast<MDNode>(cast<MetadataAsValue>(Read->getArgOperand(0))->getMetadata());
  auto *Name = Node && Node->getNumOperands() == 1 ? dyn_cast<MDString>(Node->getOperand(0)) : nullptr;
  return Name && Name->getString() == Register;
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

// Inlining and tail recursion can move a body's read into another block or
// leave several reads. Recover the single incoming SSA value on either path.
static bool hoistReads(Function &F) {
  auto Register = contextRegister(F);
  if (Register.empty() || switches(F)) return false;
  SmallVector<Instruction *, 4> Reads;
  for (Instruction &I : instructions(F))
    if (readsContext(&I, Register)) Reads.push_back(&I);
  if (Reads.empty()) return false;
  auto *First = Reads.front();
  auto Pos = F.getEntryBlock().getFirstInsertionPt();
  bool Moved = First != &*Pos;
  if (Moved) First->moveBefore(Pos);
  for (Instruction *Read : drop_begin(Reads)) {
    Read->replaceAllUsesWith(First);
    Read->eraseFromParent();
  }
  // The pointer is as invariant as its bits. Frame-check hoisting must not
  // make a path bypass its definition when it is also used in the body.
  SmallVector<IntToPtrInst *, 4> Casts;
  for (User *U : First->users())
    if (auto *Cast = dyn_cast<IntToPtrInst>(U)) Casts.push_back(Cast);
  for (auto *Cast : Casts) {
    if (Cast->getParent() == First->getParent()) continue;
    Cast->moveAfter(First);
    Moved = true;
  }
  return Moved || Reads.size() > 1;
}
} // namespace hirsel_llvm::context_register
