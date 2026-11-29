# Million checkboxes

With a current Hirsel toolchain, generate the browser bindings once and start the
server from this directory:

```sh
cd core/programs/checkbox
hirsel sdk ts . --output web/sdk/board
hirsel run . -- --origin http://127.0.0.1:7700
```

Open `http://127.0.0.1:7700/`. Click a box, or move with the arrow keys and press
Space, to toggle it. Open another tab to watch the shared board change live.
The overview on the right shows all 1,000,000 boxes; click it, or type a
number into "Jump to checkbox", to go anywhere. The program serves `web/`
itself through its `Dir("web")` grant and keeps its store in `data/`; empty
`data/` for a fresh board. Regenerate `web/sdk/board` whenever `main.hirsel` changes
its exported surface.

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
in its sanitized `X-Forwarded-For` header. `--listen` takes any 127.0.0.1 port
the package's Net grant allows. Supply the browser page's origin with `--origin`.
Repeat the flag to allow more than one origin.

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
SDK output for that endpoint. `browser-laws.mjs box_click ORIGIN` clicks box #4
and `browser-laws.mjs browser_ticks ORIGIN` checks that a second page sees it, and `wire-laws.mjs SELECTOR ORIGIN GENERATED` runs the
socket laws against a fresh place. The query-count selector needs the scratch
server inserted by `qualify.py`.
