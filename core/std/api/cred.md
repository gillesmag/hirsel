# Cred

`std.cred` gives one credentials record whatever the key's source.
`credentials` fetches a fresh set from a
[`Cred` grant](../../../docs/spec/tls.md#tls-7-credential-grants). The secret
access key arrives sealed by the host, and the key id and session token are
public Strings. It reserves 128 bytes for the key id and 4096 for the token,
and if either value is longer it fetches once more with the reported lengths.
`expires_ns` is the expiry in nanoseconds since the Unix epoch.

`from_secret` builds the record of a static key from a `Secret` grant, with
`expires_ns` equal to `u64` max.

Each call to `credentials` fetches anew. A key that opens an `s3.sigv4.Signer` of `hirsel.ai/s3`
needs the `kdf` use in its grant.

For an object client with expiring credentials, `refresh_source(grant, settings)`
checks the refresh lead and initial retry delay before the client starts.
`read_refresh_settings` decodes a `host_credentials.RefreshSettings` document.
The reference gives the defaults, units and refusal conditions.

- [`host.credentials.refresh_lead_s`](../../../docs/operator-settings.md#host-credentials-refresh-lead-s)
- [`host.credentials.retry_initial_ms`](../../../docs/operator-settings.md#host-credentials-retry-initial-ms)
