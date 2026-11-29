# Million checkboxes

From the repository root, with a current Hirsel toolchain and Node.js 22 or later on
`PATH`, start the server and open the board with:

```sh
python3 core/programs/checkbox/run.py --hirsel "$(command -v hirsel)" --work "$HOME/.local/share/hirsel-checkbox" --open
```

The page opens at `http://127.0.0.1:7700/`. Click any pixel to toggle it. Open
another tab to see the shared board. The store persists under `--work/data`.
Use a new work directory for an empty board. The launcher builds the server,
generates the bindings with `hirsel sdk ts`, and bundles the shared browser
client under `--work/web`. The browser loads the HTML and ES modules directly.
Pass `--web DIR` to serve an existing copy of those files.

The `main.toggle` argument is `hirsel.ai/checkbox_rules@1/rules/Bit`. Its wire
value is still a u32. The Place decodes it through the same constructor used
by `rules.validate_bit` in the local compute SDK. Describe advertises the
shared type's codec identity, so regenerate the Place bindings against the
revised executable. The Place also exposes `main.parse_decimal`, which delegates
to the same unsigned decimal parser as the local compute SDK.

Build the validator module and its TypeScript bindings with the installed
toolchain:

```sh
hirsel build core/programs/checkbox_rules --target wasm32-unknown-unknown \
  --entry hirsel.ai/checkbox_rules@1/rules/validate_bit -o ./dist/rules.wasm
hirsel sdk ts core/programs/checkbox_rules --target wasm32-unknown-unknown \
  --entry hirsel.ai/checkbox_rules@1/rules/validate_bit --output ./dist/rules
```

Use `load` from `dist/rules/index.js` with `dist/rules/compute.wasm`. The
binding exposes `call.rules.validate_bit({index}, {bytes, steps})`, where both
budgets are unsigned bigints. The decimal parser is
`hirsel.ai/wasm_numbers@1/numbers/parse_decimal` in `core/programs/wasm_numbers`.

The runner limits are on by default. Application flags follow `--`, for
example `-- --ingress 127.0.0.1/32` for a local proxy that supplies the source IP
in its sanitized `X-Forwarded-For` header. Use the launcher's `--listen` to
change the IPv4 address or port and its matching Net grant.

## Acceptance

With Chromium installed for `playwright-cli`, run one law against a fresh place:

```sh
python3 -B core/programs/checkbox/qualify.py --hirsel "$(command -v hirsel)" converge
```

`qualify.py --help` lists the selectors and the convergence parameters. The
default `converge` uses 64 Node SDK clients, 1,000 toggles each at a target pace
of 10/s, and one browser. It gives each client one disconnect and checks all
images and a fresh subscription against the returned-call XOR fold.

For an already-running endpoint, invoke `converge.mjs ORIGIN GENERATED
[CLIENTS] [TOGGLES] [PACE] [SEED]` with Node, where `GENERATED` contains the
SDK output for that endpoint. `browser-laws.mjs browser_ticks ORIGIN` checks
two browser pages, and `wire-laws.mjs SELECTOR ORIGIN GENERATED` runs the
socket laws against a fresh place. The query-count selector needs the scratch
server inserted by `qualify.py`.
