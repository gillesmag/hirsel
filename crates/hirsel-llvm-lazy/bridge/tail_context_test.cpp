// Share the private part writer with the native driver test. This executable
// is built only for tests.
#include "parts.cpp"
#include <functional>
#include <llvm/IR/IRBuilder.h>
#include <llvm/Support/TargetSelect.h>
#include <llvm/TargetParser/Host.h>

namespace {
std::unique_ptr<TargetMachine> test_machine(StringRef &facts) {
    auto setting = [](StringRef &remaining) {
        auto [line, rest] = remaining.split('\n');
        remaining = rest;
        return line.split(' ').second;
    };
    StringRef settings = facts;
    Triple triple(setting(settings));
    StringRef cpu = setting(settings), features = setting(settings);
    std::string error;
    const Target *target = TargetRegistry::lookupTarget(triple, error);
    if (!target) return nullptr;
    // The native release machine from the driver. Every property it
    // contributes to the key must agree with the reconstructed machine.
    auto machine = std::unique_ptr<TargetMachine>(target->createTargetMachine(
        triple, cpu, features, TargetOptions(), Reloc::PIC_, std::nullopt,
        CodeGenOptLevel::Aggressive));
    if (!machine || !facts.consume_front(machine_text(*machine))) return nullptr;
    return machine;
}

// A deferred object always reads its part back from bitcode. The order
// LLVM encountered the uses of a value must not change those bytes.
int deferred_use_order() {
    LLVMContext context;
    Module module("library", context);
    Triple triple(sys::getDefaultTargetTriple());
    std::string error;
    const Target *target = TargetRegistry::lookupTarget(triple, error);
    if (!target) {
        errs() << error << '\n';
        return 2;
    }
    auto machine = std::unique_ptr<TargetMachine>(target->createTargetMachine(
        triple, "generic", "", TargetOptions(), Reloc::PIC_, std::nullopt,
        CodeGenOptLevel::Aggressive));
    if (!machine) return 2;
    module.setTargetTriple(triple);
    module.setDataLayout(machine->createDataLayout());
    Type *word = Type::getInt64Ty(context);
    auto *f = Function::Create(FunctionType::get(word, {word}, false),
                               GlobalValue::ExternalLinkage, "entry", module);
    IRBuilder<> builder(BasicBlock::Create(context, "", f));
    auto *arg = f->getArg(0);
    auto *left = builder.CreateAdd(arg, builder.getInt64(1));
    auto *right = builder.CreateSub(arg, builder.getInt64(2));
    builder.CreateRet(builder.CreateXor(left, right));
    auto encode = [&] {
        std::string bytes;
        auto deliver = [](void *out, const char *, size_t, int, const uint8_t *code, size_t len) {
            static_cast<std::string *>(out)->assign(reinterpret_cast<const char *>(code), len);
        };
        char *message = nullptr;
        if (hirsel_llvm_emit_parts(wrap(&module), reinterpret_cast<LLVMTargetMachineRef>(machine.get()),
                                   1, nullptr, nullptr, nullptr, &bytes, 0, nullptr, nullptr, deliver, &message)) {
            errs() << message << '\n';
            free(message);
            return std::string();
        }
        return bytes;
    };
    auto first = encode();
    arg->reverseUseList();
    auto second = encode();
    if (!first.empty() && first == second) return 0;
    errs() << "deferred library bitcode changes with use-list order\n";
    return 1;
}

// LLVM backpatches an object header after writing its payload. Exercise
// patches on either side of a flush and across it, then reuse the stream.
int object_stream_patches() {
    auto file = cantFail(open_part_spool(nullptr));
    hirsel_llvm::ObjectStream stream(file);
    std::string io_error, backend_error;
    std::vector<std::pair<hirsel_llvm::ObjectRange, std::string>> objects;
    for (size_t length : {128u, 65536u, 17u}) {
        std::string expected(length, 'a');
        stream.write(expected.data(), length / 2);
        if (length != 17) stream.flush();
        stream.write(expected.data() + length / 2, length - length / 2);
        for (size_t at : {size_t(0), length / 2 - 1, length - 2}) {
            stream.pwrite("xy", 2, at);
            expected.replace(at, 2, "xy");
        }
        auto rewrite = [](MutableArrayRef<char> bytes) {
            bytes.back() = 'z';
            return Error::success();
        };
        expected.back() = 'z';
        objects.emplace_back(stream.finish(true, rewrite, io_error, backend_error), std::move(expected));
        if (!io_error.empty() || !backend_error.empty()) return 1;
    }
    for (auto &[range, expected] : objects) {
        SmallVector<char, 0> bytes;
        if (!range.read(bytes, io_error) || StringRef(bytes.data(), bytes.size()) != expected) return 1;
    }
    return 0;
}

int part_delivery() {
    if (object_stream_patches()) return 1;
    InitializeNativeTargetAsmPrinter();
    LLVMContext context;
    Triple triple(sys::getDefaultTargetTriple());
    std::string error;
    const Target *target = TargetRegistry::lookupTarget(triple, error);
    if (!target) return 2;
    auto machine = std::unique_ptr<TargetMachine>(target->createTargetMachine(
        triple, "generic", "", TargetOptions(), Reloc::PIC_, std::nullopt,
        CodeGenOptLevel::Aggressive));
    if (!machine) return 2;
    auto encode = [&](StringRef name, unsigned value, bool allowed) {
        Module module("delivery", context);
        module.setTargetTriple(triple);
        module.setDataLayout(machine->createDataLayout());
        auto *word = Type::getInt64Ty(context);
        auto *f = Function::Create(FunctionType::get(word, {}, false),
                                   GlobalValue::ExternalLinkage, name, module);
        if (allowed) f->addFnAttr("hirsel-native-frame-limit", "4096");
        IRBuilder<> builder(BasicBlock::Create(context, "", f));
        builder.CreateRet(builder.getInt64(value));
        SmallVector<char, 0> code;
        bitcode(module, code);
        return std::string(code.data(), code.size());
    };
    struct Run {
        std::vector<std::string> objects;
        std::string error;
    };
    auto generate = [&](ArrayRef<std::string> code, unsigned jobs, size_t refuse = SIZE_MAX) {
        Run result;
        struct Input {
            ArrayRef<std::string> code;
            size_t refuse;
            mutable std::mutex mutex;
            mutable std::condition_variable entered;
            mutable bool saw_later = false;
        } input{code, refuse};
        SmallVector<const uint8_t *, 4> pointers(code.size(), nullptr);
        SmallVector<size_t, 4> lengths;
        for (auto &part : code) lengths.push_back(part.size());
        auto read = [](const void *context, size_t i, uint8_t *bytes, size_t length) {
            // The input bytes themselves are immutable for all workers.
            auto &input = *static_cast<const Input *>(context);
            // The largest part starts first even at one job. Do not let
            // ordinal zero read until ordinal one enters the worker.
            if (input.code.size() == 3 && i < 2) {
                std::unique_lock lock(input.mutex);
                if (i == 0) input.entered.wait(lock, [&] { return input.saw_later; });
                else {
                    input.saw_later = true;
                    input.entered.notify_all();
                }
            }
            if (i == input.refuse || input.code[i].size() != length) return 0;
            memcpy(bytes, input.code[i].data(), length);
            return 1;
        };
        auto deliver = [](void *out, const uint8_t *bytes, size_t length) {
            static_cast<Run *>(out)->objects.emplace_back(reinterpret_cast<const char *>(bytes), length);
        };
        char *error = nullptr;
        bool failed = hirsel_llvm_generate_parts(
            reinterpret_cast<LLVMTargetMachineRef>(machine.get()),
            pointers.data(), lengths.data(), code.size(), jobs, nullptr,
            read, &input, deliver, &result, &error);
        if (failed) result.error = error ? error : "missing backend diagnostic";
        std::free(error);
        return result;
    };
    std::vector<std::string> code = {
        encode("a", 1, true),
        encode(std::string(5000, 'b'), 2, true),
        encode("last", 3, true),
    };
    if (code[1].size() <= code[0].size() || code[1].size() <= code[2].size()) return 2;
    std::vector<std::string> expected;
    for (const auto &part : code) {
        auto one = generate(ArrayRef<std::string>(&part, 1), 1);
        if (!one.error.empty() || one.objects.size() != 1) return 2;
        expected.push_back(std::move(one.objects.front()));
    }
    for (unsigned jobs : {1u, 2u}) {
        auto run = generate(code, jobs);
        if (!run.error.empty() || run.objects != expected) {
            errs() << "delivered objects differ from individually generated inputs: " << run.error << '\n';
            return 1;
        }
    }
    std::vector<std::string> refused = {
        encode("first", 1, false),
        encode(std::string(6000, 'x'), 2, false),
    };
    auto first = generate(ArrayRef<std::string>(&refused[0], 1), 1);
    auto second = generate(ArrayRef<std::string>(&refused[1], 1), 1);
    auto batch = generate(refused, 2);
    if (!StringRef(first.error).contains("FAIL-17: first") || second.error.empty() ||
        first.error == second.error || batch.error != first.error || !batch.objects.empty()) {
        errs() << "wrong error precedence in part delivery: " << batch.error << '\n';
        return 1;
    }
    auto read_failure = generate(code, 2, 1);
    auto backend_first = generate(refused, 2, 1);
    if (read_failure.error != "could not read deferred LLVM part bitcode" ||
        !read_failure.objects.empty() || backend_first.error != first.error ||
        !backend_first.objects.empty()) {
        errs() << "read failure changed native delivery or its error precedence\n";
        return 1;
    }
    {
        hirsel_llvm::PartBytes::Credit turn(part_bytes, std::numeric_limits<size_t>::max());
    }
    return generate(code, 2).objects == expected ? 0 : 1;
}

std::string decoded_part(StringRef code) {
    LLVMContext context;
    auto part = cantFail(parseBitcodeFile(MemoryBufferRef(code, "test-tail"), context));
    std::string text;
    raw_string_ostream out(text);
    // Compare what LLVM decodes, including the recorded use-list order.
    // Reading bitcode can normalize its attribute encoding.
    part->print(out, nullptr, /*ShouldPreserveUseListOrder=*/true);
    return text;
}

// The key law: the part's key read back from its bitcode in another context
// is the key the build computed in memory, and each change to a fact the
// part's code is a function of changes it. Reading bitcode resets each
// intrinsic declaration's attributes to the intrinsic's own
// (`UpgradeIntrinsicFunction`), so a part that declares an intrinsic is not
// the built part once read back; for it, the key read back is the key of the
// part read back again. Returns whether the read-back key was the built key.
enum class Law { Built, Reread, Broken };
Law key_law(StringRef input, StringRef ir) {
    auto read = [](StringRef code, LLVMContext &context) {
        context.setDiscardValueNames(true);
        return cantFail(parseBitcodeFile(MemoryBufferRef(code, "test-tail"), context));
    };
    auto key = [&](function_ref<void(Module &)> change) {
        LLVMContext context;
        auto part = read(input, context);
        change(*part);
        return hirsel_key::module_key(*part);
    };
    hirsel_key::Digest built;
    if (ir.size() != built.size()) return Law::Broken;
    memcpy(built.data(), ir.data(), built.size());
    auto own = [](Module &part) -> Function & {
        for (Function &f : part)
            if (!f.isDeclaration()) return f;
        report_fatal_error("a tail input defines its function");
    };
    hirsel_key::Digest base = key([](Module &) {});
    bool intrinsic = false;
    {
        LLVMContext context;
        auto part = read(input, context);
        for (Function &f : *part) intrinsic |= f.isIntrinsic();
    }
    if (!intrinsic && base != built) {
        errs() << "the key of the part read back differs from the built key\n";
        return Law::Broken;
    }
    if (intrinsic) {
        LLVMContext context;
        auto part = read(input, context);
        SmallVector<char, 0> code;
        bitcode(*part, code);
        LLVMContext again;
        if (hirsel_key::module_key(*read(StringRef(code.data(), code.size()), again)) != base) {
            errs() << "the key of the part read back twice differs from the key read back once\n";
            return Law::Broken;
        }
    }
    std::pair<const char *, std::function<bool(Module &)>> changes[] = {
        {"a function attribute", [&](Module &part) {
             Function &f = own(part);
             if (f.hasFnAttribute(Attribute::Cold)) f.removeFnAttr(Attribute::Cold);
             else f.addFnAttr(Attribute::Cold);
             return true;
         }},
        {"a debug location's line", [&](Module &part) {
             for (BasicBlock &b : own(part))
                 for (Instruction &i : b)
                     if (DILocation *at = i.getDebugLoc()) {
                         i.setDebugLoc(DILocation::get(at->getContext(), at->getLine() + 1, at->getColumn(),
                                                       at->getScope(), at->getInlinedAt()));
                         return true;
                     }
             return false;
         }},
        {"a global initializer", [&](Module &part) {
             for (GlobalVariable &g : part.globals())
                 if (g.hasInitializer()) {
                     Constant *init = g.getInitializer();
                     g.setInitializer(init->isNullValue() ? UndefValue::get(init->getType())
                                                          : Constant::getNullValue(init->getType()));
                     return true;
                 }
             return false;
         }},
        {"the data layout", [&](Module &part) {
             part.setDataLayout(part.getDataLayoutStr() + "-ni:1");
             return true;
         }},
    };
    for (auto &[what, change] : changes) {
        bool changed = false;
        if (key([&](Module &part) { changed = change(part); }) == base) {
            if (!changed) continue;
            errs() << "changing " << what << " keeps the part's key\n";
            return Law::Broken;
        }
        if (!changed) report_fatal_error("an unchanged part changed its key");
    }
    return intrinsic ? Law::Reread : Law::Built;
}
} // namespace

