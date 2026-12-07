# Hirsel project

Hirsel is a new language—do not guess Rust, Zig, or Go syntax.

## Before editing

- Run `hirsel explain primer` for the full language primer matching this installed binary (trust it over web docs).
- Never guess library names or signatures; query them with:
  - `hirsel inspect --std --module <name> --interface` (or `--filter <text>`)
  - `hirsel inspect --core --interface`

## Edit and verify loop

1. Check with `hirsel check --json` (top-level `diagnostics` has rule IDs, spans, secondary sites, and `fixes`; `error` summarizes refusals); `hirsel fix` applies `safe` fixes and rechecks.
2. Read the exact rule with `hirsel explain <RULE>` (or `hirsel explain --list`); fix to the rule, not the message wording.
3. Format with `hirsel fmt .`, test with `hirsel test`, and run with `hirsel run` (pass `--grant KIND` / `--dir PATH` for capabilities).

## Key language rules

- No imports, methods, traits, or turbofish: call modules by path (`list.push(mut xs, 1)`).
- Repeat `mut` and `take` modes at call sites; unmarked parameters are views.
- Annotate `let` bindings of literals or generic calls (`let n: u64 = 0`); never shadow names.
- Pass capabilities (`Stdout`, `Clock`, `Dir`, `Net`) as parameters; mark functions `waits` iff they call something that waits.
