"""The deploy golden path's two-root Stack manifest."""

SECRET_NAME = "golden_api_key"


def render_stack_manifest(hub_recipe, hub_version, sidecar_recipe, sidecar_version, item_recipe, item_version, session_recipe, *, allow_fork=False, item_origin=None):
    front_names = ["hub.golden.test"]
    origin_field = ""
    if item_origin is not None:
        front_names.append(item_origin)
        origin_field = f'\n                        origin: Some(Suffix("{item_origin}")),'
    front_names = ", ".join(f'"{name}"' for name in front_names)
    return f"""pkg_v1.Stack(
    members: [
        ("hub", StackMember(
            role: Root,
            recipe: Some("{hub_recipe}"),
            secrets: Some([("api_key", "{SECRET_NAME}")]),
            tenant: Some("golden"),
            trusted: Some(true),
            package: Package(
                name: "local/golden_hub",
                version: "{hub_version}",
                min_hirsel: "0.6.0",
                charge: ChargeV1,
                sources: [("main.hirsel", "main")],
                dependencies: [
                    ("std", Toolchain(package: "std", major: 1, authority: [])),
                    ("store", Toolchain(package: "store", major: 1, authority: [])),
                    ("runner", Toolchain(package: "runner", major: 1, authority: [])),
                ],
                program: Some(Program(grants: Some([
                    Dir("."),
                    Clock,
                    Random,
                    Tasks,
                    Stdin,
                    Stderr,
                    Secret(parameter: "api_key", source: Sealed("{SECRET_NAME}"), policy: "mac"),
                ]))),
                deploy: Some(Deploy(
                    serve: Some([Http([{front_names}])]),
                    memory_bytes: Some(536870912),
                    places: [Class(
                        param: "items",
                        code: Pinned("item_worker"),
                        fork: Some({str(allow_fork).lower()}),
                        children: 4,
                        memory_bytes: Some(268435456),{origin_field}
                        retire: Keep,
                    ), Class(
                        param: "process_items", code: Pinned("item_worker"), children: 4,
                        memory_bytes: Some(268435456), retire: Keep, room: Some(Process),
                    ), Class(
                        param: "sessions", code: Pinned("session_worker"), children: 4,
                        memory_bytes: Some(268435456), retire: Keep,
                    )],
                    spread: Some(Regions(["local-eu"])),
                    tenant: Some("golden"),
                    trusted: Some(true),
                )),
            ),
        )),
        ("sidecar", StackMember(
            role: Root,
            recipe: Some("{sidecar_recipe}"),
            tenant: Some("golden"),
            trusted: Some(true),
            package: Package(
                name: "local/golden_sidecar",
                version: "{sidecar_version}",
                min_hirsel: "0.6.0",
                charge: ChargeV1,
                sources: [("main.hirsel", "main")],
                dependencies: [
                    ("std", Toolchain(package: "std", major: 1, authority: [])),
                    ("store", Toolchain(package: "store", major: 1, authority: [])),
                    ("runner", Toolchain(package: "runner", major: 1, authority: [])),
                ],
                program: Some(Program(grants: Some([
                    Dir("."),
                    Clock,
                    Random,
                    Tasks,
                ]))),
                deploy: Some(Deploy(
                    serve: Some([Http(["sidecar.golden.test"])]),
                    memory_bytes: Some(268435456),
                    places: [],
                    spread: Some(Regions(["local-eu"])),
                    tenant: Some("golden"),
                    trusted: Some(true),
                )),
            ),
        )),
        ("session_worker", StackMember(
            role: Template,
            recipe: Some("{session_recipe}"),
            package: Package(
                name: "local/golden_sidecar",
                version: "1.0.0",
                min_hirsel: "0.6.0",
                charge: ChargeV1,
                sources: [("main.hirsel", "main")],
                dependencies: [
                    ("std", Toolchain(package: "std", major: 1, authority: [])),
                    ("store", Toolchain(package: "store", major: 1, authority: [])),
                    ("runner", Toolchain(package: "runner", major: 1, authority: [])),
                ],
                program: Some(Program(grants: Some([
                    Dir("."),
                    Clock,
                    Random,
                    Tasks,
                ]))),
                deploy: Some(Deploy(
                    places: [],
                )),
            ),
        )),
        ("item_worker", StackMember(
            role: Template,
            recipe: Some("{item_recipe}"),
            package: Package(
                name: "local/golden_item",
                version: "{item_version}",
                min_hirsel: "0.6.0",
                charge: ChargeV1,
                sources: [("main.hirsel", "main")],
                dependencies: [
                    ("std", Toolchain(package: "std", major: 1, authority: [])),
                    ("store", Toolchain(package: "store", major: 1, authority: [])),
                    ("runner", Toolchain(package: "runner", major: 1, authority: [])),
                ],
                program: Some(Program(grants: Some([
                    Dir("."),
                    Clock,
                    Random,
                    Tasks,
                    Hub(parameter: "vendor", entry: "attest"),
                    Places(parameter: "sessions", class: "sessions"),
                ]))),
                deploy: Some(Deploy(
                    places: [],
                )),
            ),
        )),
    ],
)
"""
