# Platform

Platform runs the host that admits, starts and replaces Places. The launcher supplies the directories and grants for each release, and the front routes requests once the release is active.

Start with [Deploy a Place](../../../docs/DEPLOY.md). See the [launch specification](../../../docs/spec/launch.md) for host and launcher responsibilities and the [Fleet specification](../../../docs/spec/fleet.md) for placement across hosts.

## Cold wake diagnostics

The catalog runs with a cleared environment. To trace it alongside the launcher and
packed children, set `HIRSEL_WAKE_PHASES=stderr` on the launcher, capture its stderr,
and supply `--platform-host` with an executable like this beside the diagnostic
build of `platform_main`. The same executable starts ingress with its original
arguments. The catalog receives its PID through the final argument before `exec`.

```sh
#!/bin/sh
if [ "$1" = ctl ]; then
    export HIRSEL_UDP_MEASURE_CLOCK=1
    set -- "$@" wake-phases "$$"
fi
exec "${0%/*}/platform_main" "$@"
```

The standalone clock diagnostic prints `UDP_CLOCK_EPOCH <ns>` at startup.
Add that epoch to **only** the catalog's `mode=platform` timestamps before
comparing them with launcher or packed timestamps. Use the epoch of each
catalog process separately. Without it, compare durations within one clock.

Join `hirsel-wake-phase` by group and generation. The launcher's sought key
and Hub request and answer use generation zero until the catalog authorizes a
start. Match them by key and attempt interval. The catalog reports the accepted
attempt's `lookup_start` and `lookup_reply` even after a retry. `catalog_filled`
ends the child fill. Start and Store acceptance each have their own fence,
post-eviction and timer-settlement marks. A shared fence has the same timestamps
on every child it covers.

For a hosted Place, grant Telemetry and pass its sink to
`runner.serve_hosted_with_telemetry` to see Store open, replay counters, head
preparation, open report, Front registration and first dispatch. The first
sync marks bracket the execution's first file or directory sync. This interval
can be inside Store open. The launcher's `launcher_front_attached` marks the
transfer to ingress. `ingress_attach_confirmed` marks the return notice.
Runner registration can overlap that transfer.
