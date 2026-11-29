// FAIL-17, after register allocation and prologue/epilogue insertion.
#pragma once

#include <llvm/CodeGen/MachineFrameInfo.h>
#include <llvm/CodeGen/MachineFunctionPass.h>
#include <llvm/CodeGen/Passes.h>
#include <llvm/Target/TargetMachine.h>
#include <llvm/IR/LegacyPassManager.h>
#include <llvm/Support/MathExtras.h>

namespace hirsel_llvm {
class FrameBound : public llvm::MachineFunctionPass {
    inline static char ID;
    std::string &error;
public:
    explicit FrameBound(std::string &error) : MachineFunctionPass(ID), error(error) {}
    void getAnalysisUsage(llvm::AnalysisUsage &usage) const override {
        usage.setPreservesAll();
        MachineFunctionPass::getAnalysisUsage(usage);
    }
    bool runOnMachineFunction(llvm::MachineFunction &mf) override {
        if (!error.empty()) return false;
        const auto &frame = mf.getFrameInfo();
        const auto &f = mf.getFunction();
        auto limit = f.getFnAttribute("hirsel-native-frame-limit");
        uint64_t ceiling;
        const auto refuse = [&](llvm::Twine why) {
            error = ("FAIL-17: " + f.getName() + " " + why).str();
        };
        if (!limit.isValid() || limit.getValueAsString().getAsInteger(10, ceiling)) {
            refuse("has no native frame ceiling");
            return false;
        }
        if (frame.hasVarSizedObjects() || frame.hasOpaqueSPAdjustment()) {
            refuse("needs a dynamically sized native frame");
            return false;
        }
        for (int i = frame.getObjectIndexBegin(); i < frame.getObjectIndexEnd(); ++i) {
            if (!frame.isDeadObjectIndex(i) && frame.hasScalableStackID(i)) {
                refuse("needs a scalable native frame");
                return false;
            }
        }
        // PEI includes spills, callee saves and fixed outgoing argument areas.
        // A target can also push arguments at a call or realign the stack.
        // A leaf may use the x86-64 or Darwin AArch64 128-byte red zone.
        const auto &triple = mf.getTarget().getTargetTriple();
        uint64_t bytes = frame.getStackSize();
        bytes = llvm::SaturatingAdd(bytes, frame.getMaxCallFrameSize());
        bytes = llvm::SaturatingAdd(bytes, frame.getMaxAlign().value() - 1);
        if (triple.getArch() == llvm::Triple::x86_64)
            bytes = llvm::SaturatingAdd(bytes, uint64_t(8)); // return PC
        if (!f.hasFnAttribute(llvm::Attribute::NoRedZone) &&
            (triple.getArch() == llvm::Triple::x86_64 || triple.isOSDarwin()))
            bytes = llvm::SaturatingAdd(bytes, uint64_t(128));
        if (bytes > ceiling)
            refuse("needs a native frame bounded by " + llvm::Twine(bytes) +
                   " bytes, past the " + llvm::Twine(ceiling) + "-byte ceiling");
        return false;
    }
};

class FramePassManager : public llvm::legacy::PassManager {
    bool installed = false;
public:
    std::string frameError;
    void add(llvm::Pass *pass) override {
        bool pei = pass->getPassID() == &llvm::PrologEpilogCodeInserterID;
        llvm::legacy::PassManager::add(pass);
        if (pei) {
            llvm::legacy::PassManager::add(new FrameBound(frameError));
            installed = true;
        }
    }
    bool hasFrameBound() const { return installed; }
};
}
