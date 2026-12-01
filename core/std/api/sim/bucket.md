# Simulated bucket

[API overview](../../API.md). [Simulated S3](s3.md). [Virtual time and plans](world.md).

`std.sim.bucket` gives a law one [simulated S3](s3.md) bucket with its
virtual world already running. `start(tasks, real, take spec)` spawns the task
that creates and drives the virtual world from `spec.seed`, starts the bucket
server with its port inside that server task, and waits for both to be ready so
their port and clock are refunded when `finish` stops them (MEM-24). The
returned `Bucket` carries the bucket's `endpoint` and `network`, the virtual
clock `time` that clients of the bucket must use, and the tasks `finish` stops.
`finish(take bucket)` stops the clock driver and the server and returns the
server's `Report`.

The driver steps the world whenever a virtual timer is due. When none is due,
it checks for the stop and otherwise waits one real millisecond on `real`, so
clients that also wait on real disks keep making progress. After the stop it
keeps stepping until no virtual timer is left, so clients the law dropped can
finish their backoff and the server can end.

`serve(tasks, time, take spec)` serves the same bucket on a virtual clock the
caller already drives, for a second bucket in another law's world or a world
the law pauses itself. It returns the endpoint and the server task; join the
task after the clients are gone. It ignores `spec.seed`.

`spec(seed)` gives the defaults. A law changes only the fields it varies.

| Field | Default | Meaning |
|---|---|---|
| `cut` | `None` | A `sim.s3.Cut` on `bucket.s3.test` |
| `faults` | empty | The `sim.s3.Fault`s the plan picks from |
| `holds` | empty | The `sim.s3.Hold`s the server applies |
| `plan` | `sim.world.plan(seed)` | The plan that decides faults |
| `latency_ns` | 0 | Propagation time of every request on the link |
| `max_body` | 16 MiB | The largest request body the server accepts |
| `server_bytes` | 32 MiB | The server task's memory |

The bucket answers at `bucket.s3.test` (127.0.0.1:8080, which a `cut` may
cut) and at `bucket.spare.test` (127.0.0.2:8080, never cut). Clients sign
with AWS's SigV4 documentation credential `AKIAIOSFODNN7EXAMPLE` and secret
`wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY` in `us-east-1`. The server answers
a lost create race with 412 and splits replies into 4096-byte fragments.
