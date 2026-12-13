#!/usr/bin/env python3
"""Staged G-150-clean reference workspaces and mutations for G-160 App acceptance.

Provides typed consumer members, a real `Place` member (`services/sync`), real
`Program.grants`, and `tools/indexer_v2` (for `private_tool_change`) aligned with
`HIRSEL-APP-SPEC.md`. Re-exported by `app_acceptance_fixtures.py`.
"""

from __future__ import annotations

from pathlib import Path


NOTES_APP_HIRSEL = """\
pub fn compose() -> app.App {
    let editor = app.program("editor", "desktop")
    let importer = app.program("import", "tools/importer")
    let sync = app.place("sync", "services/sync")
    let api = http.site("sync.example", sync)

    app.new("notes", [
        app.entry(editor),
        app.entry(importer),
        app.default(editor),
        app.host(sync),
        http.publish(api),

        app.assets(editor, "themes", "art/themes"),
        app.bundle(editor, "index", "tools/indexer"),
        app.optional(editor, "NOTES_SYNC", api),
        app.require(importer, "NOTES_SYNC", api),
    ])
}
"""

RENDER_APP_HIRSEL = """\
pub fn compose() -> app.App {
    let render = app.program("render", "cli")
    app.new("render", [
        app.entry(render),
        app.assets(render, "fonts", "assets/fonts"),
    ])
}
"""

# Mutation descriptors mirroring the 14 model cases + discovery/type negative cases.
NOTES_MUTATIONS: dict[str, tuple[tuple[str, str], ...]] = {
    "no_default": (('        app.default(editor),\n', ''),),
    "wrong_package_same_name": (
        ('app.default(editor),', 'app.default(app.program("editor", "other")),'),
    ),
    "double_default": (
        ('app.default(editor),', 'app.default(editor),\n        app.default(importer),'),
    ),
    "duplicate_key": (
        ('app.entry(importer),', 'app.entry(importer),\n        app.entry(editor),'),
    ),
    "missing_publication": (('        http.publish(api),\n', ''),),
    "missing_provider": (('        app.host(sync),\n', ''),),
    "two_instances_same_package": (
        (
            'app.host(sync),',
            'app.host(sync),\n        app.host(app.place("secondary", "services/sync")),',
        ),
    ),
    "helper_extraction": (
        (
            'pub fn compose() -> app.App {',
            'fn sync_place() -> app.PlaceRef { app.place("sync", "services/sync") }\n'
            'pub fn compose() -> app.App {',
        ),
        ('let sync = app.place("sync", "services/sync")', 'let sync = sync_place()'),
    ),
    "reordered_grouped": (
        (
            '    app.new("notes", [\n'
            '        app.entry(editor),\n'
            '        app.entry(importer),\n'
            '        app.default(editor),\n'
            '        app.host(sync),\n'
            '        http.publish(api),\n'
            '\n'
            '        app.assets(editor, "themes", "art/themes"),\n'
            '        app.bundle(editor, "index", "tools/indexer"),\n'
            '        app.optional(editor, "NOTES_SYNC", api),\n'
            '        app.require(importer, "NOTES_SYNC", api),\n'
            '    ])',
            '    app.new("notes", [\n'
            '        app.require(importer, "NOTES_SYNC", api),\n'
            '        app.group([\n'
            '            app.optional(editor, "NOTES_SYNC", api),\n'
            '            app.bundle(editor, "index", "tools/indexer"),\n'
            '            app.assets(editor, "themes", "art/themes"),\n'
            '        ]),\n'
            '        http.publish(api),\n'
            '        app.host(sync),\n'
            '        app.default(editor),\n'
            '        app.entry(importer),\n'
            '        app.entry(editor),\n'
            '    ])',
        ),
    ),
    "private_tool_change": (('"tools/indexer"', '"tools/indexer_v2"'),),
    "type_wrong_role": (('app.host(sync),', 'app.host(editor),'),),
    "type_wrong_endpoint": (
        ('app.optional(editor, "NOTES_SYNC", api)', 'app.optional(editor, "NOTES_SYNC", sync)'),
    ),
    "type_heterogeneous_list": (('app.entry(editor),', 'editor,'),),
}


