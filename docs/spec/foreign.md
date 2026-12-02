# Foreign calls

A package may call native code that it ships as a pinned static archive. The package keeps
the native code behind a **foreign module**. This is a module of signatures only, and no
other package can name it. The package's ordinary modules wrap those signatures in a safe
API, and that API is what other packages use. A call into native code takes a `Foreign[I]`
capability that only an entry grant makes. Arguments and results are fixed-width scalars,
call-scoped loans of scalar lists and opaque handles that the run checks before every call.
A call either runs on the host stack or, when declared `waits`, on a helper thread while its
task is parked. An interface may pin its calls to one OS thread. An archive imports only
the audited symbols of the system libraries its manifest row declares. A program that can
reach native code has no recording, no replay and no reused test pass.

FFI-1 to FFI-9 govern native archives. The [`sqlite` package](#the-sqlite-package) is the
acceptance consumer. FFI-10 to FFI-16 govern [contained foreign code](#contained-foreign-code).
The contained module runs as WebAssembly in the embedded Wasmtime and stays inside replay.
The [native examples](../../core/programs/ffi_laws/VERIFICATION.md#package-context-examples)
use a package manifest to identify the foreign module. The front fixtures check the
refusal cases.

## Trust

### FFI-1: Hirsel trusts audited native code and does not contain it

A `Foreign[I]` grant gives the process's whole authority to the archive behind interface `I`.
Hirsel promises exactly three things about foreign code, and nothing else. First, before
every foreign call the run checks on the Hirsel side the loans, handles and releases that
FFI-5 and FFI-6 define, and it refuses a call that breaks them without entering native code.
Second, a pinned archive is admitted only when its bytes are exactly the audited bytes
(FFI-3). Third, a program that can reach native code is never recorded, replayed or given a
reused test pass (FFI-8). The **native contract** is the callee's side of FFI-5 to FFI-7:
it does not keep a loaned pointer after it returns, it reads and writes only inside the
ranges it is lent, it does not unwind, `longjmp` or otherwise transfer control across the
call boundary, it is bounded and does not block when it is not `waits`, an issued `waits`
call finishes without waiting for any foreign call that has not yet been issued (FFI-7), a
pointer it returns as a new handle is a new owner that the kind's release ends exactly once
and is neither a pointer into an argument nor an object that another handle owns (FFI-6), it
does not call back into Hirsel, it loads no library and no code other than the system
libraries its row declares (FFI-3), code it runs outside a call keeps the native-thread rules
below, and it reaches the outside world only as its package's audit says it does.
A callee that breaks the native contract is outside every guarantee of this specification:
the fixed goals ([index](index.md#fixed-goals)) hold for a run only while its foreign
callees keep that contract. A process abort, a signal, a stack overflow or memory corruption
in native code is **environmental termination**. It is termination by the host
([FAIL-15](failure.md#fail-15-run-stops)): Hirsel promises no diagnostic, no cause, no
cleanup and no finalizer for it, and the exit status is the host's. The archive pin is an
admission rule for exactly the code that was audited. It says nothing about what that code
does.

**No foreign code without a grant.** Archive code first runs in a process when a foreign
call enters it, and a foreign call needs a `Foreign[I]` value, which only an entry grant
makes (FFI-4). After that first call, archive code runs only inside a foreign call or on a
native thread that a foreign call started (below). FFI-3 admits no archive that could run
code any other way: no member holds an initializer, finalizer, constructor or destructor
section or an indirect-function resolver, no Mach-O member defines an Objective-C class,
category or protocol, whose `+load` method the Objective-C runtime would call when the image
loads, and no symbol a member defines can stand in for one of the runtime's, the generated
code's or the system libraries'. So a process with no `Foreign` grant runs no foreign code,
before `main`, at exit, or in describe or preview. A system library that the image links for
an archive (FFI-3) runs its own initializers when the image loads, as the libc does. That is
host code, and it enters no archive code.

**Native threads.** A **native thread** is an OS thread on which archive code runs outside a
foreign call. It is a thread the archive creates, or a thread of a system library or of the
host that runs a function the archive registered: an audio render callback, a completion
handler, a block on a dispatch queue, a loop thread of the audio server's client library.
The native contract for native threads is:

- An archive creates a native thread, or registers a function that one will run, only inside
  a foreign call. So no native thread exists before the first granted call.
- Code on a native thread reads and writes only memory the archive owns. It never touches a
  loan, during the lending call or after it. It never touches a Hirsel value or the
  runtime's state, and it never calls into Hirsel. Data crosses between Hirsel and a native
  thread only when a foreign call copies it between a loan and archive memory.
- A native thread started for a handle's object has stopped before that handle's release
  returns (FFI-6): the release joins a thread the archive created, and it unregisters a
  function and waits until no call of it is in flight. Any other native thread may last
  until the process exits. The end of the run does not stop it, and the process exits with
  it running ([FAIL-15](failure.md#fail-15-run-stops)).
- An archive installs no signal handler and changes no signal disposition and no signal mask
  that the process's other threads share or inherit. A fault on a native thread is
  environmental termination.
- The package audit lists each native thread: the call that starts it, the code that runs on
  it, the archive memory it shares with calls and how that sharing is synchronized, and
  what stops it.

The runtime does not create, count, join or signal a native thread, and no setting bounds
them. Code that a system library runs on a lane's thread inside a foreign call, such as a
run loop's callbacks during a pump call (FFI-7), is part of that call and is not a native
thread.

**The audit and the operator.** The audit unit of a foreign module is its wrapper, its
foreign module's headers (the ABI text of FFI-3), the archive of each target row, the system
libraries that row declares and everything the archive links; the pin names exactly the
audited bytes. A `Foreign` grant is
explicit at launch: it is given on the command that starts the run, `--grant Foreign=D` for
`hirsel run`, `hirsel test` and `hirsel deploy`, and never only by a package's configuration
or a recipe (FFI-4). Before any process runs with the grant, the launcher writes, for each
`Foreign` grant, one line to stderr (for `hirsel deploy`, to the deploy's output):
`foreign: D: target T, archive sha256 E, thread H, system L, recipe R`, with `E` the selected
archive's pin, `H` the module's thread declaration (`any`, `own` or `initial`, FFI-2), `L`
the selected row's system libraries in ascending order separated by single spaces, or `none`,
and `R` the recipe's root (launch). For a grant whose archive the image does not link, because
no entry call reaches the module (FFI-3), the line is
`foreign: D: target T, archive sha256 E, not linked, recipe R`.
The operator who passes the grant has seen what it trusts.

FFI-10 to FFI-16 define the containment boundary for unaudited extensions.

## Declaring foreign code

### FFI-2: Foreign modules

A **foreign module** is a module that its package manifest marks `foreign`. It contains only
bodyless `pub fn` headers, written as a core function's are
([LANG-5](syntax.md#lang-5-grammar)). It has no type, constant, body, attribute or private
item, and each function's first parameter has type `Foreign[I]` for the one interface `I`
of that module (FFI-4). A function of a foreign module is a **foreign function**. It is named
only by modules of the package that owns the foreign module, and only as the callee of a
call expression. Naming it from another package, as a function value, or as the argument of
`code.describe` is refused here, at the name. The owning package's other modules are its
**wrapper**, and they are the only way any other package reaches the native code.

[The package manifest](hcfg.md#foreign-modules) lists the module in `Package.foreign`.
Its `Package.sources` supplies exactly one file for the module. `Tests.sources`
cannot add a file to it.

```hcfg
foreign: Some([
    ("native", Native(symbols: "hsq_", archives: [
        ArchiveFile(target: "x86_64-unknown-linux-gnu",
                    file: "native/x86_64-unknown-linux-gnu/libhirsel_sqlite.a",
                    sha256: "<64 lower-case hex digits>"),
    ])),
    ("window", Native(symbols: "hwin_", thread: Some(Initial), archives: [
        ArchiveFile(target: "aarch64-apple-darwin",
                    file: "native/aarch64-apple-darwin/libhirsel_window.a",
                    sha256: "<64 lower-case hex digits>",
                    system: Some(["AppKit", "Foundation", "QuartzCore", "objc"])),
        ArchiveFile(target: "x86_64-unknown-linux-gnu",
                    file: "native/x86_64-unknown-linux-gnu/libhirsel_window.a",
                    sha256: "<64 lower-case hex digits>",
                    system: Some(["wayland-client", "xkbcommon"])),
    ])),
]),
```

- `symbols` is the module's **symbol prefix**. It is nonempty, uses ASCII letters, digits and `_`, starts with a letter, and is at most
  `foreign_symbol_prefix_max_bytes` bytes. Foreign function `f` is the C symbol whose name is the
  prefix followed by `f`. In the SQLite wrapper, `native.open_memory` names `hsq_open_memory`. Two foreign
  modules in one program with the same prefix are refused here, at the second prefix, with
  the first one as the causal site.
- `thread` is the module's **thread declaration**: `Any`, `Own` or `Initial`. An omitted
  field is `Any`. `Own` and `Initial` make the module's interface a **pinned interface**
  (FFI-7). The declaration belongs to the module, so it is the same on every target.
- `archives` is the **archive table**. It has one row per full target triple, for example
  `x86_64-unknown-linux-gnu`. The libc is part of the triple. A target is nonempty, uses `[a-z0-9_.-]` and is at most
  `foreign_target_max_bytes` bytes. Two rows with one target
  are refused, at the second row. The table's order in the manifest means nothing: the rows
  are taken, encoded and listed in diagnostics in ascending order of target bytewise. `file`
  follows the path rules of the packages chapter, ends in `.a`, and is read and captured
  through the same reading rule, for every row whatever the build's target
  ([packages](packages.md#1-canonical-library-content)). One file is named by one row of the
  package, and the source and archive paths of a package form one case-folded tree. `sha256` is
  the SHA-256 of the file's raw bytes. `system` lists the **system libraries** the row's
  archive imports from, each by a name FFI-3 defines for the row's target. An omitted field
  is the empty list. The list's order means nothing: the names are taken, encoded and listed
  in ascending order bytewise. A name given twice, or a name FFI-3 does not define for the
  row's target, is refused as a bad field, at the name, for example
  `hirsel: window/hirsel.hcfg: foreign.window: Cocoa is not a system library of aarch64-apple-darwin`.
- A `Package.foreign` key that names no source module, a module formed by more than one
  source file, or a module that a test-only file joins is refused as a bad field
  ([packages](packages.md#9-diagnostics)), for example
  `hirsel: sqlite/hirsel.hcfg: foreign.native: module native is formed by 2 files`.

A published library's content `C` holds each foreign module's prefix, its thread declaration,
its archive table with each row's system libraries and the archives' bytes ([packages](packages.md#1-canonical-library-content)), so its root pins
exactly the audited archives. The pin covers every byte the linker reads, because FFI-3 admits
only self-contained archives whose members are inside those bytes.

A foreign function's `waits` is as written ([LANG-8](language.md#lang-8-signatures)). A call
of one takes one step, as a core function's call does, whatever the native code does
([MEM-30](budgets.md#mem-30-step-bounds)).

### FFI-3: Archives are admitted by their pin, before linking

On a Linux Place subject to P3, each selected native archive needs a launcher-trusted
closure audit bound to its target, SHA-256, the native archive set and the resolved link
closure. The closure digest hashes the selected link recipe identity and runtime identity
as two parts under `hirsel.foreign-link-closure.v1`. The toolchain build derives the
trusted digest from its shipped runtime bytes, linker, static link arguments and resolved
input files. Selection compares the actual operands and runtime against that digest.
The landing check traces each reviewed native closure and builds and runs a Foreign
Runner Place with the shipped inputs. The audit records direct loads, transitive
and indirect loader calls, and executable allocation. A recorded requirement for any
of these refuses admission. A pin without a qualified closure audit also refuses
admission, including reuse of a stored assembly. The package cannot vouch for its own
archive. For each sealed native archive the admission display appends an `FFI-3 ` line
with the JSON audit record. The review names the target, archive and link closure, with
arrays for direct loads, transitive loads, indirect loads and executable allocations.
Contained WebAssembly has no native archive row.

A build whose checked reach (FFI-8) holds a foreign function of module `M` needs `M`'s
archive for the build's target. Before the linker runs, and before any object is written
for linking, the driver checks each such module, in ascending order of module definition
identity, and refuses the build at the first failed check:

| check | refused with (site: the archive row, or the `Package.foreign` entry when no row exists) |
|---|---|
| the table has a row for the build's full target | `FFI-3: P has no archive for target T; its archives are for T1, T2` (all the targets, in ascending order; `none` when the table is empty) |
| its SHA-256 equals the pin | `FFI-3: archive F of P for T does not match its pin: expected sha256 E, found sha256 O` |
| it is not a thin archive: it does not start with `!<thin>\n` | `FFI-3: archive F of P for T is a thin archive; its members are not inside the pinned bytes` |
| it is a self-contained `ar` archive with a symbol index: it starts with `!<arch>\n`, every member's header and data lie inside its bytes, its first member is a GNU or BSD symbol index, and no member name refers to another file | `FFI-3: archive F of P for T is not an indexed ar archive` |
| every member other than the symbol index and the long-name table is an ELF relocatable object (`ET_REL`) whose class, byte order, machine and OS ABI are T's; LLVM bitcode, a nested archive, a linker script or any other content is refused, so nothing in the archive makes the linker look up another file or load a plug-in | `FFI-3: archive F of P for T: member N is not a relocatable object for T` |
| for every foreign function of `M` that the build reaches, its symbol S is defined in one member's own symbol table as a global function (`STB_GLOBAL`, `STT_FUNC`, default visibility, in a section of that member, not common), and the index's entry for S names that member | `FFI-3: archive F of P for T does not define S, declared at SITE` |
| every member holds only admitted object features: each section's type is `SHT_NULL`, `SHT_PROGBITS`, `SHT_NOBITS`, `SHT_SYMTAB`, `SHT_STRTAB`, `SHT_RELA`, `SHT_REL`, `SHT_NOTE`, `SHT_GROUP`, `SHT_LLVM_ADDRSIG`, and for x86-64 `SHT_X86_64_UNWIND` or for AArch64 `SHT_AARCH64_ATTRIBUTES`; no section is named `.init`, `.fini`, `.ctors`, `.dtors`, `.init_array`, `.fini_array` or `.preinit_array`, or one of these followed by `.` and more, and no section's name is a C identifier, for which the linker would define `__start_` and `__stop_` symbols that other code iterates; a note section is `.note.GNU-stack` or `.note.gnu.property`; the member has a `.note.GNU-stack` without `SHF_EXECINSTR`; no symbol has type `STT_GNU_IFUNC` or binding `STB_GNU_UNIQUE`; and no relocation is `R_X86_64_IRELATIVE` or `R_AARCH64_IRELATIVE` | `FFI-3: archive F of P for T: member N has X, which is not an admitted object feature`, `X` one of `section NAME of type TYPE`, `no .note.GNU-stack`, `an executable stack`, `indirect function S`, `symbol S with binding STB_GNU_UNIQUE`, `an IRELATIVE relocation` (the first in section, then symbol, then relocation order) |
| every symbol a member defines with binding `STB_GLOBAL` or `STB_WEAK` starts with `M`'s symbol prefix | `FFI-3: archive F of P for T: member N defines S, which does not start with the prefix X` |
| its members hold, in all, exactly one section named `.hirsel_abi`, of type `SHT_PROGBITS`, and for every reached foreign function of `M` that section holds exactly one line for its symbol S, equal to the line of S in `M`'s ABI text (below) | `FFI-3: archive F of P for T has no ABI text` (none or more than one section), or `FFI-3: archive F of P for T: the ABI of S is L, but its header declares A, declared at SITE` (`L` the archive's line or `missing`) |
| no global or weak symbol it defines is also defined by another admitted archive, by the runtime, by the program's generated objects or by another link input of the image (the libraries the toolchain links for the runtime, read from their symbol tables and dynamic symbol tables, and every system library of the target, read from its list) | `FFI-3: symbol S is defined by archive F1 of P1 and by G` (`G` an archive, `the runtime`, `the generated code` or `link input L`) |

`P` is the module's definition path (`hirsel.ai/sqlite@1/native`), `T` the target triple, `F` the
row's `file` and `N` the member's name. The digest is checked first. So a file that is not an
archive but carries a wrong pin is reported as a wrong pin, and the driver parses no bytes that
do not match the pin. The member and symbol checks read the members' own ELF headers and symbol
tables, never the index alone, so an index that names a symbol no member defines is refused.
Two modules whose selected rows have one pin select one archive: it is checked, staged and
linked once, and the symbol check compares distinct archives only.

The object-feature, prefix and collision checks are what FFI-1's "no foreign code without a
grant" rests on. An initializer, finalizer, constructor or destructor section, or an indirect
function's resolver, would run archive code when the image loads or exits, with no call and no
grant; a symbol outside the prefix could stand in for `malloc` or a runtime entry. The set of
features is closed: a section type, note or relocation this table does not admit is refused,
not ignored. An archive adds no link input of its own choosing: the only inputs the driver
adds for it are the stubs of the system libraries its row declares (below), and the driver
passes the linker no other library, search path or option for it. A member that needs
another library never pulls one in: the import check below refuses it before the linker
runs.

The member, symbol, feature, prefix and ABI rows of the table are written for an ELF target
(`x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu`). The other rows, and the import
check, apply to every target.

**Mach-O members.** These rows apply to each Apple target with the same diagnostics
as the corresponding ELF rows. Names are from
[LLVM's Mach-O definitions](https://llvm.org/doxygen/BinaryFormat_2MachO_8h_source.html).
A diagnostic uses the C symbol name without the leading `_`. The first invalid feature
is reported in load-command order, including each segment's sections, then in symbol order.
The target's platform number and floor come from [EMB-2](embed.md#emb-2-apple-target-records).

| check | Corresponding ELF row |
|---|---|
| every member is a 64-bit Mach-O relocatable object (`MH_MAGIC_64`, `MH_OBJECT`) with `CPU_TYPE_ARM64` and `CPU_SUBTYPE_ARM64_ALL` (arm64, never arm64e), whose `LC_BUILD_VERSION` names the target's platform and a minimum version no later than its floor | the `ET_REL` row |
| every load command is `LC_SEGMENT_64`, `LC_SYMTAB`, `LC_DYSYMTAB`, `LC_BUILD_VERSION`, `LC_DATA_IN_CODE` or `LC_LINKER_OPTIMIZATION_HINT`. `LC_LINKER_OPTION`, which asks the linker to load a library or framework, is refused like every other command | none; the feature `load command NAME` |
| each reached symbol S is defined in one member as an external (`N_EXT`) symbol of type `N_SECT` in a section with `S_ATTR_SOME_INSTRUCTIONS` or `S_ATTR_PURE_INSTRUCTIONS`, under its C name with the platform's leading `_`, and the index's entry names that member | the `STB_GLOBAL`/`STT_FUNC` row |
| each section's type (the low byte of its flags) is `S_REGULAR`, `S_ZEROFILL`, `S_CSTRING_LITERALS`, `S_4BYTE_LITERALS`, `S_8BYTE_LITERALS`, `S_16BYTE_LITERALS`, `S_LITERAL_POINTERS`, `S_COALESCED`, `S_THREAD_LOCAL_REGULAR`, `S_THREAD_LOCAL_ZEROFILL`, `S_THREAD_LOCAL_VARIABLES` or `S_THREAD_LOCAL_VARIABLE_POINTERS`. So `S_MOD_INIT_FUNC_POINTERS`, `S_MOD_TERM_FUNC_POINTERS`, `S_INIT_FUNC_OFFSETS`, `S_THREAD_LOCAL_INIT_FUNCTION_POINTERS`, `S_INTERPOSING` and `S_DTRACE_DOF` are refused, and so is a section in segment `__LLVM` (bitcode). No symbol has `N_SYMBOL_RESOLVER`, the Mach-O indirect function | the object-feature row; `X` adds `section SEG,SECT of type TYPE` and `symbol resolver S` |
| no member holds a section named `__objc_classlist`, `__objc_nlclslist`, `__objc_catlist`, `__objc_catlist2`, `__objc_nlcatlist` or `__objc_protolist`, in any segment. A member may hold Objective-C selector, class and message references, and it defines no class, category or protocol | the object-feature row; the feature `section SEG,SECT, which defines Objective-C metadata` |
| every external or weak (`N_WEAK_DEF`) symbol a member defines starts with `_` followed by `M`'s symbol prefix | the prefix row |
| exactly one section `__TEXT,__hirsel_abi` holds the ABI text | the `.hirsel_abi` row |

A section-boundary symbol (`section$start$SEG$SECT`, `segment$start$SEG`) is the linker's
way of letting code iterate a section, as `__start_` is on ELF. A member that imports one is
refused by the import check, because no admitted input defines it.

**Imports** (every target). Before the linker runs, every symbol a member leaves undefined
(an ELF global or weak symbol in `SHN_UNDEF`; a Mach-O external `N_UNDF` symbol with no
size, or an `N_PBUD` one), weak or not, must be defined by another member of the same
archive, another admitted archive, the runtime, the program's generated objects, the
target's base list, or the list of a system library that the archive's row declares, and
nothing else. An import that records a kind (an ELF `STT_FUNC` or `STT_OBJECT` symbol) must
record the list entry's kind, and an import that records a symbol version must record the
list entry's version. An import that records neither takes the list entry's, which the link
binds through the library's stub, generated from the list. The first failing import, in
ascending order of module definition identity, then member, then symbol table order, refuses
the build:

| the import `S` of member `N` | refused with |
|---|---|
| is in the list of a system library `L` of the target that the row does not declare | `FFI-3: archive F of P for T: member N imports S of system library L, which its row does not declare` |
| records a kind `K` other than the list of `L`'s kind `K2`, or a version `K` other than the list's version `K2` | `FFI-3: archive F of P for T: member N imports S as K, which the list of L gives as K2` |
| is in no admitted input and no list of the target | `FFI-3: archive F of P for T: member N imports S, which no admitted input defines` |

After the imports, a row that declares a system library from which no member imports is
refused, for the least such name: `FFI-3: archive F of P for T declares system library L and
imports nothing from it`. So a row's `system` list is exactly the set of system libraries its
archive links.

**System libraries.** A **system library** is a shared library of the host that an image may
link for a foreign archive. For each target Hirsel owns a closed set of them, and for each
one a **list**: the audited symbols an archive may import from it. The lists are files of
the toolchain and part of its identity. The rule is the same on every target.

- A list entry is a symbol's name, its kind, and its symbol version where the library
  versions its symbols. The kind is a function or a data object, and a data object's entry
  gives its size on an ELF target. An Objective-C class is the data entry
  `OBJC_CLASS_$_NAME`.
- A list records the library's identity as the host loader knows it, its install name on
  Darwin and its soname on Linux, and a floor version. It holds only symbols that the floor
  version exports.
- A list holds the symbols its install name defines, together with those it re-exports from a private library: one the SDK does not ship as a public framework or library. A symbol that a public library defines is listed only under that library, never under a library that re-exports it.
- Each target has a **base list**, its C library, which every archive may import from and
  no row declares: libSystem on Darwin, and on the Linux targets the glibc libraries that
  every image links. The Darwin base list holds the blocks runtime, the dispatch queues,
  `os_unfair_lock` and the Mach time entries along with the C library, because libSystem
  is the library that exports them.

The initial lists are these. A manifest row names a library by the first column.

| target | name | library | covers |
|---|---|---|---|
| `aarch64-apple-darwin` | `objc` | `/usr/lib/libobjc.A.dylib` | message sending, selector and class lookup, class creation, autorelease pools |
| | `CoreFoundation` | `CoreFoundation.framework` | constant strings, run loops, the reference-counted base types |
| | `Foundation` | `Foundation.framework` | the Foundation classes and constants |
| | `AppKit` | `AppKit.framework` | the application, windows, views and events |
| | `CoreGraphics` | `CoreGraphics.framework` | geometry, displays and colour spaces |
| | `QuartzCore` | `QuartzCore.framework` | `CAMetalLayer` and `CAMetalDisplayLink` |
| | `Metal` | `Metal.framework` | the system default device and the Metal classes |
| | `CoreVideo` | `CoreVideo.framework` | display timing and pixel buffers |
| | `CoreAudio` | `CoreAudio.framework` | audio devices and their properties |
| | `AudioToolbox` | `AudioToolbox.framework` | audio units and their render callbacks |
| | `IOKit` | `IOKit.framework` | HID devices and power assertions |
| | `GameController` | `GameController.framework` | game controllers |
| `x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu` | `vulkan` | `libvulkan.so.1` | the Vulkan loader's instance bootstrap and its two `vkGet*ProcAddr` lookups |
| | `wayland-client` | `libwayland-client.so.0` | the display connection, proxies, and the core protocol's `wl_*_interface` data objects |
| | `xkbcommon` | `libxkbcommon.so.0` | keymaps and key state, with the library's symbol versions |
| | `pipewire-0.3` | `libpipewire-0.3.so.0` | the client library: loops, contexts and streams |

A framework's library is `/System/Library/Frameworks/NAME.framework/Versions/V/NAME`, with
the version letter its list records. The Darwin floor is the target's floor
([EMB-2](embed.md#emb-2-apple-target-records)). The Security stub that the runtime links for
`Trust.System` has no list, so an archive imports nothing from it. The lists bound what an
archive imports and not what the runtime links for itself.

The Darwin base list leaves out `fsync` and `fdatasync`, which on macOS return before the
drive has flushed. A C library that calls them is refused for Darwin with the symbol named.
Its recipe answers by defining the call itself, for example with a package function that
calls `fcntl(F_FULLFSYNC)`, so a database inside a foreign archive never has weaker
durability on macOS than the Store. Package authors build a Darwin row on any host with the
pinned clang and the pinned Zig's Darwin headers at build time. Hirsel redistributes no
Apple file.

**Linking a system library.** An image links a system library exactly when its checked reach
(FFI-8) holds a foreign function of a module whose selected row declares it. It links
through a stub that the toolchain generates from the list alone. The stub exports exactly
the list's entries, with their kinds, sizes and versions; on a glibc target each versioned
entry is bound with `.symver`. So no build reads a host's or an SDK's copy of the library,
and the image records the library by its install name or soname. The host's loader loads
each linked library when the process starts. A host that lacks the library, or whose copy
lacks an imported symbol, refuses to start the process, with the loader's own message, and
an image that links a library loads it whether or not the run holds the grant.
A linked system library is a direct load in FFI-2's closure audit, so a Linux Place subject
to P3 admits no archive whose row declares one.

**No loading by name.** No list of any target holds `dlopen`, `dlsym`, `dlvsym`, `dlmopen`
or any other entry that loads a library or finds a C symbol by name, and the native
contract (FFI-1) forbids an archive to load code any other way. So a library that C code
would otherwise open with `dlopen`, as a windowing, graphics or audio client library often
is on Linux, is declared in the row and linked like every other system library. The audit
sees it in the manifest, in the foreign leaf and in the launch line. A library that may be
absent on a supported host is a [deferred design](#deferred-designs-not-built).

**What a list bounds.** A list bounds what an archive links, and not everything it can call
through what it links. A declared library hands out functions at run time: the Vulkan
loader returns every command other than its bootstrap entries through
`vkGetInstanceProcAddr` and `vkGetDeviceProcAddr`, and the Objective-C runtime sends any
message to any class. Those are the declared library's own interface, and no Hirsel list
names them. The package audit names what the archive uses of it: the Vulkan version and
extensions it enables, the Objective-C classes and protocols it messages, the PipeWire
interfaces it binds. What a declared library itself loads, such as the Vulkan loader's
drivers and layers, PipeWire's plug-ins or Metal's drivers, is the host's configuration.
Declaring the library covers it, and Hirsel pins the bytes of no host library, the C
library's included.

**Objective-C.** A class that an archive needs of its own, such as a delegate or a view
subclass, is created inside a foreign call with `objc_allocateClassPair`, under a name that
starts with the module's symbol prefix, because class names are global to the process. The
`objc` list leaves out the entries that replace the methods of a class the archive did not
create or that hook the runtime's loading: `method_exchangeImplementations`,
`method_setImplementation`, `class_replaceMethod`, the `objc_setHook_` family and
`objc_addLoadImageFunc`. A member compiled with selector stubs imports `objc_msgSend$NAME`
symbols that only the linker defines, and the import check refuses it; its recipe compiles
with `-fno-objc-msgsend-selector-stubs`.

**ABI text.** A foreign module's **ABI text** is derived from its headers alone: one line per
foreign function, in ascending order of C symbol bytewise, each
`S MODE (P1, P2, ...) -> RESULT` and a line feed. `MODE` says where the function runs
(FFI-7): `stack`, `waits`, or for a function of a pinned interface `own` or `initial`, the
module's thread declaration. So an archive built for another thread declaration is refused.
The parameters are those after the `Foreign` one, in order: a scalar as its type name (`u8` ..
`f64`), `list T` for an immutable loan of a `List[T]` and `mut list T` for an exclusive one,
with `T` the element's type name, so a `Bytes` loan is `list u8`, `handle K` for a
handle in use, `take K` for a release, and `dir` for a `Dir`, where `K` is the handle
kind's definition identity (FFI-6). With no parameters the list is `()`. `RESULT` is `()`, a
scalar's type name, or `new K` for `Option[foreign.Ptr[K]]`. So `sqlite`'s close is the line
`hsq_close waits (take hirsel.ai/sqlite@1/sqlite/DbHandle) -> i32`. `hirsel inspect --foreign-header P`
prints, for the foreign module `P`, a C header with each function's prototype as FFI-5's
table gives it, and a macro `HIRSEL_ABI_TEXT` whose expansion is one `static`, `__attribute__((used))`
definition, placed in section `.hirsel_abi` (`__TEXT,__hirsel_abi` on Mach-O), of a `const char` array holding the module's ABI text with no
terminating zero. The adapter includes that header, so its C compiler checks every definition
against the prototype the Hirsel header implies, and it expands `HIRSEL_ABI_TEXT` once. FFI-3 refuses an archive whose ABI text differs from the headers that call it.
In a build from a code store the check reads each function's header text from its foreign
leaf, and `F` in these diagnostics is `object E`, `E` the archive's SHA-256. Every check of
this table runs wherever an archive enters a link: a build from source, `hirsel build
--recipe` and a host's assembly.

The linker reads exactly the captured and verified bytes. The driver seals the
capture against writes, shrinking and growing before it checks the bytes. It
refuses a foreign-reaching build with `FFI-3: this host cannot seal staged archives`
if the host cannot seal the capture.

The **release recipe** ([launch](launch.md#release-recipe-and-host-assembly)) has two foreign parts.
The **foreign modules** part has one record, a **foreign leaf**, per foreign module that the
entry's closure reaches, in strictly ascending order of the module's identity encoding. A
leaf holds its module's definition path as a text, with the components escaped as in PROG-9,
its symbol prefix as a text, FFI-16's containment byte, its thread declaration as one byte
(`0` for `Any`, `1` for `Own`, `2` for `Initial`), its whole archive
table, and its reached functions. The table is the number of rows and then each row in
ascending order of target, as the target text, the 32-byte pin, the byte length as a
number, and the row's system libraries: their number and then each name as a text, in
ascending order. The thread byte and the rows, without the count between them, are exactly
the bytes FFI-9's archive-set digest is taken over. The reached
functions are their number and then each function, in strictly ascending order of identity
encoding, as that encoding and its PROG-9 header text `S` as a text. So a reader with no
source recomputes every foreign function's address from the leaf, and selects the row for
the recipe's target from it. The **foreign archives** part lists the distinct pins selected for
the recipe's target by its leaves and by every entry `Foreign` binding, each as its SHA-256
and byte length, in strictly ascending order of hash. A binding selects the pinned archive
of its interface whether or not the entry reaches a call to it. Only reach places functions
in leaves. An archive's bytes are an object of the code store, named
by that SHA-256, and they are transferred, reserved, collected and reassembled as the
recipe's other objects are. [Launch](launch.md#release-recipe-and-host-assembly) defines the
recipe root. A recipe with a native foreign leaf has no `Replay` export. A program that reaches
no foreign function has an empty foreign modules part.
Its foreign archives part holds the pins its entry grants select, if any. Recipe admission walks the leaves as launch's admission steps 6 and 7 say. So
`hirsel build --recipe R` links exactly the pinned bytes the addresses select, and two
programs that differ only in an archive have different roots.

### FFI-4: The Foreign capability

`Foreign[I]` is a core capability ([CAP-1](capabilities.md#cap-1-authority-is-explicit)). It is
plain, `shareable` and `send`, and 8 bytes, and it designates the authority to call the
foreign functions of interface `I`. An **interface** is a `pub opaque` record with no fields,
declared in a non-foreign module of a package, that exactly one foreign module of that package
names as the type argument of its functions' first parameter. `Foreign[T]` is refused here, at
the type, when `T` is not an interface. Two foreign modules that name one interface are refused
here, at the second module's first function, with the first module as the causal site.

A `Foreign[I]` value is made only by an entry grant ([CAP-4](capabilities.md#cap-4-entry-grants)).
It is not made by attenuation or by virtual construction, and it narrows to nothing. A
parameter of `main` or of a test takes the grant `Foreign=D`, where `D` is the interface's
definition identity ([PROG-9](programs.md#prog-9-code-descriptors)'s `package@major/module/../name`,
with the package name written as it is spelled, not escaped). `D` splits at its first `@`: the
package name before it may hold `.` and `/` ([packages §1](packages.md#1-canonical-library-content)),
and the major, module path and name follow.
On the command line it is written `--grant Foreign=hirsel.ai/sqlite@1/sqlite/Sqlite`, and in a package's
test configuration it is the grant string `"Foreign=hirsel.ai/sqlite@1/sqlite/Sqlite"`. A run whose
`Foreign[I]` parameter has no grant naming `I` does not start, and it reports
`not granted: Foreign[D]`, one line for each such interface in parameter order ([PROG-3](programs.md#prog-3-entry)). A `Foreign` grant whose `D`
names no interface of the program is refused before the run as an unknown grant. In the
release recipe a grant binding of kind `Foreign` holds `D` as its one value, followed by
the SHA-256 and byte length of its interface's archive for the recipe target. The pin
is in the recipe's foreign archives part even when the entry reaches no call to that
interface. The manifest's `grants` list shows the binding as the string `Foreign=D`.

The grant is explicit at launch (FFI-1). A test configuration's `"Foreign=D"` string says
which tests take it, and `hirsel test` gives it to them only when its own command line also
holds `--grant Foreign=D`; without that, each such test is not started and is reported failed
with `not granted: Foreign[D]: pass --grant Foreign=D to hirsel test`, one line for each grant
it is not given (`Exec` lines first, then `Foreign`, each in parameter order), and the other tests run.
`hirsel deploy R` of a recipe with a `Foreign` binding is refused before admission, with
`deploy: refused: the recipe grants Foreign=D; pass --grant Foreign=D`, unless the request
holds `--grant Foreign=D` for each such binding. Its `foreign:` lines (FFI-1) are written
after admission and before any child of the attempt runs, preview and prepare included, and
those children receive the same `Foreign` bindings as the serving child, which the operator
has approved by that flag. `hirsel run` writes its lines after the build and before the run.

The capability is on every call. Each foreign function's first parameter is `Foreign[I]`, so
no native code runs without a capability argument (CAP-1, [CAP-3](capabilities.md#cap-3-authority-is-received)).
The argument is erased at the C boundary and passes nothing to the callee. A wrapper that
keeps a connection open stores the capability in the resource, and the resource's finalizer
uses it from there ([FAIL-11](failure.md#fail-11-resources)).

```hirsel
type Mine {}
fn f(x: Foreign[Mine]) -> u64 { 0 }                              // refused: FFI-4, Mine is not an interface
```

## The ABI

### FFI-5: Argument and result types

A foreign function's parameters after the first, and its result, have only these forms. Every
other type or mode is refused here, at the parameter or the result.

| Hirsel | C (System V for the target) | rule |
|---|---|---|
| `u8` `u16` `u32` `u64` `i8` `i16` `i32` `i64` | `uint8_t` .. `int64_t` | by value |
| `f32`, `f64` | `float`, `double` | by value; a NaN result becomes SEM-2's one NaN |
| result `()` or no result | `void` | |
| `b: List[T]`, `T` a type of the first two rows | `const C *b_ptr, uint64_t b_len`, `C` the C type of `T` | an **immutable loan** |
| `mut b: List[T]`, `T` a type of the first two rows | `C *b_ptr, uint64_t b_len` | an **exclusive loan** |
| `p: foreign.Ptr[K]` | `void *p` | a handle of kind `K` in use for the call (FFI-6) |
| `take p: foreign.Ptr[K]` | `void *p` | a **release** of the handle (FFI-6) |
| result `Option[foreign.Ptr[K]]` | `void *` | `NULL` is `None`, and any other pointer is a new handle of kind `K` (FFI-6) |

A loan parameter becomes two C parameters in place, the pointer first. `Bytes` is `List[u8]`,
so `b: Bytes` is `const uint8_t *b_ptr, uint64_t b_len` and `mut s: List[f32]` is
`float *s_ptr, uint64_t s_len`. A parameter of type `List[T]` also takes a `View[List[T]]`
([OWN-7](ownership.md#own-7-parameter-modes)), such as a `list.slice` or, for `Bytes`, a
`string.as_bytes`, and passes that view's range. `bool`, `char`, `String`, a list of any
other element type, records, variants, callables, other capabilities, `View` results, `bytes`
parameters, a `foreign.Ptr` result without `Option`, and a `mut` handle are all refused.
A function with a `take` parameter is a **release** of its kind. It has exactly the
`Foreign` parameter and that one `take` parameter, and its result is `()` or a scalar, so the
run can call it itself (FFI-6). A release that also has a handle result, a second `take` or
any other parameter is refused here, at the function, so no call both ends and makes an owner.
Each kind `K` that a function of the module makes, by an `Option[foreign.Ptr[K]]` result, has
exactly one release; a made kind with none, or a kind with two, is refused at the kind's first
use in the module. Each `f32` or `f64` result that is a NaN is replaced by the one NaN bit pattern of
[SEM-2](semantics.md#sem-2-floats) on both backends, and the run restores Hirsel's
floating-point environment (round to nearest, no traps, no flush to zero) on the thread before
Hirsel code runs on it again, after every foreign call on the host stack or on a helper.

**Loans.** One rule covers every loan, a `Bytes` loan included. `ptr` addresses the first
element of the loaned range, and `len` is its **length** in elements: the number of
initialized elements, `list.len`, never the capacity, and a count of bytes only when the
element is one byte. The range is `len` objects of the C element type, contiguous with no
padding between them, each in the target's own representation: two's-complement integers
and IEEE 754 binary32 and binary64 in the target's byte order, which is little-endian on
every supported target. `ptr` is aligned for the C element type. On a native target an
engine stores a list of a scalar type this way, so the loan is the list's own storage and
nothing is copied. For an exclusive loan the callee may read and write exactly elements
`0 .. len`. It cannot change the length, and the list's spare capacity is never part of the
range. So a callee that fills a buffer is lent a list whose length the wrapper has first
set, with `list.fill`, to the number of elements it may write. **Zero length**: when `len`
is 0, `ptr` is not `NULL`. It is an address in the runtime's static storage, aligned for the
element type, and the callee may neither read nor write through it. So `(ptr, 0)` always
means an empty range, never an absent one. This keeps, for example, SQLite's empty blob
apart from SQL `NULL`.

**Float elements.** A callee may leave any bit pattern in an exclusive loan of `f32` or
`f64`. At delivery, before the task resumes, the run replaces each NaN in such a loan with
SEM-2's one NaN, as it does a NaN result. This is part of the call's one step. An immutable
loan needs no pass, because the callee does not write it.

**Records are not loaned.** A list of records, tuples, variants or `Inline` values has no
loan form: an engine's layout of them is private
([MEM-13](memory.md#mem-13-own-layout)), and [R4](reserved.md) reserves a declared layout.
A wrapper that passes structured data lends parallel scalar lists, or one scalar list in an
order its adapter defines.

**What stays pinned.** From the call's entry until the C function returns, the loaned storage
does not move, grow, shrink or get freed. The places it comes from are held as the ownership
rules already hold a call's arguments: a view argument's place is frozen
([OWN-10](ownership.md#own-10-freezes)), a `mut` argument's place is lent, and overlapping
arguments are refused ([OWN-11](ownership.md#own-11-call-arguments)). So the callee never sees
an exclusive range that overlaps another range of the same call. Handles in use stay in flight
(FFI-6), and the `Foreign` argument's designation stays live. For a `waits` call this holds
until the helper's C call returns, and the issuing task stays parked until then (FFI-7). The
loans are passed without copying. Copying into worker-owned buffers, which the report
proposed, is not needed. The only other code that can reach the lent storage while the task
is parked is another task reading through an `Arc` payload, which is immutable
([MEM-15](memory.md#mem-15-arc)), and tasks share nothing mutable
([CONC-12](tasks.md#conc-12-no-shared-mutable-state)). So an immutable loan can only be read
alongside, and nothing else can touch an exclusive one. A loan ends when the C function
returns. Keeping its pointer past that point breaks the native contract (FFI-1).

### FFI-6: Handles

`foreign.Ptr[K]` is the core type of a **handle** of **kind** `K`. A kind is a `pub opaque`
record with no fields, declared in a non-foreign module of the package that owns the foreign
module, and named as `foreign.Ptr`'s type argument by exactly one interface's foreign module.
`foreign.Ptr[T]` with `T` not such a record is refused here, at the type, and so is a kind
named by the foreign modules of two interfaces, at the second. A database and a statement are
two kinds, so a wrapper that swaps their fields is refused by the type checker, and the run
checks the kind again at every call. The type is plain, `send` (except for a contained kind,
FFI-12), and 8 bytes, and it is not `shareable`, `key` or `codec`. Its value is a run-local ordinal, never the C pointer. The run
keeps a **handle table** that maps each live ordinal to its C pointer, its interface, its kind
and its state, and a **pointer index** of the C pointers of every live handle and every
in-flight handle that is not being released, across all the run's interfaces and kinds.
Ordinals start at 1 and are never reused within a run. A table that would pass `2^64 − 1`
ordinals is the run stop `HostHandles` ([FAIL-15](failure.md#fail-15-run-stops)). The table
and the index are host memory of the run, outside every limit as a provider's host memory is
([CAP-5](capabilities.md#cap-5-provider-operations)), and they are freed when the run ends,
an embedded run's included. When the host refuses them memory, the run stops with
`HostMemory` before any C of that call runs.

**Where a handle may live.** A type **holds a raw handle** when `foreign.Ptr` appears in it at
any depth once its type arguments are substituted: in a field, a case, a type argument, a
tuple element or the captures of a closure, but not inside an **owning resource**, a resource
type that this paragraph lets hold a handle as a field, which owns it. So `foreign.Ptr[K]` and
`Option[foreign.Ptr[K]]` hold one, and `Db` and `List[Db]` do not. This is OWN-2's raw-handle category
([OWN-2](ownership.md#own-2-type-summaries)). The owning package may hold handles in the
locals of any of its functions; in the parameters and results of its functions that are not
visible outside the package, as itself or inside `Option`, `Result` or a tuple; and as a field
of one of its `resource type`s that declares `drop` and is not visible outside the package or
is `pub opaque`. Every other position of a type that holds a raw handle is refused here, at the
type, whether the type is written, inferred or substituted: a field of a type that is not such
a resource; a `pub` resource that is not `opaque`, whose fields a client could project; a type
argument of anything other than `Option`, `Result` or a tuple, including one a generic call
infers; a constant; the signature of a `pub` function of a non-foreign module; a capture of a
closure, owning or not; and every position in another package. So outside its package a
handle exists only inside an opaque resource, which no client can project, copy or capture
out of, and that resource is cleaned exactly once ([FAIL-11](failure.md#fail-11-resources)).
The type is copyable, so a wrapper's locals may hold one handle in two places. A copy is
checked like the original, because the check reads the table, not the value. Dropping a copy
has no effect: a handle ends only by a release. A wrapper keeps each handle in at most one
resource field, because that resource is the one that releases it (below).

**States and the call protocol.** An ordinal is **live**, **in flight** or **consumed**. A new
handle is live. A consumed ordinal is any ordinal below the next one that is not in the table,
so no tombstone is kept. Every call, on the host stack or on a helper, takes the same three
steps on the table, each one atomic under the run's table lock, which is never held while C
runs:

1. **Preflight.** Before any C runs, the run checks every argument in parameter order: the
   handle checks below, and the `Dir` check. On the first that fails it raises the
   failure at the call and changes nothing: no handle changes state, no slot is reserved, no
   C runs and no helper is taken. When every check passes, every handle argument becomes in
   flight and, when the result is a handle, a table slot is reserved, at once.
2. **Issue.** C is entered. A `take` argument's pointer leaves the pointer index at that moment.
3. **Delivery.** When C returns, a `take` argument becomes consumed and leaves the table, and
   every other handle argument becomes live again. A release consumes its handle whatever the C
   function returns. A pointer result that is `NULL` is `None`, and the reserved slot is
   returned. A pointer result found in the pointer index fails the call with
   `Fail("foreign pointer already held")`: no handle is made, the pointer is not released and
   the slot is returned. Any other pointer result becomes a new live handle of the result's
   kind in the reserved slot, and joins the index. Everything C wrote, loans included, is
   visible to the task when it resumes: delivery is a release-acquire handoff between the
   thread that ran C and the task.

| the handle argument | failure |
|---|---|
| is consumed | `Fail("foreign handle released")` |
| is another argument of this call too, or is in flight in another call and is not a `take` argument | `Fail("foreign handle in use")` |
| is of another interface or another kind than the parameter's | `Fail("foreign handle of another kind")` |

`Fail(text)` is the cause ([FAIL-2](failure.md#fail-2-causes)). So passing one handle twice to
one call fails at that call, and releasing a handle twice or using it after its release fails
without the C function being entered. A `take` argument that is in flight in another call does
not fail: the release waits until that call is delivered, and then checks it again, so it
finds it live or consumed. The pointer index catches a C function that hands back a pointer
some live handle already owns, under any interface. A released pointer leaves the index at
issue, before C frees the object, so a new object that another helper makes at the recycled
address is a new owner and is accepted. The reserved slot means recording a new handle cannot
fail.

**Release.** A release never fails or retries on the Hirsel side. An adapter whose C close can
refuse, for example `sqlite3_close`, which returns `SQLITE_BUSY` while statements remain, binds
a function that always ends the object instead (for SQLite, the control record of the
[`sqlite` package](#the-sqlite-package)). So one release rule covers every handle. Once
reached, a release is issued: its entry, its wait for a helper or a lane and its wait for an
in-flight use are not cancellation points ([CONC-7](tasks.md#conc-7-cancellation-points)), it has no
loan, so nothing is allocated for it, and only its handle checks can stop it before C. Every
live handle is an **obligation** that exactly one release discharges, and the run, not a
value, keeps it. It is discharged by the first of:

- an explicit call of the kind's release;
- the finalizer of the resource whose field holds the handle. When that finalizer ends, by
  returning, by failing or abandoned on entry ([FAIL-12](failure.md#fail-12-finalizer-failure)),
  the run calls the kind's release itself for each handle in the resource's fields that is
  still live, in descending order of ordinal, shielded, with the result discarded. The task's
  cleanup waits for each C return. This is the resource's mechanical cleanup, and it takes no
  steps;
- **run-end release**: when a run ends in an orderly way, after its last task has ended, the
  run calls the kind's release for every handle still live, in descending order of ordinal,
  so a child made after its parent is released first, with the results discarded.

A release of a kind of a pinned interface is a function of that interface, so it runs on the
interface's lane (FFI-7), whichever of the three discharges it: a finalizer's mechanical
release and the run-end release are queued to the lane as an explicit one is. A lane stops
only after the run-end release has returned.

So an allocation refusal, a cancellation, a failed resource literal, an exhausted step bound
or a use in flight never loses the release; at worst it moves it to the resource's cleanup or
to the run's end. A run stop and termination by the host run no release: the process's exit
is the only one then. Hirsel guarantees that a handle reaches a release at most once and is
never used after one.

### FFI-7: Host stack and `waits`

A foreign function not declared `waits` runs on the native stack of the thread that runs the
calling task, with at least `native_call_stack_min` bytes free at entry. It holds that thread until it
returns, so the native contract requires it to be bounded and not to block. It is not a
cancellation point.

A foreign function declared `waits` runs on a **helper**, a thread of the run's helper pool,
with at least `native_call_stack_min` bytes of native stack while the issuing task is parked.
The host binds [`host.foreign.helper_width`](../operator-settings.md#host-foreign-helper-width) and
[`host.foreign.helper_stack`](../operator-settings.md#host-foreign-helper-stack) before starting the pool. The thread count and all
page-rounded stacks, including a guard page each, must fit the host's thread and byte limits.
The pool starts before `main` when the program's reach holds a `waits` foreign
function. When the host refuses one, the run does not start, and it reports
`foreign helpers: R` ([PROG-3](programs.md#prog-3-entry)). A `waits` call goes through these
steps in order:

1. **Entry.** It is a cancellation point, as a provider operation's entry is
   ([CONC-7](tasks.md#conc-7-cancellation-points)), unless the function is a release. A
   pending request is observed first, and the call fails with `Cancelled` with nothing else
   done.
2. **Preflight.** FFI-6's preflight runs: the checks, then the handle arguments in flight and
   the result's slot reserved.
3. **Admission.** The call takes a free helper. When none is free, the task joins the pool's
   one queue, which is first in, first out: a freed helper goes to the task that has waited
   longest. Every moment a call other than a release waits there is a cancellation point. If
   it observes cancellation, it leaves the queue, its handles return to live, its slot is
   returned, and it fails with `Cancelled`, and no C has run. A release waits uncancelled.
   Nothing is charged to any limit.
4. **Issue.** The helper enters the C function, at one atomic moment: a cancellation observed
   before it rolls the whole call back as in step 3, for every argument at once, and none
   after it reaches the call. A request made during it stays pending and is observed at the
   task's next cancellation point. No deadline applies.
5. **Delivery.** When C returns, FFI-6's delivery runs, the helper returns to the pool at
   once, whether or not the task has been scheduled again, and the task resumes with the
   result.

A call on the host stack takes steps 2, 4 and 5 on its own thread, with the same preflight and
the same reserved slot, and it has no entry cancellation point and no queue.

A task parked at steps 4 and 5 is in an **issued** foreign call. It is waiting on the host, so
it is an outstanding operation under [FAIL-15](failure.md#fail-15-run-stops)'s `Deadlock`
rule. A task at step 3, or a release waiting for an in-flight use, waits only on issued
calls, so the run is never deadlocked while one waits. **Progress** is a clause of the native
contract (FFI-1): an issued call finishes without waiting for any foreign call that has not
been issued, its own package's releases included. An issued call cannot wait for a queued call to take a helper. A package whose native library needs one call to wait for
another unissued one, such as a lock released only by a later call, does not meet FFI-1.
SQLite meets it: two calls on one connection wait only for each other's issued C on the
connection's mutex, it has no busy handler, its only sleep is the finite WAL read retry on
the Directory VFS, and its file locks never block.
While a helper runs, the other tasks keep running. **Shutdown with a call in flight**: a run
ends only after its tasks end, and a task parked in a `waits` call ends only after delivery.
Its own cancellation and cleanup wait for C as well
([CONC-8](tasks.md#conc-8-abandoned-handles)), so an orderly end never abandons an issued
call, and it waits as long as the host takes to return it, without bound. A run stop, a second
SIGTERM or SIGINT, a test timeout or any other termination by the host ends the process with
the call still running. No release runs then, and what the native code had not yet written is
lost. This is the same outcome as a killed process.

**Pinned interfaces.** A foreign module whose thread declaration is `Own` or `Initial`
(FFI-2) has a **pinned interface**: every call of its functions, for the whole run, runs on
one OS thread, its **lane**. A lane is a helper outside the pool that serves one interface.
The lane of an `Own` interface is a thread the run creates for it. The lane of an `Initial`
interface is the process's initial thread.

- Every function of a pinned interface is declared `waits`. Any other is refused here, at
  its header: `FFI-7: a function of the pinned interface I is waits`. So no pinned function
  runs on its caller's thread.
- A call takes the five steps above, with the lane in place of the pool. At admission the
  task joins the lane's own queue, which is first in, first out, and the lane issues one
  call at a time, in the order of admission, whichever tasks and units the calls come from.
  Entry and the wait in the queue are cancellation points as steps 1 and 3 say, a release
  waits uncancelled, and nothing cancels a call once it is issued.
- The interface's releases run on the lane too (FFI-6), and its handles stay `send`: any
  task may hold one and pass it to a call, and only the C runs on the lane.
- The lane's thread has at least `native_call_stack_min` bytes of native stack free at each
  entry, and FFI-5's floating-point rule holds on it as on a helper.
- Lanes exist before `main` runs when the program's reach holds a function of the interface,
  as the pool's helpers do, and a host that refuses one stops the run from starting with
  `foreign helpers: R`. A lane is not one of the pool's helpers: `host.foreign.helper_width`
  counts the pool alone, the pool never runs a pinned call, and a lane never runs a call of
  another interface.
- An issued call holds its lane, and every other call of the interface waits behind it. So
  the native contract's progress clause reads on a lane as it does on the pool, and a pinned
  function that runs long delays its whole interface.

**The initial thread.** At most one foreign module of a program declares `Initial`. A build
whose checked reach holds functions of two such modules is refused at the second, in
ascending order of module definition identity: `FFI-7: P1 and P2 both claim the initial
thread`. In a program whose reach holds a function of an `Initial` module, the process's
initial thread is that lane and nothing else: it runs no task and is no unit's worker, and
the root unit runs on another thread. The initial thread serves the lane from before `main`
until the run-end release has returned, and then the process exits as the run's end
decides. A test is its own run ([PROG-4](programs.md#prog-4-tests)), so a test that reaches
such a function runs in a process whose initial thread is the lane. An embedded image
([EMB-1](embed.md#emb-1-output-kinds)) does not own its process's initial thread, so a build with `--emit
staticlib` whose reach holds a function `G` of an `Initial` module is refused: `FFI-7: an
embedded image cannot claim the initial thread: E reaches G`.

**Run loops and pumps.** A lane runs foreign calls and nothing else. Between calls it does
not turn the host's run loop, and it drains no autorelease pool. An archive whose library
needs the thread's run loop turned, as AppKit's events and a `CAMetalDisplayLink` on the
main run loop do, declares a pinned function, a **pump**, that runs the loop in C until an
event, a display tick or its timeout, and hands what happened back through a loan. Code that
the loop runs during the pump is part of that call (FFI-1). The native contract requires
the pump's timeout to be bounded, because an issued pump holds the lane and every other call
of the interface, its releases included, waits behind it. A library may keep the pump
inside a loop of its own for as long as a user's gesture lasts, as AppKit does while a
window is being resized. The archive then draws from its display-link callback inside the
pump, from archive memory, and the pump returns when the gesture ends; the package's audit
states that excess over the timeout. An archive whose calls make autoreleased objects
brackets each call with its own autorelease pool.

**What a lane carries.** A lane serializes its interface. A package therefore puts on a
pinned interface only the calls its library ties to the thread, such as the pump, window
management and presentation, and puts work that any thread may do, such as Vulkan and Metal
command encoding, on a second interface that is not pinned. The two interfaces are two
foreign modules and two archives. One archive may import the other's symbols (FFI-3), and
what the two share is archive memory under the archives' own synchronization; a handle
never crosses from one interface to the other (FFI-6).

**Native work is accounted for separately.** A foreign call takes the one step of its call
expression. The native code's time takes no steps, a step bound does not bound it, and a slice
end cannot fall inside it ([MEM-30](budgets.md#mem-30-step-bounds)). The memory the native code
allocates is host memory outside every limit, as the host memory behind a provider operation
is ([CAP-5](capabilities.md#cap-5-provider-operations)). A native allocation failure is a
result of the C function, and the wrapper maps it to its own error. A program that needs
native time or memory bounded relies on its package's audited bounds. Hirsel charges for neither.

## Outside replay

### FFI-8: A program that reaches foreign code is never recorded, replayed or reused

An entry is **foreign-reaching** if its checked [PROG-10](programs.md#prog-10-code-addresses)
closure contains a native foreign function. The closure includes indirect calls, retained
descriptors and finalizers, even on paths the run never takes. Each refusal names the
reached native function `G` with the least definition identity. Its site is the first
call to `G` in source offset order in the least-identity instance that calls it.
For a source-free recipe, the decision uses its native leaves and the site is the entry.
`E` names the entry.

| command | outcome |
|---|---|
| `hirsel build --set build.recording=true` and `hirsel run --record PATH` | the build is refused: `FFI-8: a recording build cannot reach foreign code: E reaches G` |
| `hirsel tape replay app --tape PATH`, with or without `--diagnose` | exits 2, before reading the tape, with `replay: refused: FFI-8: a recording build cannot reach foreign code: E reaches G` |
| `hirsel test --replay`: each selected foreign-reaching test | fails before its live recording half is built, with that test's line ending in `refused: FFI-8: a recording build cannot reach foreign code: E reaches G`. The other tests run as usual. |
| A creation (`hirsel deploy --spec SPEC --create`) or deploy with serving-start capture enabled in the group settings and a foreign leaf in the recipe | `deploy --create` refuses it before it creates the recording directory or connects, exiting 2 with `FFI-8: a recording build cannot reach foreign code: E reaches G`. A subsequent deploy with capture enabled is refused at the recipe's admission, after admission step 1 and before any object is fetched, assembled, published, previewed or launched, as `Failed(Denied)` with `FFI-8: a recording build cannot reach foreign code: E reaches G`. The same check runs on every assembly with the recording runtime, and on a cached assembly record before it is used. |
| `hirsel tape replay --state HOST_STATE --tape TAPE` | reads only the tape's routing header, resolves the recording ID through its pin to the assembly record, and checks that record's recipe. A recipe with a foreign leaf exits 2 with `replay: refused: FFI-8: …` before any record of the tape is read and before the image runs. |
| `hirsel test`: a test that reaches native foreign code | gets no pass key. It neither looks up nor publishes a cached pass ([PROG-4](programs.md#prog-4-tests)). It always runs, and it is never reported as reused. |

There is no recording form that leaves foreign calls out. A recording without a foreign call's
result and its handle transitions could be replayed to `Sealed` while having changed what the
run computed, so a recording build of a foreign-reaching program is refused outright. A test
that reaches foreign code is not fixed by its program and configuration alone, because the
native code may observe anything, so a pass is never reused. Archive pins do not make native
results deterministic.

### FFI-9: Foreign code in addresses and revisions

A foreign function has no checked IR. Its code address ([PROG-10](programs.md#prog-10-code-addresses))
is `H("hirsel.code-foreign.v1", e ‖ s ‖ x ‖ a)`. `e` is its identity encoding, and `s` its
PROG-9 header text `S` as a text. `x` is its C symbol as a text. `a` is the module's
**archive-set digest**: SHA-256 over the module's thread declaration, as the foreign leaf's
byte, and then its archive table, with no row count, each row
written in ascending order of target as the target text (its length as an unsigned LEB128
number, then its bytes), the 32-byte pin, the file's byte length as an unsigned
LEB128 number, and the row's system libraries as their number and then each name as a text
in ascending order. A slot that names a foreign function is bound `External` to that address. So
the address, and each caller's address and revision ([PROG-9](programs.md#prog-9-code-descriptors)),
is the same on every target, and it changes when any target's archive changes, when a row is
added, when a row's system libraries change, or when the header, the prefix or the thread
declaration changes. A revision names the code a call runs on every
target, so adding a musl row changes the revisions of the functions that reach that module.
See FFI-16 for contained function addresses.

## The `sqlite` package

The acceptance consumer is the package `hirsel.ai/sqlite@1`, at `core/programs/sqlite`. Its foreign
module `native` binds an **adapter**. This is the C file `hirsel_sqlite.c`, with its OS layer
(the mutexes and the memory VFS) in `hirsel_sqlite_os.c` and `hirsel_sqlite_os.h`, compiled
together with the SQLite amalgamation into one static archive per target. The adapter is the audited
code: it calls the SQLite API and gives each call the FFI-5 shape. The interface is
`pub opaque type Sqlite {}` in module `sqlite`, and the kinds are `DbHandle` and `StmtHandle`
there. Its archive rows are `x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu` and
`aarch64-apple-darwin`.

The [SQLite build script](../../core/programs/sqlite/build.sh) owns the archive recipe.
The [native laws](../../core/programs/sqlite/native_laws.c) check the adapter.

`SQLITE_THREADSAFE=1` (serialized) is chosen because tasks move between threads, helpers are
threads, and a statement and its connection are separate handles that two tasks may use at
once. Under `SQLITE_OS_OTHER=1` that setting alone selects SQLite's no-op mutex, so the adapter
supplies real ones. Once per process, with `pthread_once`, it calls
`sqlite3_config(SQLITE_CONFIG_MUTEX, &m)`, where `m` implements the `sqlite3_mutex_methods`
over `pthread_mutex_t`, with `PTHREAD_MUTEX_RECURSIVE` for `SQLITE_MUTEX_RECURSIVE` and the
static mutexes allocated once, and then `sqlite3_initialize()`. It keeps the first result
that is not `SQLITE_OK`, or `SQLITE_OK`, in a process global, and every open returns that code
without opening when it is not `SQLITE_OK`. SQLite then serializes any two calls on one
connection. Because a call on one connection may wait for another on that mutex, every
public function that passes a handle is `waits` (below), so no scheduler thread waits on it.
When the adapter reads an error message after a call on a live connection, it holds
`sqlite3_db_mutex` across the failing call and `sqlite3_errmsg`, so another call on the same
connection cannot replace the message in between. It never holds that mutex across a call
that can free the connection.

**OS layer and ambient state.** With `SQLITE_OS_OTHER` the adapter supplies `sqlite3_os_init`
and `sqlite3_os_end`, and it registers its VFSes itself. SQLite gets no ambient input:

- `xRandomness` fills its buffer with zero bytes. SQLite's PRNG then always starts from the
  same seed, so SQL `random()` and `randomblob()` are a fixed sequence, not a source of
  randomness. A program that needs random bytes binds bytes from `Random`.
- `xCurrentTime` and `xCurrentTimeInt64` return `SQLITE_ERROR`, so `'now'` in a date
  function gives `NULL`. `SQLITE_OMIT_LOCALTIME` removes the `localtime` and `utc` modifiers,
  which would read the host's time zone through libc, so they give `NULL` too. A program that
  needs the time binds a value from `Clock`.
- No busy handler is installed, so a busy database returns `SQLITE_BUSY` at once. The memory
  VFS's `xSleep` returns at once, having slept 0 microseconds. The Directory VFS's `xSleep`
  sleeps the requested microseconds with `nanosleep` and returns them: SQLite calls it during its finite WAL read retry before returning
  `SQLITE_PROTOCOL`, and it runs on the call's helper thread, never a scheduler
  thread. File locks stay nonblocking.
- `xDlOpen` and the other loader hooks are null.
- **The authorizer.** Right after a connection opens, the adapter installs, with
  `sqlite3_set_authorizer`, an authorizer that returns `SQLITE_DENY` for `SQLITE_ATTACH` and
  `SQLITE_DETACH` whatever their arguments, and for `SQLITE_PRAGMA` whose name is, in any
  case, `temp_store_directory`, `data_store_directory`, `soft_heap_limit` or
  `hard_heap_limit`, the pragmas that read or change process globals, and for
  `busy_timeout` with a value, which would install a sleeping busy handler (reading it is
  allowed); it allows everything else. If installing it fails, the open closes the connection and fails with that code. A
  computed attach name is denied too. `VACUUM` and `VACUUM INTO` attach a database internally
  through the same authorizer, so both fail with `SQLITE_AUTH` (23) when they are stepped. The
  null-name files SQLite opens are the adapter's in-memory files and never read
  `sqlite3_temp_directory`.
- **Untrusted schema.** Every open, in memory or in a `Dir`, then sets
  `SQLITE_DBCONFIG_TRUSTED_SCHEMA` to 0 and reads it back; if the call fails or the value is
  not 0, the open closes the connection and fails, so a database file's schema cannot run
  functions or virtual tables that are not marked innocuous.

**The control record.** A `DbHandle`'s pointer is the adapter's control record, not the
`sqlite3 *`: it holds the connection, a reference count and, the connection's VFS
context. A `StmtHandle`'s pointer is a statement record holding the `sqlite3_stmt *`, a
pointer to its connection's control record, the statement's column count and its **row
state**. A connection's count is one for its `DbHandle` and one for each statement prepared on
it. `close` drops the `DbHandle`'s count, and `finalize` calls `sqlite3_finalize`, reads
its code, and then drops the statement's count. When a count reaches zero, the adapter calls
`sqlite3_close` on the connection, which has no statement left, so it is never busy, and
frees the record. So a statement may outlive its connection's `close`: the connection stays
open, every later call on the statement is a valid C call on a live connection, and no
SQLite zombie connection is ever made. A release reports only a code. The message for it
comes from `sqlite3_errstr(code)`, which reads no connection, through the native function
`errstr` below.

### In-memory databases

The only VFS is `hirsel-none`. Its `xOpen` refuses every name with `SQLITE_CANTOPEN`, its
`xAccess` reports every name as absent, and its `xDelete` returns `SQLITE_IOERR_DELETE`. A
connection is opened with `sqlite3_open_v2(":memory:", &db, SQLITE_OPEN_READWRITE |
SQLITE_OPEN_CREATE | SQLITE_OPEN_EXRESCODE, "hirsel-none")`, with no URI flag. When it fails
with a non-null `db`, the adapter copies `sqlite3_errmsg(db)` into the error buffer and then
calls `sqlite3_close(db)` once. Temporary storage is in memory (`SQLITE_TEMP_STORE=3`).

The public API, in module `sqlite`:

The foreign module `native`, prefix `hsq_`, has exactly these functions. Every one is `waits`
except `errstr`, and every `e` is an error buffer:

- **Contract.** Every public function that passes a handle is `waits`, `bind_` and `column_`
  included: under the serialized mutex a bind can wait for a long query on another statement
  of its connection, and a wait on a helper parks only the task. `Db` and `Stmt` are `send`,
  so two tasks may each hold a statement of one connection; their calls are serialized by
  SQLite, and neither blocks a scheduler thread. A statement call passes the statement's
  handle only, and the adapter reaches the connection through the statement record.
- **SQL text.** `exec` and `prepare` pass `sql` as an immutable loan of exactly its bytes, and
  the adapter never calls a SQLite routine that reads to a terminator (`sqlite3_exec`
  included). Before C runs, the wrapper refuses a `sql` that holds a zero byte with
  `SqliteError(code: 1, message: "sqlite: SQL holds a zero byte")` and one longer than
  the [SQLite signed C length field](https://www.sqlite.org/c3ref/prepare.html) can represent with
  `SqliteError(code: 18, message: "sqlite: SQL is too long")`
  (`SQLITE_TOOBIG`); the adapter makes the same two checks and returns the same codes. `exec`
  loops `sqlite3_prepare_v3(db, p, n, 0, &st, &tail)` over the remaining bytes: it steps each
  statement to `SQLITE_DONE`, finalizes it, and goes on from `tail` until no bytes remain; a
  null statement, from whitespace or comments, is skipped. The first error ends the loop with
  its code. `prepare` prepares the first statement the same way, but with
  `SQLITE_PREPARE_PERSISTENT`, since the statement it returns is held and reused, and then
  prepares the rest:
  if the rest is not empty of statements, it finalizes both and fails with
  `SqliteError(code: 1, message: "sqlite: prepare takes one statement")`. A `sql` with no
  statement at all fails with `SqliteError(code: 1, message: "sqlite: no statement")`, so
  `prepare` never returns a statement record over a null `sqlite3_stmt *`.
- **Indexes and lengths.** A parameter index is 1 or more and a column index is less than the
  statement's column count. The wrapper checks both before C runs: a bind index of 0 or above
  the [SQLite signed C index](https://www.sqlite.org/c3ref/bind_blob.html) can represent gives
  `SqliteError(code: 25, message: "sqlite: parameter index out of range")`
  (`SQLITE_RANGE`). Bytes and text are bound with `sqlite3_bind_blob64` and
  `sqlite3_bind_text64` with the `uint64_t` length and `SQLITE_TRANSIENT`, so SQLite copies
  them before the bind returns and keeps no loaned pointer, and a length SQLite does not take
  comes back as its own `SQLITE_TOOBIG`. No length or index is cast to `int` without a check.
- **Row state.** The statement record's row state is `none` after `prepare`, `reset` and a step
  that does not return `SQLITE_ROW`, and `row` after a step that does. The wrapper's `Stmt`
  mirrors it in a private field, with the column count from `column_count` at `prepare`. A
  `column_` call with no current row fails before C with `fail("sqlite: no current row")`, and
  one whose index is not below the column count fails with
  `fail("sqlite: column index out of range")`, so SQLite's undefined column reads are never
  reached. The adapter checks both again.
- **Column values.** `column_kind` reads `sqlite3_column_type` before any conversion, so the
  kind is the stored one. `column_bytes` appends the column's bytes to `out`: `column_len`
  takes the kind first, then calls `sqlite3_column_blob` (or `_text` for text) and then
  `sqlite3_column_bytes`. When the pointer is null for a non-empty value, or the conversion
  ran out of memory (`sqlite3_errcode` is `SQLITE_NOMEM` under the connection's mutex),
  `column_len` returns −1 with the error in `e`, and `column_bytes` returns that error. The
  wrapper then grows `out` by the length with `list.fill`, and `column_copy` writes exactly
  `len(out) − start` bytes at `start`, from the same value, and returns 0, or
  `SQLITE_MISUSE` (21) when the column's length differs. Both run while the task
  holds `mut s`, so no other call on the statement runs between them. An empty blob and `NULL`
  are told apart by `column_kind`.
- **Errors.** `SqliteError` carries the extended result code and the message.
  The adapter truncates the message at a UTF-8 character boundary within
  `sqlite_error_text_max_bytes`. It reports `"sqlite: error text is not UTF-8"`
  for invalid UTF-8 and `"sqlite: no error text"` for an empty message. A release
  with a nonzero result uses `sqlite3_errstr` for its message after release.

  Except for releases, a fallible adapter function takes an error buffer `mut e: Bytes`.
  It requires room for a little-endian `i32` followed by `sqlite_error_text_max_bytes`
  message bytes. The wrapper supplies a zero-filled buffer. On failure the adapter
  writes the code and message, leaving the unused suffix zero. It writes nothing if the
  buffer is too short. An `i32` return carries the code directly. When `open_memory` or
  `prepare` returns `None`, the wrapper reads the code from the buffer. It reads the
  message through the first zero byte or the end of the buffer.
- **Release.** `close` and `finalize` release through the control record (above). Each
  consumes its handle whatever it returns (FFI-6). The public `close` and `finalize` end their
  resource by a whole destructure, so its finalizer does not run
  ([FAIL-11](failure.md#fail-11-resources)), and then issue the release as their next call, with
  nothing fallible in between; the error buffer comes after:

  ```hirsel unbuilt
  pub fn close(take db: Db) -> Result[(), SqliteError] waits {
    let Db(f: f, p: p) = take db          // db ends without its finalizer
    let rc = native.close(f, p)            // a release: not cancelled, allocates nothing
    if rc == 0 { Ok(()) } else { Error(release_error(f, rc)) }
  }
  ```

  A `Db` or `Stmt` dropped without these is released by its finalizer, and the result is
  discarded. A finalizer that fails or is abandoned leaves the release to the run (FFI-6).
- **A refused admission.** A function that receives a new handle builds its resource as its
  next step, with nothing fallible in between. When a `Db` or `Stmt` literal returns
  `Error((c, (f, p, ...)))`, the wrapper releases `p` with `native.close` or `native.finalize`.
  It then returns `Error(SqliteError(code: 7, message: "sqlite: no capacity for the handle"))`,
  where 7 is `SQLITE_NOMEM`.
- **Native bounds.** A query's native time and SQLite's heap are not charged (FFI-7).

### Databases in a granted directory

Persistent databases use a granted `Dir`. Every file that SQLite opens, deletes
or checks for the database goes through that directory: the database, its rollback journal,
its WAL and its `-shm`. Temporary files never reach a directory.

- **Directory ABI.** A foreign parameter `d: Dir` passes to C two parameters,
  `int d_fd, uint32_t d_flags`; its ABI text is `dir`. `d_fd` is a new `O_RDONLY |
  O_DIRECTORY | O_CLOEXEC` descriptor for the directory, which can be synced, and which the
  callee owns from then on and must close exactly once. Bit 0 of `d_flags` is set when the
  `Dir` permits writing. This is the one descriptor transfer in the ABI. A `Dir` made by
  virtual construction, or by the model world, has no descriptor, and the call fails in
  FFI-6's preflight with `Fail("foreign call needs a host Dir")`, before any handle is marked.
  The run makes the descriptor at the call's issue. A failure to make it, such as the
  descriptor table being full, is delivered as `d_fd = -1`, and the callee returns its own
  error.
- **API.** `pub fn open(f: Foreign[Sqlite], d: Dir, name: String) -> Result[Db, SqliteError]
  waits`, over `native.open(f, d, name: Bytes, mut e) -> Option[foreign.Ptr[DbHandle]] waits`.
  `name` is nonempty and at most `sqlite_leaf_max_bytes` bytes. It uses only
  `A`–`Z`, `a`–`z`, `0`–`9`, `.`, `_` and `-`. It does not start
  with `.`, and it does not end with `-journal`, `-wal` or `-shm`. Any other name gives
  `SqliteError(code: 14, message: "sqlite: name is not one leaf in the directory")`
  (`SQLITE_CANTOPEN`) before C runs. A read-only `Dir` opens with `SQLITE_OPEN_READONLY`.
- **One VFS per connection.** For each `open`, the adapter makes a **VFS context** holding the
  root descriptor, whether it may write, and the database's leaf name, and registers a VFS of
  its own, named `hirsel-dir-<n>` with `n` a process counter, whose `pAppData` is that context.
  It passes that name to `sqlite3_open_v2`. Every method finds the root, its rights and the
  database through `pAppData`, never through a pathname, so two opens with one leaf under two
  grants can never use each other's root. `xFullPathname` returns `/` and the leaf. The context
  belongs to the control record: after the connection's `sqlite3_close` returns, the adapter
  unregisters the VFS and closes the root descriptor, once, whether or not any file ever
  opened. If the open fails, it does the same right after its `sqlite3_close`.
- **Names.** A name SQLite passes to `xOpen`, `xAccess` or `xDelete` is admitted only when it is
  `/` and exactly the context's leaf, or that leaf followed by exactly `-journal`, `-wal` or
  `-shm`, and its open flags' file kind matches: `SQLITE_OPEN_MAIN_DB` for the leaf,
  `MAIN_JOURNAL` for `-journal` and `WAL` for `-wal`. Every other name and kind gives
  `SQLITE_CANTOPEN` (`SQLITE_IOERR_DELETE` for a delete, absent for an access), a
  super-journal open (`SQLITE_OPEN_SUPER_JOURNAL`) and every name read from a journal on disk
  included, so recovery that names any other file fails and never escapes the directory.
  `xOpen` acts through `openat2(root, leaf, RESOLVE_BENEATH | RESOLVE_NO_SYMLINKS |
  RESOLVE_NO_MAGICLINKS)`, `xAccess` through the same `openat2` with `O_PATH` and an `fstat`,
  never `faccessat`, and `xDelete` through `unlinkat` on the root. Only regular files are
  opened, and the main database is refused with `SQLITE_CANTOPEN` when its link count is not 1,
  because SQLite finds a database's journal by its name and two names of one file would have
  two journals. A null-name open, which SQLite makes for temporary and sort files that
  `SQLITE_TEMP_STORE=3` did not keep in memory, gets an in-memory file of the adapter, never a
  host file. A rename of the directory while it is open does not move the descriptor.
- **Read-only.** In a context that may not write, every `xOpen` that asks for
  `SQLITE_OPEN_READWRITE` or `SQLITE_OPEN_CREATE` gives `SQLITE_CANTOPEN` before any system
  call, with no read-only retry (SQLite's own Unix VFS retries; this one does not); files are
  opened `O_RDONLY`; `xDelete` gives `SQLITE_IOERR_DELETE`; and `xShmMap` gives
  `SQLITE_IOERR_SHMOPEN`. SQLite opens a WAL only with `SQLITE_OPEN_READWRITE |
  SQLITE_OPEN_CREATE`, so a WAL database cannot be read through a read-only `Dir`: its
  first statement fails with `SQLITE_CANTOPEN`, and `open` itself succeeds, because SQLite
  reads nothing until then. A rollback database can be read.
- **File methods.** Offset reads that zero-fill short reads, writes, `ftruncate`, `fsync` for
  `xSync`, and `SQLITE_NOTFOUND` for unhandled file controls. After creating or deleting a
  journal or WAL, the adapter calls `fsync` on the root descriptor, and an error of any
  `fsync` is returned as `SQLITE_IOERR_FSYNC` or `SQLITE_IOERR_DIR_FSYNC`, never dropped. On a
  failed open `pMethods` stays null after the partial state is cleaned.
- **Locks.** The five lock levels use open file description locks (`F_OFD_SETLK` with
  `F_RDLCK`, `F_WRLCK` and `F_UNLCK` over SQLite's own byte ranges: the pending byte, the
  reserved byte and the shared range), never `F_SETLK` and never a waiting form. An OFD lock
  belongs to its own open file, so two connections in one process exclude each other exactly
  as two processes do, and closing one connection's descriptor never releases another's
  locks. A lock that is held elsewhere gives `SQLITE_BUSY` at once.
- **WAL index.** Each connection opens the `-shm` of its leaf under the same root through
  `openat2`, maps each region it is asked for with `MAP_SHARED`, and locks with `F_OFD_SETLK`
  on its own descriptor over SQLite's shm lock slots, so two connections, in one process or
  two, see one WAL index and exclude each other. An opener first queries the dead-man byte
  (offset 128 of the `-shm` file, as in the
  [SQLite Unix VFS](https://sqlite.org/src/file?name=src/os_unix.c)) with `F_OFD_GETLK`, as SQLite's
  `unixLockSharedMemory` does. If another descriptor holds it shared, the opener is admitted
  without truncating. If one holds it exclusive, the open gives `SQLITE_BUSY`, because that
  first opener may have died before its truncation finished, and SQLite retries. If it is
  free, the opener takes it exclusive (`SQLITE_BUSY` if it loses that race) and truncates the
  file to zero, so a stale index from a crash is never read. Every admitted opener then holds
  the byte shared. To extend the file for a new region, the adapter writes the last byte of
  each new `sqlite_shm_allocation_page_bytes`-byte allocation unit before mapping, so the file's size
  never runs ahead of the pages written: a full disk gives `SQLITE_IOERR_SHMSIZE` there, before
  the region is mapped, rather than `SIGBUS` on a later store. Like SQLite's, this does not
  make every later fault of the mapping impossible. `xDeviceCharacteristics` reports 0, so
  `SQLITE_IOCAP_POWERSAFE_OVERWRITE` stays clear for an arbitrary granted directory. `xShmBarrier` is a sequentially
  consistent fence. `xShmUnmap` unmaps, closes, and with its delete flag, which SQLite passes
  only when this connection is the last one, removes the `-shm` with `unlinkat` on the root.
- **Durability.** A commit is durable as SQLite's own contract makes it, over `xSync` that
  really syncs and the directory syncs above. The sync barriers are SQLite's, not
  `host.sync`'s, and a SQLite database is not the store's durability contract
  ([CAP-9](capabilities.md#cap-9-recording-is-outside-the-program)). It holds for a database
  opened always by one leaf name, from any number of connections and processes.
- **Refused selection.** URI filenames are off globally (`SQLITE_USE_URI=0`, no
  `SQLITE_CONFIG_URI`) and in every open, so `file:` and `vfs=` have no meaning and name a
  leaf, which the leaf rule refuses. The authorizer denies `ATTACH` and `DETACH`, so `VACUUM`
  and `VACUUM INTO` fail with `SQLITE_AUTH`.

## Laws

The [native FFI fixture](../../core/programs/ffi_laws/), [front refusal cases](../../core/front/cases/ffi/)
and [SQLite fixtures](../../core/programs/sqlite/) own the native laws.
[Native verification](../../core/programs/ffi_laws/VERIFICATION.md) lists their oracles.

## Contained foreign code

FFI-10 to FFI-16 add a second kind of foreign module, a **contained module**. Its native
code is shipped as one pinned WebAssembly module, not as a static archive. The run executes it
inside an embedded Wasmtime, and the module has no access to the process or the OS. The
wrapper syntax does not change: the module's functions are still bodyless headers, the
capability is still `Foreign[I]`, and handles are still `foreign.Ptr[K]`. What changes is what
the run promises. FFI-1 trusts an archive with the whole process. A contained module is trusted
with nothing. Its time is bounded by the program's own `bound steps`, and its linear memory and
tables are charged to the program's own limits (`bound bytes` or the root limit). Its stack and
the engine's state for it are host memory outside every limit, as FFI-6's handle table is
(FFI-13). It cannot touch the process, so it needs no audit and no launch-time trust line. Its
results are a function of its inputs, so a program that reaches only contained code keeps
SEM-8, recording and replay. A test that calls contained code takes `Foreign[I]`, so PROG-4
never reuses its pass (FFI-14).

The native compiler and runtime support contained modules on Linux x86-64 and AArch64.

### FFI-10: Contained modules and their build

A `Package.foreign` row selects the `Contained` variant to bind a Wasm module.

```hcfg
foreign: Some([
    ("native", Contained(symbols: "hpng_", file: "native/png.wasm", sha256: "<64 lower-case hex digits>")),
]),
```

- `file` ends in `.wasm` and follows the Packages path and capture rules. `sha256`
  pins the raw bytes. One module row serves every supported target.
- [Canonical package content](packages.md#1-canonical-library-content) binds the
  contained module's path, pin and bytes in its foreign-module row.
- `symbols` gives the module's symbol prefix. Foreign function `f` is the **export** whose
  name is the prefix followed by `f`.

The [Wasm fixture build](../../core/programs/wasm_laws/build.sh) shows how to produce
a pinned module. The generated `hirsel inspect --foreign-header P` header uses 32-bit
linear-memory addresses. `hirsel inspect --foreign-abi P` prints the exact text that
the module supplies in its `hirsel_abi` custom section (FFI-11).

**What containment promises.** A contained module runs in the program's process, beside its
secrets (`Secret`, TLS keys). Containment promises that the module reads and writes only its
own linear memory, its loans and the null imports' fixed answers. It does not promise that
the module cannot learn anything through timing: the guest has no clock, no threads and no
shared memory, so it has no timer of its own, and Cranelift's heap Spectre mitigations stay on
(FFI-15). Timing channels are outside the containment guarantee. A module that must not run beside the
program's secrets is not a case this section serves.

### FFI-11: A contained module is admitted by its pin and its shape

A build whose checked reach holds a function of contained module `M` checks `M` before it
compiles or links anything. The checks run in this order, and the first that fails refuses the
build. Sites and `P`, `F` and `S` are as in FFI-3.

| check | refused with |
|---|---|
| its SHA-256 equals the pin (first, before any byte is parsed) | `FFI-11: module F of P does not match its pin: expected sha256 E, found sha256 O` |
| it starts with `\0asm` and has version 1: a core module, not a component (layer 1) | `FFI-11: module F of P is not a core WebAssembly module` |
| it validates under exactly the **admitted features** (below), with Wasmtime's `wasmparser` at the pinned version (FFI-15) | `FFI-11: module F of P is not valid with the admitted features: D`, `D` being the validator's first error |
| it defines exactly one memory and imports none, and the memory is exported as `memory` (validation has already refused a second memory, a shared memory and a 64-bit memory) | `FFI-11: module F of P: X`, where `X` is `no memory`, `an imported memory` or `a memory not exported as memory` |
| it imports no table, global or tag, and each function it imports is a **null import** (FFI-12) with the type that FFI-12 gives | `FFI-11: module F of P imports MOD.NAME, which is not a null import` |
| it has no start function, exports no `_start`, and exports `_initialize` only as `[] -> []` | `FFI-11: module F of P has a start function` (or `exports _start`) |
| every function it exports, other than `_initialize`, starts with `M`'s prefix | `FFI-11: module F of P exports NAME, which does not start with the prefix X` |
| for each reached foreign function, `S` is exported as a function whose core type is the one FFI-12 derives from the header; when any reached function has a loan parameter, `<prefix>loan_area` is exported as `[i32] -> [i32]` | `FFI-11: module F of P does not export S, declared at SITE`, or `… exports S as T, but its header gives U` |
| it has exactly one custom section `hirsel_abi`, and for each reached function its line equals the ABI text line, with `MODE` set to `contained` | `FFI-11: module F of P has no ABI text`, or `… the ABI of S is L, but its header declares A` |

**Admitted features.** Hirsel accepts the
[WebAssembly 2.0 core instruction set](https://www.w3.org/TR/wasm-core-2/),
tail calls and extended constants. Its validator excludes `GC_TYPES`, so
`funcref` is the only reference type and `externref` is refused. Threads, shared
memory, atomics, relaxed SIMD, memory64, multi-memory, exception handling, GC,
function references, stack switching, wide arithmetic, custom page sizes and
components are outside the admitted set.

A contained module adds no link input and is never handed to the system linker. The driver
reads its bytes from the package resolution's capture, checks them in a sealed memory file, as
FFI-3 says for archives, and passes only the sealed bytes to the compiler (FFI-15).

### FFI-12: The contained ABI

**Calls.** A contained foreign function is called with Wasmtime's typed call on the calling
task's own instance (FFI-13). Parameters after `Foreign` and the result map as follows. A
pointer is a 32-bit address in the instance's linear memory.

| Hirsel | Wasm core type | C in the generated header | rule |
|---|---|---|---|
| `u8` `u16` `u32` | `i32` | `uint8_t` .. `uint32_t` | passed zero-extended; a result takes the low bits, as the C ABI does |
| `i8` `i16` `i32` | `i32` | `int8_t` .. `int32_t` | passed sign-extended; a result takes the low bits |
| `u64` `i64` | `i64` | `uint64_t`, `int64_t` | by value |
| `f32` `f64` | `f32` `f64` | `float`, `double` | by value; every NaN on either side is SEM-2's one NaN (FFI-14) |
| result `()` | no result | `void` | |
| `b: List[T]`, `T` a scalar | `i32 i32` | `const C *b_ptr, uint32_t b_len`, `C` the C type of `T` | an immutable loan, **copied in** |
| `mut b: List[T]`, `T` a scalar | `i32 i32` | `C *b_ptr, uint32_t b_len` | an exclusive loan, **copied in and back** |
| `p: foreign.Ptr[K]` | `i32` | `void *p` | a handle in use (FFI-6) |
| `take p: foreign.Ptr[K]` | `i32` | `void *p` | a release (FFI-6) |
| result `Option[foreign.Ptr[K]]` | `i32` | `void *` | 0 is `None` |

`Dir` is refused in a contained module, at the parameter: `FFI-12: a contained function takes
no Dir`. So is `waits`, at the header: `FFI-12: a contained function is never waits`. A
contained call blocks on nothing. It runs on the calling task's thread, and when it computes
for long it yields at slice ends (FFI-13), so `waits` would mean nothing. Leaving it out keeps
the caller's signatures honest.

**Loans are copies.** Linear memory is the module's, so a loan is never a pointer into Hirsel
storage. FFI-5's loan rule gives each loan's elements, their representation and its length
in elements, and a loan's **bytes** are its length times its element's size. When a call has
loan parameters, the run first calls `<prefix>loan_area(n)` on the
instance. `n` is the sum, over the loans, of each loan's bytes rounded up to 8, and it is at most
`2^32 − 8`. A larger total fails the call before anything runs, with `Fail("contained loans
exceed linear memory")`. The returned address `a` must be nonzero, a multiple of 8, and satisfy
`a + n` ≤ the memory's current size. Otherwise the call fails with `Fail("contained loan area
out of bounds")` and the function is never entered. The loans are laid out in parameter order
from `a`, each at an offset that is a multiple of 8. Each loan's bytes are copied in, and the
function is called with each loan's address and its length in elements. An empty loan gets the address of its
own place in the layout, which is nonzero, with length 0. When the function returns normally,
each exclusive loan's bytes are copied back into its Hirsel list, each NaN of a float loan as
SEM-2's one NaN. The list's length never
changes. When the call traps or runs out of steps, nothing is copied back, so an exclusive loan
keeps its bytes from before the call. `loan_area` is the module's own code, and its fuel
counts toward the call (FFI-13). Because a loan is a copy, a module that keeps a loan's address
after the call reads only its own memory. The FFI-1 native contract on loans has nothing left
to protect, and a contained module is not bound by it.

**Handles.** The handle table, its states and the call protocol of FFI-6 apply unchanged, with
two differences. First, the pointer index is per instance. An address names memory in one
instance only, so two instances may each return the address 16 for different objects, and both
are accepted. Second, each handle records the instance generation that made it (FFI-13). A handle of a
discarded generation is **orphaned** (FFI-13).

**A contained handle is not `send`.** For a contained kind `K`, `foreign.Ptr[K]` is plain but
not `send`, and so is not `cross`. A resource that holds one may not declare `send` (CONC-2,
OWN-4). This is the one change the same wrapper syntax costs. A contained `Db` cannot move
between tasks. Its instance belongs to the task, and a handle is an address in that task's
memory. `Foreign[I]` itself stays plain, `shareable` and `send`, so every task can call `I`, on
its own instance.

**Null imports.** A `wasm32-wasip1` module may import functions only from
`wasi_snapshot_preview1`, and only these, each with its preview-1 core type. Each one gives a
fixed answer that reads nothing outside the instance:

| import | answer |
|---|---|
| `args_sizes_get`, `environ_sizes_get` | writes `0, 0`; returns 0 |
| `args_get`, `environ_get` | writes nothing; returns 0 |
| `fd_write`, `fd_read`, `fd_close`, `fd_seek`, `fd_fdstat_get`, `fd_prestat_get`, `fd_prestat_dir_name` | returns `EBADF` (8), writes nothing |
| `clock_time_get`, `clock_res_get`, `random_get`, `poll_oneoff` | returns `ENOSYS` (52), writes nothing |
| `sched_yield` | returns 0 |
| `proc_exit(c)` | ends the call as the trap `exit c` (FFI-14) |

A pointer argument of a null import is never read, and the only writes are the two `0` words
of the `*_sizes_get` calls. They are bounds-checked like any guest store, and an out-of-bounds
address traps as `memory out of bounds`. Every other import is refused by FFI-11. So a
contained module has no clock, no randomness, no file, no environment and no output.

### FFI-13: Instances, bounds and steps

**One instance per task and interface.** A task's first call of a function of contained
interface `I` instantiates `I`'s module in a new Wasmtime `Store` that belongs to the task.
Every later call by that task uses this **instance**, and no other task ever reaches it.
Instantiation runs `_initialize` when the module exports it. Its memory and fuel are charged to
that first call, under the limit and step bound current at the call. A trap during
instantiation (an active data or element segment out of range, or a trap in `_initialize`)
fails that first call with FFI-14's text for it, and no instance is made: the task's next call
instantiates again. A flow stage (CONC-14) never calls contained code, because a stage body
holds no capability and so no `Foreign[I]`. Because the instance is
task-private and its handles are not `send`, the order of calls into any instance is its task's
program order. No event is added to CONC-10, and nothing here depends on the order between
tasks. When the task ends, after its finalizers have run, the run drops the instance and
refunds its memory charge. It runs no release for the handles still live: a release can only
change the instance's own memory, which is dropped with it, so it would observe nothing.
Those handles become consumed. FFI-6's run-end release therefore does not apply to contained
kinds. A resource's mechanical release (FFI-6) still runs while the task lives.

**Discarding.** An instance is **discarded** when a call into it traps (FFI-14) or stops with
`OutOfTime`. Its state may then be partway through an update, so it is never entered again.
Its memory charge is refunded. Its live and in-flight handles become **orphaned**, and no
release runs for them, since their memory is gone. Every call that passes an orphaned handle,
an explicit release included, fails in FFI-6's preflight with `Fail("foreign instance
discarded")` and enters nothing; a release passing it also consumes it, so a second release
fails with `Fail("foreign handle released")`. FFI-6's mechanical release, after a resource's
finalizer, skips an orphaned handle and consumes it without a cause. So a finalizer written as
`drop(o) { let _ = free(o.f, o.p) }` fails with that cause, reported as every finalizer failure
is (FAIL-12), and the handle is still consumed exactly once. The task's next call of `I` makes a new instance of the next **generation**. So
one bad input costs that task one instance. It never costs a later caller a wrong answer.

**Bytes.** Linear memory is charged to the program's limits. At instantiation, the module's
initial memory, in [WebAssembly pages](https://www.w3.org/TR/wasm-core-2/#memory-instances), is admitted against the limit current at the call,
along with its initial tables at 8 bytes per element. A refusal raises `Capacity(c)` at the
call (MEM-21). Nothing is instantiated and no module code runs. Each `memory.grow` and
`table.grow` admits its growth against the limit current at the contained call that executes
it. If the limit refuses the growth, WebAssembly receives −1 and the refused
admission counts as a CONC-10 event. Growth past the declared memory or table
maximum returns −1 before admission, without a charge or a CONC-10 event. A charge outlives the bound scope that made it, as any surviving charge
does, and is handed over to the parent on the scope's exit (MEM-20). It is refunded when the
instance is discarded or dropped. Memory never shrinks while the instance lives. A host that
refuses the pages a granted grow needs stops the run with `HostMemory` (FAIL-15), as it does
for any engine memory. The run reserves the address space before the call, so the guest
never sees that refusal.

Only linear memory and tables enter program byte limits. The fiber stack,
instance context and address reservation are host memory. Each memory32 instance
reserves its WebAssembly address range plus `contained_memory_guard`. A host
reservation or growth refusal stops the run with `HostMemory`.

**Slot reuse.** Each new instance sees zeroed linear memory at its initial size.
Globals, tables and handles are fresh. Growth is charged to the new instance's grant
even when the host reuses a reservation. The idle stack and memory caches each keep
at most the smaller of `contained_idle_slot_max` and the root byte limit divided
by `contained_fiber_stack_bytes`.

**Steps.** The ordinary foreign call charge is FFI-2's. Before copying a loan,
the call charges for copy-in and for any exclusive copy-back as
[MEM-30](budgets.md#mem-30-step-bounds) charges byte loans. The call then charges
the ceiling of each entry's fuel divided by `contained_fuel_per_step`.
Entries include instantiation with `_initialize`, `loan_area` and the foreign
function. The toolchain selects one operator cost table per build.
Structural control operators, `nop` and `drop` cost no fuel. Other operators
cost one fuel unit plus one per byte of a bulk memory copy, fill or initialization,
or one per element of a bulk table copy, fill, initialization or growth.
`memory.grow` uses the byte admission rule above for its pages.

**Fuel checks.** Fuel checks occur at function entry, loop headers and before
bulk operations whose cost is dynamic or exceeds 128 fuel, as specified by
[Wasmtime's `pre_translate_bulk_op`](https://docs.rs/crate/wasmtime-internal-cranelift/48.0.10/source/src/func_environ.rs#5002).
A checked bulk operation must have its full fuel before it executes. A straight-line return
or trap settles the charge under Bounds and FFI-14.

**Granules.** The fuel granule `G` is `contained_granule_steps` times
`contained_fuel_per_step`. Each entry starts with a fresh granule. Its fuel
allowance is `F + 1`, with `F` equal to the remaining bound steps times
`contained_fuel_per_step`, capped at `u64::MAX - 2`. With no bound, its fuel is
`u64::MAX`. A granule end counts at least one granule of executed fuel. A bulk
operation can debit more than one granule at that point.

**Bounds.** With a bound current, the store holds exactly one unit of fuel more than the bound
pays for. A call **runs out** in three cases:

- an entry reaches a fuel check after consuming more than `F`. The reserve cannot refill it,
  and Wasmtime raises `Trap::OutOfFuel` at that check;
- an entry returns normally and `Store::get_fuel` reads 0. It then consumed at least `F + 1`,
  because `get_fuel` saturates at 0 for any overdraw (store.rs:1501). When it reads more than
  0, the entry consumed exactly `F + 1 − get_fuel`;
- an entry traps and `Store::get_fuel` reads 0. The stored consumption has reached at least
  `F + 1`, so the call runs out. A trap whose stored fuel is above 0 is reported as the trap
  even when the entry had passed `F` in the straight-line run that led to it. The charge is
  capped at the steps remaining in the bound (FFI-14 Fuel at a trap).

A call that runs out raises `OutOfTime` at its call site (MEM-30). Its result is dropped,
nothing is copied back, the instance is discarded, and the call takes exactly the steps its
bound had left. An `isolate` does not catch it there. The bound's scope does. A call that does
not run out takes ⌈`u` / `contained_fuel_per_step`⌉ steps for its exact `u`, and the next entry's `F` is computed
after them. So a contained call never takes more steps than its bound has left, and its work
past the bound is at most one straight-line run: the operators after its last fuel check, up to
the next check or the return. A bulk operation that would pass the bound is stopped before it
runs. With no bound current, the store holds `u64::MAX` fuel. A refused `table.grow` is charged
for the elements requested, so a call can spend that fuel. `Trap::OutOfFuel` with no bound current
fails the call with `Fail("contained trap: out of fuel")` and discards the instance (FFI-14).

**Slice ends.** The entry's future holds the store, so the run cannot read the fuel at a
granule end. It counts each granule end as exactly `contained_granule_steps` steps.
While a bound is current, when that count crosses the next slice boundary
defined by [MEM-30](budgets.md#mem-30-step-bounds), the task takes exactly one slice end there (MEM-30), and the scheduler
may run another task before the entry resumes. There are no slice ends without a bound. When the entry ends, the run adds the steps that the granule ends did not count: at a
return, the exact steps less those counted; at a trap, the trap's steps (FFI-14) less those
counted. The task's next slice end then follows MEM-30 from the new count. So inside a
contained call a slice end can fall late, by the fuel that bulk operations consumed past
their granule's `G`, and there is at most one slice end per granule end. Where a slice end
falls is a function of the code path alone, so it is the same on every run of one build. A
bound's exhaustion is never late, because the store's fuel decides it.

**Stack.** The contained call runs on a fiber of `contained_fiber_stack_bytes`
with the guest allowance [`host.foreign.wasm_stack`](../operator-settings.md#host-foreign-wasm-stack) from this run's launch metadata.
The host binds foreign settings for `hirsel run` from the private configuration's
`foreign: Some(ForeignSettings(...))` or a scoped `--set KEY=VALUE`. For a native executable, pass assignments before program arguments, as in
`./program --hirsel-set=host.foreign.wasm_stack=65536`.
Exhausting the guest allowance
traps as `stack overflow`. The fiber is host memory. The guest's overflow point
and its charged steps are deterministic for the same launch inputs within a build ([SEM-8](semantics.md#sem-8-determinism)).

### FFI-14: Determinism, traps and replay

**Determinism.** Every contained call is a function of these values: the module's bytes, the
pinned Wasmtime and its configuration (FFI-15), the instance's state, and the call's arguments.
Nothing else enters it. The engine is configured to make that true:

- `cranelift_nan_canonicalization` is on. Wasmtime then canonicalizes NaNs, its docs say, "into
  a particular, canonical NaN value", covering `f32`, `f64` and `v128`. In Wasmtime 48.0.10
  that value is Cranelift's `Ieee32::NAN` and `Ieee64::NAN`: `0x7fc00000` and
  `0x7ff8000000000000`, which are SEM-2's NaNs (`cranelift/codegen/src/nan_canonicalization.rs`,
  `ir/immediates.rs`). A NaN result is still made canonical at the boundary, as FFI-5 says.
- Relaxed SIMD and threads are refused by FFI-11, not made deterministic. Wasmtime's
  deterministic-execution guide offers `relaxed_simd_deterministic` "at the cost of
  performance" or turning the proposal off. Off is the smaller trusted surface.
- Nothing is imported except the null imports, so there is no clock, randomness or host
  input. That follows the guide's first rule: "Do not give Wasm programs access to
  non-deterministic host functions."
- Fuel, not epochs, bounds and slices the work (FFI-13). `memory_init_cow` is off, because the
  guide warns that otherwise "instantiation can consume a different amount of fuel depending on
  the host".
- Growth is decided only by the program's limits. The guide warns that `memory.grow` may
  otherwise "non-deterministically succeed or fail". Here a host refusal is a run stop, not an
  answer (FFI-13).

**Traps.** A trap ends the call, discards the instance (FFI-13) and fails the call with
`Fail("contained trap: X")` at the call site. The table maps
[Wasmtime traps](https://docs.wasmtime.dev/api/wasmtime/enum.Trap.html) to Hirsel failures.

| Wasmtime `Trap` | `X` |
|---|---|
| `UnreachableCodeReached` | `unreachable` (a Rust panic under `panic = "abort"`, or a C `abort()`) |
| `MemoryOutOfBounds` | `memory out of bounds` |
| `TableOutOfBounds` | `table out of bounds` |
| `IndirectCallToNull` | `indirect call to null` |
| `BadSignature` | `bad signature` |
| `IntegerOverflow` | `integer overflow` |
| `IntegerDivisionByZero` | `integer division by zero` |
| `BadConversionToInteger` | `bad conversion to integer` |
| `StackOverflow` | `stack overflow` |
| `proc_exit(c)` (FFI-12) | `exit c`, with `c` printed as an unsigned 32-bit number in decimal |
| `OutOfFuel` | with a bound current, `OutOfTime` (FFI-13 Bounds); with none, `out of fuel` |

Every other variant belongs to a feature that FFI-11 refuses, so a module that reaches one
means Wasmtime broke its own feature set. That is a failed runtime invariant, not a property of
the guest, and the process aborts as on any failed invariant of the runtime. No run stop name
and no `Fail` text is given to it. `Trap::OutOfFuel` belongs to no refused feature, so the listed
`out of fuel` trap takes precedence over the invariant-failure rule. FAIL-2's `Fail` row
lists these texts, and FFI-12's and FFI-13's. A trap is a failure, not environmental
termination. It runs every cleanup that FAIL-8 runs, and an `isolate` catches it. This is the
difference from FFI-1, where a native crash takes the process.

**Fuel at a trap.** Wasmtime's docs say "fuel accounting is not precise when WebAssembly
traps." The store's value lags the code: it holds the counter as last written, at a call, a
return, `unreachable` or a granule end (FFI-13 Fuel checks). So a loop with no call writes it
only at its granule ends. Let `s` be the fuel the store reports consumed at the trap entry
(`F + 1 − get_fuel`, or `2^64 − 1 − get_fuel` with no bound). The entry is charged `s + G`
fuel, and with a bound current at most `F`: the trapping call takes ⌈(`s` + `G`) / `contained_fuel_per_step`⌉ steps
for that entry, capped at the steps its bound has left, beside its other entries' exact steps
and its copy steps. Since `s` is at least the fuel counted at the entry's granule ends, a
trapping call gets less than one granule plus one straight-line run of work free. That run
can span an entire function body. A caller that catches the trap
and calls again under `bound steps n` does `O(n)` work.
`s` is a function of the code path alone. It is the same on every run of one build (law FW8),
and nothing compares it across builds (SEM-8).

**Replay.** A program reaching native code follows FFI-8. A contained-only call
runs again during tape replay from the same program values without its own tape
record. Its steps, slice ends, charges, refusals and failures follow SEM-8.
[PROG-4](programs.md#prog-4-tests) governs reuse for contained-only tests.

**Grants.** A contained interface's `Foreign[I]` gives no process authority. So FFI-1's and
FFI-4's launch rules do not apply to it: no `--grant` is needed on the command line, no
`foreign:` line is written, and no deploy refusal applies. Its grant `Foreign=D` is an ordinary
entry grant (CAP-4). It is given by the run's configuration, a test configuration's grant
string, or a recipe binding, like every other grant that is not `Foreign`. The grant is kept
because one rule for `Foreign[I]` treats like things alike, and an ambient contained call would be
the only call without a capability.

### FFI-15: Wasmtime, compilation and caching

The toolchain compiles contained modules for their selected target. The
artifact carries the target CPU baseline, canonical NaN behavior and the
admitted features and fuel pricing of FFI-11 and FFI-13. The embedded runtime
loads the image's own compiled artifact. It refuses an incompatible artifact,
and creates or writes no executable pages to load it. On Linux, a contained
Wasm trap stays within its instance and a fault outside Wasm follows the
runtime's ordinary action.

**Caching.** The part key is `H("hirsel.contained-object.v1", m ‖ t ‖ k ‖ i)`.
`m` is the module's 32-byte pin, `t` the target triple text, `k` the compiler
identity and `i` the toolchain image identity. A build uses its build user's
part cache or compiles the verified module locally. Code stores and remote
execution receive the pinned Wasm module bytes. A recipe build verifies those
bytes before compiling them. The runtime loads compiled code from its image
and does not load code bytes supplied directly by a package, store or peer.

### FFI-16: Contained code in addresses and recipes

A contained foreign function's code address is `H("hirsel.code-contained.v1", e ‖ s ‖ x ‖ m)`.
`e`, `s` and `x` are as in FFI-9, and `m` is the module's 32-byte pin. So a caller's address
and revision change when the module's bytes, its header or its prefix change. The address is
the same on every target, because one module serves every target. The domain distinguishes these addresses from FFI-9 addresses.

The release recipe's foreign leaf ([FFI-3](#ffi-3-archives-are-admitted-by-their-pin-before-linking),
[launch](launch.md#release-recipe-and-host-assembly)) carries a containment byte after its
symbol prefix. The byte is 0 for native, followed by the thread byte and the archive table,
and 1 for wasm, followed in place of the table by the module row: its 32-byte pin and its byte
length as a number. The reached functions follow. The foreign archives part lists that
pin as it lists an archive's. The bytes are an object of the code store, named by the pin, and
are transferred and collected like the recipe's other objects. [Launch](launch.md#release-recipe-and-host-assembly) owns the recipe encoding
and root. Host assembly compiles the pinned module for its target (FFI-15).

### Contained laws

The [contained module harness](../../crates/hirsel-core-driver/src/test_run_contained.rs)
and [Wasm fixture](../../core/programs/wasm_laws/) own these cases.
[Contained verification](../../core/programs/wasm_laws/VERIFICATION.md) lists their oracles.

## Settings

| Setting | Default | Owner |
|---|---|---|
| `foreign_symbol_prefix_max_bytes` | 32 bytes | FFI-2 |
| `foreign_target_max_bytes` | 64 bytes | FFI-2 |
| `native_call_stack_min` | 1 MiB | FFI-7 |
| `sqlite_leaf_max_bytes` | 200 bytes | SQLite directory API |
| `sqlite_error_text_max_bytes` | 256 bytes | SQLite adapter |
| `sqlite_shm_allocation_page_bytes` | 4096 bytes | SQLite WAL index |
| `contained_memory_guard` | 32 MiB | FFI-13 |
| `contained_idle_slot_max` | 1024 slots per cache | FFI-13 |
| `contained_fiber_stack_bytes` | 2 MiB | FFI-13 |
| `contained_fuel_per_step` | 16 fuel units per step | FFI-13 |
| `contained_granule_steps` | 1024 steps | FFI-13 |

## Deferred designs (not built)

Darwin qualification for contained Wasm includes target artifact identity, executable
mapping and Mach exception handling. Native callbacks and out-of-process foreign
workers are reserved in [R5](reserved.md). A system library that may be absent on a
supported host, with the archive told at run time whether it loaded, is not built: every
declared system library is linked and required (FFI-3). Loans of records wait on the
declared layout of [R4](reserved.md).
SQLite cancellation via `sqlite3_interrupt`, progress-handler budgets and a heap
limit are also deferred.
