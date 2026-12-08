# Places in ten minutes

A Place runs application code beside a Store. Store owns the durable rows and indexes. Runner handles authenticated calls and pushes updates to subscribers. Start with the notes Place on `v0.4.4-pre` or later. [Install a toolchain](FAQ.md#which-release-do-i-install).

```sh
hirsel new notes --place
cd notes
hirsel test
hirsel dev
```

Open the sign-in link printed in your terminal and save a note. Open the link in a second tab. Edit the same numbered note in the first tab and watch it update in the second. Dev generates browser bindings in `web/dist/sdk/main/`.

## Follow a write into the live view

The starter declares a table keyed by `u32`. Its value codec comes from the `Note` record. The schema keeps the table handle in `Tables`.

```hirsel
type Note: codec + send {
    owner: String,
    text: String,
}

type Tables: shareable + send {
    notes: store.Table[u32, Note],
}

fn schema(mut declaration: store.Declare) -> Result[Tables, store.Error] {
    let codec: std.codec.Codec[Note] = std.codec.of()
    let table = store.declare_table(mut declaration, "notes", std.codec.key_u32(), codec)?
    Ok(Tables(notes: store.finish(mut declaration, take table)?))
}
```

Read `main.hirsel` in the generated project. `write_note` checks the caller through `put_note`, writes the row and emits an edit event in the same transaction. The `notes` query exposes the table through a named slot. The browser subscribes with `api.subscribeDecoded.modules.main.entries.notes(undefined)`. Runner sends initial rows and then diffs when committed writes change the view. The edit feed is a separate subscription for events. See [Store](../core/programs/store/README.md) and [Runner](../core/programs/runner/README.md).

## Change a table or query

If dev refuses a schema edit after you remove a table, declare the removal in `schema` with `store.former`. It drops that table and its rows. Use `store.renamed` when you want to keep the rows under a new name. For disposable dev data, stop dev and restart with `hirsel dev --fresh` to start with an empty dev-owned Store. You cannot combine it with `--store`.

A query's covered tables need named slots. For each name passed to `runner.cover`, register a matching `runner.slot` bound to the table and pass the slots to `runner.query`. If a subscription ends before the first result, check the Dev terminal for a missing slot or a schema refusal. Set `hirsel dev --port 8080` if you need a stable loopback address. After saving a compiled edit, `hirsel dev wait .` exits 0 when that edit activates.

## Add a Room or a scheduled job

Use `runner.room` when sessions need to exchange presence or messages. Members with the same room entry and argument join the same Room. Its admission view determines what each caller may do. Keep notes in Store so they outlive a membership. See [Room behavior](../core/programs/runner/RUNNER-SPEC.md#4-subscriptions).

Use a Runner trigger for scheduled work. For a reminder, use `triggers.write` to record the job and its due time in the transaction that creates the reminder. The serving Place drives pending triggers against its Store and records their outcomes. For a recurring job, see `schedule.every` in the [schedule example](../core/programs/runner/schedule_laws.hirsel).

## Run the Place on a host

Deploy the same application through Platform. Fleet adds placement and movement across enrolled hosts. Generate new client bindings when you build a release. See [Deploy a Place](DEPLOY.md) and [Fleet](spec/fleet.md).
