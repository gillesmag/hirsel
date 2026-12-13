# Contributing to Hirsel

Use the [CLI message style](docs/STYLE.md) when writing help or diagnostics.

Before 1.0, releases can change the language, CLI, wire and Store formats. Include the exact CLI version, host platform and smallest reproduction you can share when reporting a bug. For a pull request, explain the behavior you changed, update the affected docs or specs and report the focused checks you ran. Discuss a language or protocol change in an issue before implementing it. See [Building and running](docs/building.md) and [Reporting a vulnerability](SECURITY.md).

Prefer clear names and structure. Add a comment only when it explains a constraint, safety invariant or surprising choice the code cannot show. Omit narration, banners, dead code and change history. Keep internal task labels and research references out of source, commits and pull requests. Preserve legal notices, machine directives, test expectations and public API contracts.
