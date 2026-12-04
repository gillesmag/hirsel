# Why Hirsel?

Use Hirsel when a service needs durable typed state and long-lived client sessions. A Place can use the same schema for a Store transaction, a live query and the generated client. For a smaller program, the language gives you native compilation and function signatures that name the host capabilities each operation uses. See the [Place quickstart](PLACES.md).

```hirsel
fn count(xs: List[u64]) -> u64 {
    list.len(xs)
}
```

The call spells out its module. Hirsel has no imports because qualified names keep the origin of a call visible at the call site. A name from another package uses the alias in `hirsel.hcfg`. Hirsel omits methods so the checker can resolve the callee by its path before checking the arguments. Dotted access on a value reads a field. See [Namespaces](spec/language.md) and [the Primer](PRIMER.md).

## Ownership and memory

Values own their storage by default. Parameter modes state whether a call reads, mutates or takes a value. The compiler checks that an access stays within its owner's lifetime and drops owned values when their scopes end. This gives resource cleanup a predictable point without tracing live objects or adding lifetime annotations to signatures. Code that needs shared ownership can opt into reference counting. See [Memory](spec/memory.md) and [Ownership](spec/ownership.md).

## Why macOS 26 or later?

The Apple Silicon distribution requires that version. A `Dir` grant depends on a kernel-confined open. Hirsel uses `openat` with `O_RESOLVE_BENEATH` to keep path resolution under the granted directory, even when the path contains symlinks or another process renames a directory. The kernel checks the path during the open. See [Embed](spec/embed.md) and [Building and running](building.md).

## When to choose something else

Use the existing language when your project depends on a framework or deployment target that Hirsel cannot supply. Choose an established database and client driver if your team needs to keep its SQL schema and operate the database separately. If you need a stable language and storage format across upgrades, use a stable release of another system while Hirsel is pre-1.0.
