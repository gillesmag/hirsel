"""Core runtime archive, PIC staticlib, exec helper, and Darwin archive law rules."""

load("@root//tools/toolchain-dist:product.bzl", "BUCK_HOST", "EMBED_RUNTIME_TARGETS", "EXEC_HELPER_TARGETS", "RUNTIME_TARGETS")
load(":platforms.bzl", "budget_constraint", "test_budget_name", "test_executor", "test_request")
load("@toolchains//:apple.bzl", "APPLE_TARGETS")
load("@prelude//linking:link_info.bzl", "ArchiveLinkable", "LinkStrategy", "MergedLinkInfo", "ObjectsLinkable")
load("@prelude//rust:link_info.bzl", "RustLinkInfo", "dfs_dedupe_by_label")

def runtime_target_key(triple):
    """A runtime target's name in aliases and sub-targets.

    Linux targets keep their architecture, so `[x86_64]` and `[aarch64]` mean
    Linux; any other target is named by its whole triple.
    """
    if triple.endswith("-unknown-linux-gnu"):
        return triple.split("-")[0]
    return triple

def _pic_staticlib_archive(library):
    # The prelude's staticlib subtarget requests a non-PIC archive. Its native
    # static_pic link provider already names the bundled PIC staticlib, with
    # the same profile, assertions, panic policy and dependency feature graph.
    infos = library[MergedLinkInfo]._infos[LinkStrategy("static_pic")]
    for info in infos.traverse():
        for linkable in info.default.linkables:
            if isinstance(linkable, ArchiveLinkable):
                return linkable.archive.artifact
    fail("Rust native static_pic provider has no bundled archive")

def runtime_without_debug(ctx, library, path, role):
    """`role` is `runtime_parts.py`'s: "program" for an archive the program link
    kit links into Hirsel images, "host" for a standalone host tool's main."""
    stripped = ctx.actions.declare_output(path)
    command = cmd_args(
        "python3", ctx.attrs._parts, "--llvm", ctx.attrs._llvm[DefaultInfo].default_outputs[0],
        "--archive", _pic_staticlib_archive(library), "--stripped", stripped.as_output(),
        "--role", role,
    )
    # Buck separates native link dependencies from rustc's bundled staticlib.
    # Include their PIC objects so this archive links outside Buck, as Cargo's
    # staticlib does.
    archives = {}
    objects = {}
    thin = {}
    for native in dfs_dedupe_by_label(library[RustLinkInfo].native_link_deps):
        infos = native._infos.get(LinkStrategy("static_pic"))
        if infos == None:
            continue
        for info in infos.traverse():
            for linkable in info.default.linkables:
                if isinstance(linkable, ArchiveLinkable):
                    archives[linkable.archive.artifact] = None
                    for obj in linkable.archive.external_objects:
                        thin[obj] = None
                elif isinstance(linkable, ObjectsLinkable):
                    for obj in linkable.objects or []:
                        objects[obj] = None
                else:
                    fail("runtime staticlib has an unbundled native dependency: {}".format(linkable))
    for archive in archives:
        command.add("--native-archive", archive)
    for obj in objects:
        command.add("--native-object", obj)
    command.add(cmd_args(hidden = list(thin)))
    ctx.actions.run(command, category = "core_runtime_parts", identifier = path.replace("/", "-"))
    return stripped

def _pic_staticlib_impl(ctx):
    archive = runtime_without_debug(ctx, ctx.attrs.library, "libhirsel_core_rt.a", "program")
    return [DefaultInfo(default_output = archive)]

_pic_staticlib = rule(
    impl = _pic_staticlib_impl,
    attrs = {
        "library": attrs.dep(providers = [MergedLinkInfo, RustLinkInfo]),
        "_parts": attrs.source(default = "//tools/buck2:runtime_parts.py"),
        "_llvm": attrs.dep(default = "toolchains//:clang"),
    },
)

def hirsel_pic_staticlib(name, library):
    configured = name + "-panic-abort"
    native.configured_alias(
        name = configured,
        actual = library,
        platform = "root//tools/buck2:checked-panic-abort",
    )
    _pic_staticlib(name = name, library = ":" + configured, visibility = ["PUBLIC"])

