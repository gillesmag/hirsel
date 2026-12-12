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
    set -- "$@" wake-phases "$$"
fi
exec "${0%/*}/platform_main" "$@"
```

Join `hirsel-wake-phase` lines by `group` and `gen` and sort by `ts_ns`.
`lookup_start` and `lookup_reply` time the accepted Hub attempt by its issuing and
receiving turns. A shared catalog fence has the same timestamps on every Start or
Store acceptance it covers. `launcher_front_attached` marks attachment to ingress.
