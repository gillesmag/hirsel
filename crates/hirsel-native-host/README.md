# hirsel-native-host

Composition root for standalone runtime archives. It supplies the native
entry points for granted loader pools and the slab host. An executable that
uses neither entry point need not link either one.

The launcher and this crate share Pack's pool registry and runtime callbacks
as source. This keeps the archive's callbacks on the exact kernel linked into
that archive, without pulling in the launcher's recording runtime. Cargo
checks the workspace crate; Buck also builds it against the feature set of
each runtime archive it emits.