def hirsel_core_runtime_archives(name, library, archive_name, role, shipped = True, embed = False, host_bundle = False, darwin_program = None):
    """The Core runtime, in its own archive namespace on every runtime target.

    `role` is "program" for a runtime the program link kit links into Hirsel
    images, which may carry no Mach-O initializers, or "host" for the main of a
    standalone host tool, which a host linker links and whose initializers run.

    Use the library's Cargo-resolved dependencies. A test fixture's archives
    (`shipped = False`) link only into tests, so the Darwin import law, which
    holds what a shipped program may import, does not cover them; the Darwin
    sync ban covers every archive.

    A host archive names `darwin_program`, the separately compiled program
    side linked with the runtime. Only the host link uses the Mac SDK. The
    sync ban covers both link inputs.
    """
    if (role == "host") != (darwin_program != None):
        fail("a host runtime archive, and only one, names its darwin_program: " + name)
    platforms = EMBED_RUNTIME_TARGETS if embed else RUNTIME_TARGETS
    archives = {}
    for triple, platform in platforms.items():
        configured = name + "-" + runtime_target_key(triple)
        native.configured_alias(name = configured, actual = library, platform = platform)
        archives[triple] = ":" + configured
    _core_runtime_archives(name = name, archives = archives, archive_name = archive_name, role = role,
                           visibility = ["PUBLIC"])
    if host_bundle:
        # Selecting a subtarget of the full archive set still configures every runtime.
        _core_runtime_archives(name = name + "-host", archives = {BUCK_HOST: archives[BUCK_HOST]},
                               archive_name = archive_name, role = role)
        _core_runtime_archives(name = name + "-linux", archives = {
            triple: archive for triple, archive in archives.items() if triple.endswith("-unknown-linux-gnu")
        }, archive_name = archive_name, role = role)

    darwin = [triple for triple in platforms if triple.endswith("-apple-darwin")]
    if darwin:
        darwin_archives = [":" + name + "[" + runtime_target_key(triple) + "]" for triple in darwin]
        _darwin_sync_ban(
            name = name + "-darwin-sync-ban", archives = darwin_archives + ([darwin_program] if darwin_program else []),
            request = [str(value) for value in test_request("darwin-sync-ban")],
            exec_compatible_with = [budget_constraint(test_budget_name("darwin-sync-ban"))],
        )
        if shipped:
            _darwin_import_law(
                name = name + "-darwin-import-law", archives = [darwin_program] if darwin_program else darwin_archives,
                request = [str(value) for value in test_request("darwin-import-law")],
                exec_compatible_with = [budget_constraint(test_budget_name("darwin-import-law"))],
            )

def _darwin_law(ctx, kit, args = []):
    # A law over the Darwin archives: `<law> KIT LLVM ARCHIVE...`.
    command = cmd_args(
        "python3", ctx.attrs._law, kit, ctx.attrs._llvm[DefaultInfo].default_outputs[0],
        args,
        [archive[DefaultInfo].default_outputs[0] for archive in ctx.attrs.archives],
    )
    return [DefaultInfo(), ExternalRunnerTestInfo(
        type = "custom", command = [command], labels = ["gate"],
        run_from_project_root = True, use_project_relative_paths = True,
        supports_test_execution_caching = True,
        default_executor = test_executor(int(ctx.attrs.request[0]), int(ctx.attrs.request[1]), ctx.attrs.request[2]),
    )]

# The Darwin durability ban (STORE-SPEC §3.3c): no member of a Darwin runtime
# archive references fsync or fdatasync. It runs on Linux over the archive
# itself, so it holds for members no Linux test links.
_darwin_sync_ban = rule(
    impl = lambda ctx: _darwin_law(ctx, ctx.attrs._kit),
    attrs = {
        "archives": attrs.list(attrs.dep()),
        "request": attrs.list(attrs.string()),
        "_law": attrs.source(default = "//tools/buck2/native-toolchain:darwin_sync_ban.py"),
        # The law reads its banned names from the link kit's script.
        "_kit": attrs.source(default = "//tools/buck2/native-toolchain:link_kit.py"),
        "_llvm": attrs.dep(default = "//tools/buck2/native-toolchain:llvm"),
    },
)

