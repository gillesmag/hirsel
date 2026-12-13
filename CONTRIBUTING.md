# Contributing to Hirsel

Use the [CLI message style](docs/STYLE.md) when writing help or diagnostics.

Before 1.0, releases can change the language, CLI, wire and Store formats. Include the exact CLI version, host platform and smallest reproduction you can share when reporting a bug. For a pull request, explain the behavior you changed, update the affected docs or specs and report the focused checks you ran. Discuss a language or protocol change in an issue before implementing it. See [Building and running](docs/building.md) and [Reporting a vulnerability](SECURITY.md).

Comments should be rare. Write one only for a constraint or insight the code cannot show, such as a platform, protocol or dependency behavior, a safety invariant, or why an obvious alternative is wrong, and prefer a clearer name, type or structure to a comment that explains code. Leave narration, change history, commented-out code, banners, task or ticket labels, names of people or tools and the origin of an idea out of the source; the commit message or pull request carries them. Keep machine-read comments such as test expectations, lint and format directives and `SAFETY:` notes, license and attribution notices, and doc comments that define a public contract, including their references to spec rules. Where a test expectation names a line number, update it when the lines above it move.