def render_notes_variant(variant: str) -> str:
    """Return the `notes` app.hirsel source with a named spec mutation applied."""
    if variant == "baseline":
        return NOTES_APP_HIRSEL
    if variant not in NOTES_MUTATIONS:
        raise KeyError(f"unknown notes variant: {variant}")
    text = NOTES_APP_HIRSEL
    for old, new in NOTES_MUTATIONS[variant]:
        if text.count(old) != 1:
            raise ValueError(f"mutation {variant!r} expected 1 occurrence of {old!r}")
        text = text.replace(old, new, 1)
    return text


_NOTES_EDITOR_HCFG = """\
pkg_v1.Package(
    name: "local/notes_editor",
    version: "0.1.0",
    min_hirsel: "0.6.0",
    charge: ChargeV1,
    sources: [("main.hirsel", "main")],
    dependencies: [],
    program: Some(Program(
        grants: Some([
            ReadOnlyDir("../art/themes"),
            Exec(policy: "profiles.hcfg", profiles: ["index"]),
            Env(["NOTES_SYNC"]),
            Stdout,
        ]),
    )),
)
"""

_NOTES_EDITOR_MAIN = """\
pub fn main(
    themes: Dir,
    _index: Exec,
    e: Env,
    out: Stdout,
) -> Result[(), Exit] waits {
    let _ = themes
    match env.get(e, "NOTES_SYNC") {
        Ok(Some(url)) => {
            result.unwrap(stdout.write(out, "editor:online:"))
            result.unwrap(stdout.write(out, url))
            result.unwrap(stdout.write(out, "\\n"))
        },
        _ => result.unwrap(stdout.write(out, "editor:offline\\n")),
    }
    Ok(())
}
"""

_NOTES_EDITOR_PROFILES = """\
exec_v1.Policy(
    profiles: [
        (
            "index",
            Profile(
                image: "../tools/indexer/main.hirsel",
                sha256: "0000000000000000000000000000000000000000000000000000000000000000",
                argv0: "notes-indexer",
                args: [[]],
                env: [],
                dirs: [],
            ),
        ),
    ],
)
"""

_NOTES_IMPORTER_HCFG = """\
pkg_v1.Package(
    name: "local/notes_importer",
    version: "0.1.0",
    min_hirsel: "0.6.0",
    charge: ChargeV1,
    sources: [("main.hirsel", "main")],
    dependencies: [],
    program: Some(Program(
        grants: Some([
            Env(["NOTES_SYNC"]),
            Stdout,
        ]),
    )),
)
"""

_NOTES_IMPORTER_MAIN = """\
pub fn main(a: Args, e: Env, out: Stdout) -> Result[(), Exit] waits {
    let target = match args.get(a, 0u64) {
        Some(path) => path,
        None => "",
    }
    match env.get(e, "NOTES_SYNC") {
        Ok(Some(url)) => {
            result.unwrap(stdout.write(out, "import:"))
            result.unwrap(stdout.write(out, target))
            result.unwrap(stdout.write(out, "->"))
            result.unwrap(stdout.write(out, url))
            result.unwrap(stdout.write(out, "\\n"))
            Ok(())
        },
        _ => Error(Exit(status: 2u8)),
    }
}
"""


def _notes_indexer_hcfg(pkg_name: str) -> str:
    return (
        f'pkg_v1.Package(\n'
        f'    name: "{pkg_name}",\n'
        f'    version: "0.1.0",\n'
        f'    min_hirsel: "0.6.0",\n'
        f'    charge: ChargeV1,\n'
        f'    sources: [("main.hirsel", "main")],\n'
        f'    dependencies: [],\n'
        f'    program: Some(Program(\n'
        f'        grants: Some([Stdout]),\n'
        f'    )),\n'
        f')\n'
    )


def _notes_indexer_main(tag: str) -> str:
    return (
        'pub fn main(a: Args, out: Stdout) -> Result[(), Exit] waits {\n'
        '    let target = match args.get(a, 0u64) {\n'
        '        Some(item) => item,\n'
        '        None => "all",\n'
        '    }\n'
        f'    result.unwrap(stdout.write(out, "{tag}:"))\n'
        '    result.unwrap(stdout.write(out, target))\n'
        '    result.unwrap(stdout.write(out, "\\n"))\n'
        '    Ok(())\n'
        '}\n'
    )