# The Darwin import law (macOS S7): each Darwin runtime archive, linked from its
# `_hirsel*` roots with -dead_strip against the link kit's stubs, imports only
# names on Hirsel's Darwin allowlists. It runs on Linux with the kit's Mach-O
# ld.lld, so a Darwin import is checked before any Mac links one.
_darwin_import_law = rule(
    impl = lambda ctx: _darwin_law(ctx, ctx.attrs._kit[DefaultInfo].default_outputs[0], [APPLE_TARGETS["macos"]["triple"]]),
    attrs = {
        "archives": attrs.list(attrs.dep()),
        "request": attrs.list(attrs.string()),
        "_law": attrs.source(default = "//tools/buck2/native-toolchain:darwin_import_law.py"),
        "_kit": attrs.dep(default = "//tools/buck2/native-toolchain:kit"),
        "_llvm": attrs.dep(default = "//tools/buck2/native-toolchain:llvm"),
    },
)

def _core_runtime_archives_impl(ctx):
    entries = {}
    views = {}
    for triple, dep in ctx.attrs.archives.items():
        archive = runtime_without_debug(ctx, dep, triple + "/" + ctx.attrs.archive_name, ctx.attrs.role)
        entries[triple + "/" + ctx.attrs.archive_name] = archive
        views[runtime_target_key(triple)] = [DefaultInfo(default_output = archive)]
    return [DefaultInfo(default_output = ctx.actions.symlinked_dir(ctx.label.name, entries), sub_targets = views)]

_core_runtime_archives = rule(
    impl = _core_runtime_archives_impl,
    attrs = {
        "archives": attrs.dict(attrs.string(), attrs.dep()),
        "archive_name": attrs.string(),
        "role": attrs.enum(["program", "host"]),
        "_parts": attrs.source(default = "//tools/buck2:runtime_parts.py"),
        "_llvm": attrs.dep(default = "toolchains//:clang"),
    },
)

def _exec_helpers_impl(ctx):
    outputs = {}
    views = {}
    kit = ctx.attrs._kit[DefaultInfo].default_outputs[0]
    for triple, dep in ctx.attrs.archives.items():
        # The Exec helper is a target runtime program: the link kit links it.
        archive = runtime_without_debug(ctx, dep, triple + "/main.a", "program")
        name = triple + "/hirsel-exec-helper"
        binary = ctx.actions.declare_output(name)
        ctx.actions.run(
            cmd_args("python3", ctx.attrs._link, kit, triple, archive, binary.as_output()),
            category = "exec_helper_link",
            identifier = triple,
        )
        outputs[name] = binary
        views[triple] = [DefaultInfo(default_output = binary)]
    return [DefaultInfo(default_output = ctx.actions.symlinked_dir(ctx.label.name, outputs), sub_targets = views)]

_exec_helpers = rule(
    impl = _exec_helpers_impl,
    attrs = {
        "archives": attrs.dict(attrs.string(), attrs.dep(providers = [MergedLinkInfo, RustLinkInfo])),
        "_kit": attrs.dep(default = "root//tools/buck2/native-toolchain:kit"),
        "_link": attrs.source(default = "root//tools/toolchain-dist:link_exec_helper.py"),
        "_parts": attrs.source(default = "//tools/buck2:runtime_parts.py"),
        "_llvm": attrs.dep(default = "toolchains//:clang"),
    },
)

def hirsel_exec_helpers(archive):
    archives = {}
    for triple, platform in EXEC_HELPER_TARGETS.items():
        name = "hirsel-exec-helper-" + runtime_target_key(triple)
        native.configured_alias(name = name, actual = ":" + archive, platform = platform)
        archives[triple] = ":" + name
    _exec_helpers(name = "hirsel-exec-helpers", archives = archives, visibility = ["PUBLIC"])
    _exec_helpers(name = "hirsel-exec-helpers-host", archives = {BUCK_HOST: archives[BUCK_HOST]})
    _exec_helpers(name = "hirsel-exec-helpers-linux", archives = {
        triple: archive for triple, archive in archives.items() if triple.endswith("-unknown-linux-gnu")
    })