int main(int argc, char **argv) {
    InitializeNativeTarget();
    if (argc == 2 && StringRef(argv[1]) == "--deferred-use-order") return deferred_use_order();
    if (argc == 2 && StringRef(argv[1]) == "--part-delivery") return part_delivery();
    if (argc != 5) return 2;
    auto key = MemoryBuffer::getFile(argv[1]);
    auto input = MemoryBuffer::getFile(argv[2]);
    auto cached = MemoryBuffer::getFile(argv[3]);
    auto ir = MemoryBuffer::getFile(argv[4]);
    if (!key || !input || !cached || !ir) return 2;
    Law law = key_law((*input)->getBuffer(), (*ir)->getBuffer());
    if (law == Law::Broken) return 1;
    // The driver test requires some part to meet the built key exactly.
    if (law == Law::Built) outs() << "built key\n";
    StringRef facts = (*key)->getBuffer();
    auto machine = test_machine(facts);
    if (!machine) return 2;
    bool changed = facts.consume_front(TailChangedKey);
    if (!changed && !facts.consume_front(TailUnchangedKey)) return 2;

    LLVMContext context;
    context.setDiscardValueNames(true);
    auto module = cantFail(parseBitcodeFile((*input)->getMemBufferRef(), context));
    Function *own = nullptr;
    for (Function &f : *module)
        if (!f.isDeclaration()) own = &f;
    if (!own) return 2;
    while (!facts.empty()) {
        auto [line, rest] = facts.split('\n');
        facts = rest;
        auto [name, attributes] = line.split(' ');
        auto [link, tail] = attributes.split(' ');
        unsigned linkage, visibility;
        GlobalValue *value = module->getNamedValue(name);
        if (!value || link.getAsInteger(10, linkage) ||
            tail.split(' ').first.getAsInteger(10, visibility))
            return 2;
        // External declarations in the part stand in for other bodies.
        if (!value->isDeclaration()) {
            value->setVisibility(static_cast<GlobalValue::VisibilityTypes>(visibility));
            value->setLinkage(static_cast<GlobalValue::LinkageTypes>(linkage));
        }
    }
    SmallVector<MDNode *, 8> debug;
    if (auto *bindings = module->getNamedMetadata(tail_debug_bindings))
        append_range(debug, bindings->operands());
    auto *tail = hirsel_llvm_tail_open(wrap(module.get()),
        reinterpret_cast<LLVMTargetMachineRef>(machine.get()));
    hirsel_llvm_tail_run(tail, wrap(own), changed);
    hirsel_llvm_tail_close(tail);

    SmallVector<char, 0> rebuilt;
    part_bitcode(*module, *own, asm_lines(*module), rebuilt, nullptr, &debug);
    std::string orders;
    use_orders(*own, orders);
    StringRef expected = (*cached)->getBuffer();
    uint64_t size;
    if (expected.size() < sizeof size) return 2;
    memcpy(&size, expected.data(), sizeof size);
    expected = expected.drop_front(sizeof size);
    if (size > expected.size()) return 2;
    if (decoded_part(expected.take_front(size)) != decoded_part({rebuilt.data(), rebuilt.size()}) ||
        expected.drop_front(size) != orders) {
        errs() << own->getName() << ": rebuilt and cached tails differ\n";
        return 1;
    }
}