_NOTES_SYNC_HCFG = """\
pkg_v1.Package(
    name: "local/notes_sync",
    version: "0.1.0",
    min_hirsel: "0.6.0",
    charge: ChargeV1,
    sources: [("main.hirsel", "main")],
    dependencies: [
        ("std", Toolchain(package: "std", major: 1, authority: [])),
        ("store", Toolchain(package: "store", major: 1, authority: [])),
        ("runner", Toolchain(package: "runner", major: 1, authority: [])),
    ],
    build: Some(Build(root_limit: Some(1610612736))),
    place: Some(Place(n_place: Some(16777216))),
    program: Some(Program(
        exports: Some([("replay", Export(role: Replay, function: "replay"))]),
        grants: Some([
            Dir("."),
            Clock,
            Random,
            Telemetry,
            Tasks,
            Process,
            Stderr,
            Net(Listen(cidr: "127.0.0.1/32", first_port: 0, last_port: 65535)),
        ]),
    )),
)
"""

_NOTES_SYNC_MAIN = """\
const PLACE_BYTES: u64 = 16777216u64

type Note: codec + send {
    body: String,
}

type Tables: shareable + send {
    notes: store.Table[u32, Note],
}

fn schema(mut declaration: store.Declare) -> Result[Tables, store.Error] {
    let table: store.TableDecl[u32, Note] = store.declare_table(mut declaration, "notes")?
    Ok(Tables(notes: store.finish(mut declaration, take table)?))
}

fn note_table(tables: Tables) -> store.Table[u32, Note] {
    clone(tables.notes)
}

fn notes(tx: store.Tx, tables: Tables, take _input: ()) -> Result[runner.Answer[()], Capacity] {
    runner.table_answer("notes", tables.notes, Unbounded, Unbounded)
}

fn register(mut entries: runner.Registry[(), Tables]) -> Result[(), runner.RegisterError] {
    let slots = runner.table_slot("notes", code.describe(note_table))?
    runner.query(mut entries, code.describe(notes), take slots, 1048576u64, runner.DEFAULT_STEPS)
}

pub fn replay() -> runner.ReplayEntry[(), Tables] {
    runner.replay_entry(code.describe(register), code.describe(schema), PLACE_BYTES)
}

fn configuration(
    directory: Dir,
    net: Net,
    clock: Clock,
    random: Random,
    tasks: Tasks,
    args: Args,
    trace_sink: Telemetry,
) -> Result[runner.PlaceSetup[(), Tables, ()], runner.MainError] {
    let selected = runner.launch_selection(args) ?=> Usage
    let session = runner.wire_defaults(65536u64, std.http_origin.native_origin())
    Ok(runner.PlaceSetup(
        startup: None,
        backing: runner.group_store_target(directory),
        sizes: store.default_settings(),
        selection: take selected,
        place: code.describe(register),
        n_place: PLACE_BYTES,
        schema: code.describe(schema),
        session: take session,
        max_sessions: 8u64,
        proxies: list.new(),
        publisher_bytes: Some(8388608u64),
        listen: Network(Addr(ip: V4(127, 0, 0, 1), port: 0u16)),
        net: net,
        tasks: tasks,
        clock: clock,
        random: random,
        telemetry: trace_sink,
        stop: runner.Stop(lag_ms: 0u64, grace_ms: 1000u64),
        trigger_entries: runner.triggers.empty_entries(),
        idle: None,
        http: None,
        members: None,
    ))
}

fn serve(
    directory: Dir,
    net: Net,
    clock: Clock,
    random: Random,
    tasks: Tasks,
    args: Args,
    process: Process,
    errors: Stderr,
    trace_sink: Telemetry,
) -> Result[(), Exit] waits {
    runner.serve_main(
        process,
        errors,
        tasks,
        scoped fn(take stop: Receiver[()]) -> Result[runner.Ended, runner.MainError] waits {
            let setup = configuration(directory, net, clock, random, tasks, args, trace_sink)?
            let config = runner.place_config(take setup, None, None, None) ?=> Start
            Ok(
                runner.serve_installed(
                    args,
                    take config,
                    take stop,
                    result.unwrap(runner.status_root()),
                    errors,
                )
                    ?=> Start,
            )
        },
    )
}

pub fn main(
    directory: Dir,
    net: Net,
    clock: Clock,
    random: Random,
    tasks: Tasks,
    args: Args,
    process: Process,
    errors: Stderr,
    trace_sink: Telemetry,
) -> Result[(), Exit] waits {
    let Some(_) = runner.launch_factory(
        clock,
        code.describe(register),
        code.describe(schema),
        code.describe(serve),
    )? else {
        return Ok(())
    }
    runner.store_place(
        process,
        errors,
        tasks,
        scoped fn() -> Result[runner.PlaceSetup[(), Tables, ()], runner.MainError] {
            configuration(directory, net, clock, random, tasks, args, trace_sink)
        },
    )
}
"""

