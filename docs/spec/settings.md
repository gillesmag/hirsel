# Operator settings

## Settings contract

### SET-1: Declaration and scope

Each setting has one typed declaration in the package that owns its behavior.
Its qualified name identifies the same field in a settings file (`.hcfg`), a
scoped CLI assignment and a programmatic opener. The declaration gives the
field's type, unit, applicable configurations, legal values and binding time.
It identifies fields that enter Store genesis or entry registration identity.

| Scope | Who supplies the value and when it binds |
|---|---|
| Build | The package author supplies the manifest's build section. Build choices that affect the artifact enter its identity. Scheduling choices that produce identical output do not. |
| Host | The operator configures a host instance at startup, before allocating service resources or opening listeners. An embedded host or SDK binds its client settings at construction. |
| Store | The creator supplies genesis fields. The opener supplies open-time fields for the Store named by its deployment binding. Standalone and Place openers take the same Store section. |
| Place | The deployment owner names the Place and supplies its settings at activation, within the host's limits. |
| Entry | The author chooses the entry semantics at registration. The deployment may narrow only declared operator bounds. The registered entry and its generated client description bind together. |

A library declares which scope owns its profile. A build-bound choice requires
an artifact built with that value. A serving call uses the settings bound for
its instance. Exposing a choice must add no measurable serving work at the
same effective values. A policy whose cost precludes both open-time and
build-time configuration stays fixed.

### SET-2: Omission and resolution

A declaration gives an overridable default, requires an explicit choice by
its owner, or declares a diagnostic that defaults off. An omitted field has
no assignment. Explicit zero, false and a value equal to the default all
count as assignments.

For a defaulted field, the owning instance's assignment takes precedence
over an applicable host template, which takes precedence over the declared
default. A derived default uses the resolved values of its dependencies.
A cycle in those dependencies refuses the schema at build. Assigning a
field twice at the same level refuses even when both values agree. Only
the named owner can supply a required choice. A host template cannot
select an entry's recovery semantics.

Host ceilings constrain the resolved value. Settings confer no grants.
Recording requires a recording-capable artifact and an explicit destination
grant. A query for a disabled observation reports that it was not collected.

### SET-3: Refusal and activation

The owner accepts the configuration as a whole or refuses it before use.
Unknown or unimplemented names, wrong scopes, incorrect types or units and
unsupported choices refuse. A missing required field refuses, except that
a genesis field is required only at genesis (SET-4). A name with no
current declaration is an unknown name and refuses whatever else the
configuration assigns. A document that names a Place the program does not
declare refuses as an unknown name. A Place that the program declares and
this open does not activate is accepted and ignored. After resolving
defaults, the owner
checks ranges and unit conversions, relations between fields, and whether
the available budget can fund the resulting reservations. An out-of-range
value or an arithmetic overflow refuses. The owner never clamps a request
to a legal value.

A refusal identifies the qualified field, configuration source, effective
scope and failed constraint. Duplicate assignments identify both sources
and their file spans where present. A derived floor reports the supplied
value, its contributing terms and their required sum. A budget shortage
names the parts of the reservation. Diagnostics redact secret handles.

### SET-4: Lifetime and reopen

Editing a settings file takes effect at the field's next binding boundary.
In-flight work keeps its entry identity, grants, leases and reservations.
Peers validate their negotiated limits at connection setup and receive the
resolved values they need to honor them. A unilateral change cannot shorten
an outstanding promise.

On reopen, an omitted genesis choice, required or defaulted, takes its
recorded value, even if the declared default differs. An explicit choice, including one supplied by an
applied template, must match the recorded value or the open refuses with
the field's typed refusal, which is `LimitsDiffer` for the Store's frame,
value and meta limits. If two creators race, only one creates the Store.
The other checks its explicit choices against that Store's recorded values.
An entry's recovery choice is part of its entry key (RUNNER-SPEC §1.2
"Identity"), so changing it registers a different entry and a Want for the
old key gets `Placed(Gone)`.

A limit below the obligations already granted is accepted. New admissions
use the new limit at once. Resident rows, uncovered journal bytes,
leases and pinned generations keep their grants until they drain. The Store
checks genesis-recorded limits as above. A writable reopen with outstanding
keyed claims also checks both terminal credits before admission or recovery.
Recovered uncovered bytes plus the claims' terminal frame bounds must fit the
new journal limit. The exact recovered Memory charge, outstanding claim-row
padding and terminal reserves priced at the new resident limit must fit the
Memory-row allowance left after funding the recovered writer's reservations
(Store AP15). A non-empty deferred-free queue funds the pager even with an
all-Memory catalog. An increase still requires the corresponding budget.
A failed open or activation releases provisional reservations and preserves
the existing instance, durable roots and grants. Writer exclusion and Store
identity checks still apply.

Before opening Store, Runner admits the [publisher](../operator-settings.md#place-publisher-bytes)
and [server](../operator-settings.md#place-server-bytes) alongside Store, head and grant owners.
The server funds each [connection factory](../operator-settings.md#place-state-bytes), the
[request](../operator-settings.md#place-request-bytes) within its handler, and the surviving
stream and upgrade handovers of [HTTP-15](http.md#http-15-ownership-inventory). The publisher
funds the [frames](../operator-settings.md#place-frame-bytes) held by one-shot reads and the
[stream queues](../operator-settings.md#place-stream-queue).

Runner checks relay funding at two boundaries.

1. Before Store opens, Runner includes the relay in the host sum. It prices every position
   using the longest current registered, gone or keyed entry key. For persistent backing it
   takes the greater of that length and the maximum admitted length of a gone key. The
   preceding activation fits one Store value, including each entry's identity, fingerprints
   and recovery tag. An explicit Store value limit therefore bounds a gone key. An opener
   adopting recorded limits uses the format ceiling.
2. After Store opens, Runner reads the description that supplies this activation's gone
   entries. It reserves the exact [B-8 charge](http.md#b-8-the-http-relay-and-delivery-failure)
   from the server grant before activation or serving. A reservation refusal returns
   `RelayBudget`, closes Store and serves no requests.

### SET-5: Operator reference

The typed input, CLI help and generated reference use the same declarations.
A field becomes operator-visible only when its applicable range, relational
and budget checks are implemented and each has a refusal case. Each reference
row has a stable anchor keyed by qualified name. The row
gives the owner, scope, binding time, type, unit, applicability, default or
derivation, legal values, refusal and effect on existing data. A required choice reads
`required` in the default column.

`hirsel settings describe` prints the declaration reference. `hirsel settings describe launch`
prints the launch declarations. The [Runner reference](../operator-settings.md)
and the [launch reference](../launch-settings.md) list the currently implemented fields.
An effective configuration identifies the source of each value, including Store genesis.

Each spec's settings table supplies its defaults until its owner's cutover.
At that cutover the owning declarations supply the generated rows, the
owning rules link each qualified name to its row, and the owner deletes
the per-spec table in the same change. Other specs cite the owning rule by ID. Derived limits use formulas over named settings
and format sizes.
