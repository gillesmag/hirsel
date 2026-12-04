# Store

This embedded B+tree database stores typed rows. Declare tables and indexes in a schema, then read a consistent snapshot or write rows in a transaction. Pages can live on disk or in object storage.

Start with the [notes table](../../../docs/PLACES.md#follow-a-write-into-the-live-view). The [Store specification](STORE-SPEC.md) defines what readers see during a write and how recovery works. See [Modules](MODULES.md) for source entry points.
