# Front

`hirsel.ai/front` is the HTTP Front: one compiled service that owns its public
origin listener, its private readiness listener and a private reload listener
for the life of the process. It serves a policy compiled from a `front_v1.Config`
HCFG bundle, and replaces that policy without restarting or rebinding.

## Commands

- `hirsel-front --check-config FILE` compiles `FILE` from the config directory and
  binds it as `--serve` binds its baseline, under the image's own grants, without
  listening. It prints the plan summary, starting with `sha256=<bundle digest>`;
  a refusal is printed as `Front: <reason>`, the reason a reload would give.
- `hirsel-front --serve` serves the epoch last committed in the state directory
  and accepts reloads until SIGTERM. With no commit yet, it starts from
  `baseline.hcfg` in the config directory and commits it as epoch 1.
  A deploy that changes the baseline's listeners, sources, intake ceilings, table
  names or rate namespace, or removes a file, the asset root or an upstream the
  committed bundle reads, makes that commit stale: the start serves
  `baseline.hcfg` instead and commits it as the next epoch, with nothing to roll
  back to. A committed epoch that is not stale and still fails to build, or a
  `committed.front` this version cannot read, stops the start with exit 65; the
  operator removes `committed.front` to start again from `baseline.hcfg`.

## Build

Build the direct entry with the grants it seals. `reload_wake` must be a Stdin
grant, and `Net` must include `UnixListen control reload.sock`:

```sh
hirsel build deploy/front --locked --entry hirsel.ai/front@1/main/main \
  --output /opt/front/hirsel-front \
  --grant Clock --grant Tasks --grant Process --grant Stdin --grant Stdout --grant Stderr \
  --grant ReadOnlyDir=/etc/front/config --grant ReadOnlyDir=/srv/front/assets \
  --grant 'Net=UnixRoot tunnel /run/front/tunnel;UnixListen tunnel origin.sock;UnixRoot control /run/front/control;UnixListen control reload.sock;Listen ::/0 9090-9090;Listen 0.0.0.0/0 9090-9090;Connect 127.0.0.1/32 8080-8080' \
  --dir /var/lib/front
```

Only this entry, built standalone for Linux with those grants, gets the reload
wake. It blocks SIGHUP before its workers start and reads it from a signalfd as
its standard input. Any other image keeps the default SIGHUP disposition.

## systemd unit

Run the image directly, so the service manager signals the compiled service as
`MainPID`. Do not wrap it in `hirsel run` or a launcher.

```ini
[Service]
ExecStart=/opt/front/hirsel-front --serve
ExecReload=/bin/kill -HUP $MAINPID
KillSignal=SIGTERM
WorkingDirectory=/var/lib/front
StandardInput=null
UMask=0077
```

`systemctl reload front` is the public reload switch. The private control
socket `reload.sock` is the only other trigger: each connection asks for one
attempt and receives `ok <epoch>` or `error <reason>`. SIGTERM stops accepting
reloads, drains admitted exchanges within the stop deadline and exits through
`Process`.

## Reload

A reload is a wake, not a message. The signal carries no policy and no path.
Before sending it, the operator writes the bundle as
`bundle-<sha256>.hcfg` into the state directory, then atomically replaces
`reload.json` in that directory:

```json
{"expected": "2", "digest": "<sha256 of the bundle>", "rollback": false}
```

`{"expected": "<epoch>", "digest": "", "rollback": true}` asks for the previous
committed bundle instead.

Each wake runs one attempt. The attempt validates first and publishes after:

1. It reads the newest `reload.json`. `expected` must equal the committed epoch.
2. It checks the bundle bytes against `digest` and compiles them.
3. It binds the new policy against the grants the image was built with, keeping
   the same listeners. A bundle that moves or reshapes a listener, or names a
   directory or endpoint outside those grants, is refused.
4. It commits the bundle as epoch `expected + 1` by atomically replacing
   `committed.front`, and then publishes it to new requests.

A stale epoch, a digest mismatch, invalid HCFG, a changed listener or a refused
grant consumes the wake and changes nothing: the committed record and the served
policy stay as they were, and the service keeps running. On the signal path the
refusal is written to stderr as `error <reason>`; a success is silent. The next
valid wake still publishes. An attempt is also refused this way while an
admitted request still holds the generation before the active one.

Requests admitted before publication finish on the generation that admitted
them. The process, its PID, its listener file descriptors and its socket inodes
do not change.

Wakes coalesce. A HUP sent while an attempt runs stays pending and drives
exactly one further attempt, which reads whatever `reload.json` holds then.
Several HUPs sent while one is pending still give one further attempt. Send one
HUP per manifest you need applied, and read the committed epoch, not the
number of signals, to learn what was published.
