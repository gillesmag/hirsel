# Simulation streams and process stop

Use `start_capture` or `start_capture_stderr` for synchronous writers. Each
returns a virtual stream and starts its collector task before the first write.
Join the task after all writers have finished to get the committed bytes in
order. Collection ends at run quiescence. Writes withdrawn before reply add
no bytes.

Use `capture` or `capture_stderr` with `collect` only when the test controls
when service begins, for example to withhold write replies until another task
reaches a checkpoint. A synchronous write before the collector can run
deadlocks: the write waits for `collect` to reply, so that writer cannot also
be the task that starts collection after the write.

`stop_at` starts a task with a virtual clock deadline. At that deadline the
task triggers the process's sticky stop event, as either SIGTERM or SIGINT
does for a host process.