_RENDER_CLI_HCFG = """\
pkg_v1.Package(
    name: "local/render_cli",
    version: "0.1.0",
    min_hirsel: "0.6.0",
    charge: ChargeV1,
    sources: [("main.hirsel", "main")],
    dependencies: [],
    program: Some(Program(
        grants: Some([
            ReadOnlyDir("../assets/fonts"),
            Stdout,
        ]),
    )),
)
"""

_RENDER_CLI_MAIN = """\
pub fn main(fonts: Dir, out: Stdout) -> Result[(), Exit] waits {
    let _ = fonts
    result.unwrap(stdout.write(out, "render:ok\\n"))
    Ok(())
}
"""


def stage_notes_workspace(root: Path, *, variant: str = "baseline") -> Path:
    """Create a G-150-clean `notes` workspace layout with typed consumers, Place, and grants.

    Stages `desktop` (Dir + Exec + Env + Stdout), `tools/importer` (Args + Env + Stdout),
    `tools/indexer` and `tools/indexer_v2` (helper CLIs for `private_tool_change`), and
    `services/sync` (real Place member with Store/Runner grants and Replay export).
    """
    root = Path(root)
    root.mkdir(parents=True, exist_ok=True)
    (root / "app.hirsel").write_text(render_notes_variant(variant), encoding="utf-8")
    (root / "hirsel.hcfg").write_text(
        'pkg_v1.Workspace(members: ["desktop", "tools/importer", "tools/indexer", '
        '"tools/indexer_v2", "services/sync"])\n',
        encoding="utf-8",
    )
    members: tuple[tuple[str, str, str, dict[str, str]], ...] = (
        ("desktop", _NOTES_EDITOR_HCFG, _NOTES_EDITOR_MAIN, {"profiles.hcfg": _NOTES_EDITOR_PROFILES}),
        ("tools/importer", _NOTES_IMPORTER_HCFG, _NOTES_IMPORTER_MAIN, {}),
        (
            "tools/indexer",
            _notes_indexer_hcfg("local/notes_indexer"),
            _notes_indexer_main("indexer-v1"),
            {},
        ),
        (
            "tools/indexer_v2",
            _notes_indexer_hcfg("local/notes_indexer_v2"),
            _notes_indexer_main("indexer-v2"),
            {},
        ),
        ("services/sync", _NOTES_SYNC_HCFG, _NOTES_SYNC_MAIN, {}),
    )
    for rel, hcfg, main_src, extras in members:
        pkg_dir = root / rel
        pkg_dir.mkdir(parents=True, exist_ok=True)
        (pkg_dir / "hirsel.hcfg").write_text(hcfg, encoding="utf-8")
        (pkg_dir / "main.hirsel").write_text(main_src, encoding="utf-8")
        for extra_name, extra_body in extras.items():
            (pkg_dir / extra_name).write_text(extra_body, encoding="utf-8")
    themes = root / "art/themes"
    themes.mkdir(parents=True, exist_ok=True)
    (themes / "default.json").write_text('{"name":"neutral"}\n', encoding="utf-8")
    return root


def stage_render_workspace(root: Path) -> Path:
    """Create a G-150-clean local-only `render` workspace (ReadOnlyDir + Stdout, no Net)."""
    root = Path(root)
    root.mkdir(parents=True, exist_ok=True)
    (root / "app.hirsel").write_text(RENDER_APP_HIRSEL, encoding="utf-8")
    (root / "hirsel.hcfg").write_text('pkg_v1.Workspace(members: ["cli"])\n', encoding="utf-8")
    cli_dir = root / "cli"
    cli_dir.mkdir(parents=True, exist_ok=True)
    (cli_dir / "hirsel.hcfg").write_text(_RENDER_CLI_HCFG, encoding="utf-8")
    (cli_dir / "main.hirsel").write_text(_RENDER_CLI_MAIN, encoding="utf-8")
    fonts = root / "assets/fonts"
    fonts.mkdir(parents=True, exist_ok=True)
    (fonts / "mono.txt").write_text("synthetic-font-metrics\n", encoding="utf-8")
    return root
