# HTTPS identities

[Standard library](../API.md). [Operations](../https.hirsel).
[Specification](../../../docs/spec/http.md#http-1-the-server-its-task-group-and-its-limits).

An `Identity` is one certificate a TLS server presents: the DNS names it
answers, its DER chain leaf first, and its private key, whose policy must
hold `tls_serve`. `server(take identities)` gathers them, the first being the
default, and gives `None` for no identities, an empty chain, or a name that is
empty or ends with a dot. `http.TlsListeners(listeners, terminator(take server))` is the ingress that serves HTTP/1.1 with a `Server`. A `Terminator` holds the server and the share and handshake each connection runs, bound by `terminator`, so a server over plain sockets or Front sessions never reaches a TLS key.

`handshake(take socket, server, until)` runs the TLS 1.3 server handshake
(TLS-9) offering `http/1.1`. It chooses the identity whose names hold the
client's server name, compared without regard to ASCII case, and otherwise the
first. A client that sent no name, or an IP literal, gets the first.
`share(server)` makes another holder of every key, for one connection.

`edge(take keks)` is the host's edge set: it starts empty, `install` adds a
proven certificate row, `remove` drops a name, and `accept` declines a name no
certificate holds. `ticket_keys(server, rows)` unwraps each wrapped `TicketRow`
under the edge KEK matching its `kek_gen` for `tls_ticket`, preserving `rows`'s
order and omitting entries whose KEK is absent or fail to unwrap.
`accept_with_tickets(take hello, server, alpn, tickets, until)` runs the
TLS 1.3 server handshake (TLS-9) using `tickets` for stateless session
resumption with early data disabled, falling back to a full handshake with no
tickets issued when `tickets` is empty. `version(server)` returns the certificate set's monotonic
revision (incremented on every `install` and `remove`), and `serving_identities(server)`
snapshots the installed certificates with each key confined to `tls_serve` for
transports such as QUIC / HTTP/3 that select SNI identities dynamically.
`wildcard_covers(pattern, name)` says whether a `*.` pattern covers a name by
exactly one leftmost label, the rule the set chooses by.

`run_ca(random, common_name, not_before, not_after)` mints a P-256 key that
signs only and a self-signed CA certificate for it. Both validity endpoints
are rounded down to whole seconds for DER. `issue(mut ca, random,
common_name, names)` issues a leaf for `names`, a list of
`x509_build.San`: a fresh P-256 key whose policy is `tls_serve` alone, the
leaf signed by the CA with the CA's validity and the next serial, and the DNS
names among `names` as the identity's names. `push_roots(mut out, ca)` appends
the CA certificate as one public PEM block via [pem.write](pem.md). The client passes
those bytes as `Roots` and pins them in its `Tls` rule. `certificate(ca)`
gives the DER. The CA key never leaves the
run's provider, so a run's certificates are trusted only by clients handed
that run's roots.
