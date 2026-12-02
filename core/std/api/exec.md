# Exec

[API overview](../API.md). [Operations and contracts](../exec.hirsel).
[Core launch and lifecycle](../../../docs/spec/exec.md).

`run_until(mut p, clock, deadline_ns, grace_ns)` waits for a natural exit until
the absolute monotonic deadline. If the child exits first, it returns the
direct child's status at once with stage `Exited` and `final_sweep: None`.
On timeout it requests group SIGTERM and sets the escalation deadline to
`deadline_ns + grace_ns`, saturating at the maximum u64.

If the leader exits during grace, the function keeps its status and waits
out the remaining grace on the supplied clock before requesting group
SIGKILL. It returns `Terminated` and puts the result of that request in
`final_sweep`. On Darwin a request can return `Other(EPERM)` even for a group
containing only its exited leader. If grace expires before observation, the
function requests group SIGKILL and waits without a deadline for the direct
child. That path returns `Killed` with `final_sweep: Some(Ok(()))` on success.
The stage describes when the leader was observed. Zero or expired grace lets
the KILL request proceed as soon as the task resumes.

Cancellation returns `Aborted` and preserves any signal that already committed.
The caller retains the Proc and its group through every outcome. The
supervisor reaps the direct child after release.

`output` spawns the supplied launch and closes any piped stdin. It drains
stdout and stderr in separate tasks, with an independent capture limit for
each. It returns the direct child's termination, each captured prefix, and whether
each pipe produced bytes past its limit. A discarded stream gives an empty
capture. A limit of zero still drains a piped stream, so a child can finish
writing. A nonzero exit status is a successful collection.

Once `output` observes the leader's status it releases its Proc before joining
the pipe readers. Release requests SIGKILL for the group while the readers drain
bytes already in the pipes. A writer outside the group can keep a pipe open.
The same `Until` applies to the wait and each read. Process, stdout, stderr, and
worker errors identify where collection failed. When collection fails, scope
cleanup closes the pipe halves and releases any remaining `Proc`.
[Child process cleanup](../../../docs/spec/exec.md#exec-6-releasing-a-proc-kills-its-childs-process-group).

Each piped stream reserves a task with its rounded capture limit plus 4096 bytes.
The task allocates scratch after filling the capture. The returned prefixes
keep their storage.
