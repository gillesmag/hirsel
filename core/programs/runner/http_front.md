# HTTP Front exchanges

The host keeps the group listener. The Place publishes its router's method and path patterns through `Front.routes` and receives accepted exchanges on `Front.exchanges`. Runner selects the route before handing the stream to the Place. Each exchange carries the peer address, acceptance time, method and target, and a duplex stream for one HTTP request and response.

`http_front.ingress(take front)` attaches these exchanges to a `std.http` server. After a reusable response and request-body drain, the server reports `Reuse` so Runner can parse the next request. Once the upgrade response commits, the server reports `Switched` so Runner can deliver the bytes it read past the HTTP head.

[HTTP server](../../std/api/http.md) · [Front types](http_front.hirsel)
