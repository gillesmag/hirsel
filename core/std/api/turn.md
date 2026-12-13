# TURN composition

[API overview](../API.md). [Declarations](../turn.hirsel).

`site(host, owner, ttl)` describes a TURN name on a Place. The lifetime
is in seconds and fits a positive u32. `publish` supplies the declaration
for an [App](app.md). One Place may serve HTTP and TURN on distinct DNS
names. Each TURN name is exclusive across all paths and protocols.
