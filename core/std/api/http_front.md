# HTTP Front exchanges

The host keeps the group listener. The Place publishes its router's method and path patterns through `Front.routes` and receives accepted exchanges on `Front.exchanges`. Each exchange carries the peer address, acceptance time, request target, matched route key and a duplex stream for one HTTP request and response.

After a reusable response, `front_decided` sends `Reuse` so the host can parse the next request on the connection. Once an upgrade commits, it sends `Switched` so the host can deliver the bytes it read past the HTTP head. The call returns false if the notice cannot be encoded or its response channel has closed.

[HTTP server](http.md) · [Front types](../http_front.hirsel)
