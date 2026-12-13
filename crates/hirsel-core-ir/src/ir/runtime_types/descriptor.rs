use super::*;
impl RtOp {
    /// The signature row a call of this operation names. A `take` input is `&take T`
    /// and stays the caller's when the operation refuses before its commit point; an
    /// output the operation writes is `&mut T`.
    ///
    /// | op | params | results |
    /// |---|---|---|
    /// | `spawn[X, R]` | `n: u64`, `&X`, `f: ptr`, `tasks: u64` | task `ptr` (null on `Capacity`), `available: u64` |
    /// | `join[R]` | task `ptr`, `&R` | status `u8`: 0 Ok (R written), 1 Failed, 2 Cancelled; `Causes` `ptr` (null when Ok) |
    /// | `cancel` | task `ptr` | |
    /// | `widen` | task `ptr`, `n: u64` | `refused: u64` (0 widened), `available: u64` |
    /// | `give_back` | `n: u64` | `refused: u64` (0 given back), `available: u64` |
    /// | `check_cancel` | | |
    /// | `channel_new[T]` | `cap: u64` | sender `ptr`, receiver `ptr` (null on `Capacity`), `available: u64` |
    /// | `channel_sender` | sender `ptr` | sender `ptr` |
    /// | `send[T]` | sender `ptr`, `&T` | `bool`: published (false: `Closed`, the item stays) |
    /// | `try_send[T]` | sender `ptr`, `&T` | status `u8`: 0 published, 1 `Full`, 2 `Closed` |
    /// | `receive[T]` | receiver `ptr`, `&T` | `bool`: received (false: `Closed`) |
    /// | `try_join[R]` | task `ptr`, `&R` | kind `u8`: `join`'s status, or 3 running (handle kept); `Causes` `ptr` |
    /// | `try_receive[T]` | receiver `ptr`, `&T` | status `u8`: 0 received, 1 `Empty`, 2 `Closed` |
    /// | `dest_id` | | `u64`: a destination identity no other call of the run returns (MEM-4) |
    /// | `compare_bytes` | `a: ptr`, `a_len: u64`, `b: ptr`, `b_len: u64` | `i8`: -1, 0 or 1 as `a` orders before, equal to or after `b` |
    /// | `map_hash_bytes` | `data: ptr`, `len: u64` | `u64`: keyed byte sequence hash |
    /// | `map_hash_word` | `word: u64` | `u64`: keyed scalar hash |
    /// | `map_hash_start` | `state: ptr` | |
    /// | `map_hash_add_word` | `state: ptr`, `word: u64` | |
    /// | `map_hash_add_bytes` | `state: ptr`, `data: ptr`, `len: u64` | |
    /// | `map_hash_finish` | `state: ptr` | `u64`: keyed hash of the stream |
    /// | `xxh3_short` | `data: ptr`, `len: u64` | `u64`: XXH3-64 (crate docs, "XXH3") |
    /// | `xxh3_stripes`, `xxh3_blocks` | `acc: ptr`, `data: ptr`, `secret: ptr`, `count: u64` | (crate docs, "XXH3") |
    /// | `sha1_blocks` | state `ptr`, `data: ptr`, `len: u64` | (crate docs, "SHA-1") |
    /// | `sha1_compress` | state `ptr`, `data: ptr`, `blocks: u64` | (crate docs, "SHA-1") |
    /// | `zero_bytes` | `block: ptr`, `at: ptr`, `len: u64` | (crate docs, "Zero fill") |
    /// | `sha256_blocks`, `sha512_blocks` | state `ptr`, `data: ptr`, `blocks: u64` | (crate docs, "SHA-256", "SHA-512") |
    /// | `crc32`, `crc32c` | `crc: u32`, `data: ptr`, `len: u64` | `u32`: updated IEEE / Castagnoli CRC-32 |
    /// | `crc64nvme` | `crc: u64`, `data: ptr`, `len: u64` | `u64`: updated CRC-64/NVME |
    /// | `telemetry_emit` | `name: u32`, `data: ptr`, `len: u64` | |
    /// | `telemetry_open` | `span: u64` | |
    /// | `telemetry_close` | `span: u64`, `name: u32`, `data: ptr`, `len: u64` | |
    /// | `telemetry_add` | `cell: u32`, `n: u64` | |
    /// | `telemetry_drain` | `region: u64`, `sink: u64`, `data: ptr`, `cap: u64` | `u64`: bytes written |
    /// | `telemetry_cell` | `region: u64`, `sink: u64`, `cell: u64` | `u64`: the word, 0 when absent |
    /// | `mldsa65_verify` | key, message and signature pointer/length pairs (lengths `u64`) | `u64`: 1 if valid, 0 otherwise |
    /// | `cause_next` | cell `ptr` | `ptr`: the next cell, null after the last |
    /// | `cause_value` | cell `ptr` | `ptr`: the cell's `Cause` |
    /// | `args_len` | `Args: u64` | `u64` |
    /// | `args_get` | `Args: u64`, `i: u64` | `ptr`: a `String` carrier, null past the end |
    /// | `host_open` | `Dir: u64`, path `ptr`, `mode: u8` | outcome |
    /// | `host_read` | `HostFile: u64`, buffer `ptr` | outcome |
    /// | `host_write` | `HostFile: u64`, bytes `ptr` | outcome |
    /// | `host_close`, `host_try_lock`, `host_unlock`, `host_sync` | `HostFile: u64` | outcome |
    /// | `host_sync_dir`, `host_dir_windows_backed`, `host_zero_extension` | `Dir: u64` | outcome |
    /// | `host_random` | `Random: u64`, buffer `ptr` | |
    /// | `host_mkdir`, `host_remove`, `host_remove_tree` | `Dir: u64`, path `ptr` | outcome |
    /// | `host_mkdtemp` | `Dir: u64`, name `ptr` | outcome |
    /// | `host_wall_ms`, `host_mono_ns` | `Clock: u64` | `u64` |
    /// | `stdout_write`, `stderr_write` | stream `u64`, string `ptr` | outcome |
    /// | `isolate_enter` | | `bool`: reserved; `available: u64` (0 when reserved) |
    /// | `isolate_leave` | | |
    /// | `isolate_catch` | | `Causes` `ptr`: the caught chain's head |
    ///
    /// `f` is a plain function `(&X) -> () dest R`. `channel_new` with `cap` 0 fails
    /// with `Bounds`; `send`, `receive`, `join` and `check_cancel` fail with
    /// `Cancelled` when they observe it (CONC-7). `isolate_catch` fails, adding no
    /// cause, when the primary cause is `Cancelled`. Every provider row can fail
    /// (for example `Cancelled` or `Bounds`). See [`RtOp::fails`] for the full set.
    ///
    /// `compare_bytes` orders unsigned bytes from the first, a proper prefix first
    /// (SEM-7); it reads both ranges, writes nothing, admits nothing and takes no
    /// context. A pointer with length 0 is never read, so it may be null.
    ///
    /// The provider rows (crate docs, "Providers") take the capability or file
    /// handle, and each `String` or `Bytes` operand as a pointer to its carrier.
    /// An outcome is `value: u64, error: u8, code: u32, written: u64`: `error` is
    /// 0 for success, else `IoError`'s case + 1 (`code` is `Other`'s payload),
    /// `value` is the opened `HostFile`, the bytes read, the lock taken (1) or the
    /// new `Dir`, and `written` the bytes written.
    pub fn descriptor(self) -> RtSig {
        let w = RtParam::word;
        let take = |ty| RtParam::Address {
            place: PlaceTy::Declared(ty),
            loan: Loan::Take,
        };
        let view = |ty| RtParam::Address {
            place: PlaceTy::Declared(ty),
            loan: Loan::View,
        };
        let out = |ty| RtParam::Address {
            place: PlaceTy::Declared(ty),
            loan: Loan::Mut,
        };
        let u8_ = RtTy::Scalar(Scalar::U8);
        let u32_ = RtTy::Scalar(Scalar::U32);
        let u64_ = RtTy::Scalar(Scalar::U64);
        let bool_ = RtTy::Scalar(Scalar::Bool);
        let i8_ = RtTy::Scalar(Scalar::I8);
        let tok = |h| RtTy::Ptr(RtPtr::Token(TokenKind::Handle(h)));
        let task = tok(Handle::Task);
        let sender = tok(Handle::Sender);
        let receiver = tok(Handle::Receiver);
        let latest = tok(Handle::Latest);
        let client = tok(Handle::Client);
        let inbox = tok(Handle::Inbox);
        let posted_publisher = tok(Handle::PostedPublisher);
        let posted_reader = tok(Handle::PostedReader);
        let causes = tok(Handle::Causes);
        let held = tok(Handle::Held);
        let flow = tok(Handle::Flow);
        let cores = tok(Handle::Cores);
        let rd = RtTy::Ptr(RtPtr::PlainReadBytes);
        let byte_storage = RtTy::Ptr(RtPtr::ByteStorage);
        let byte_carrier = RtTy::Ptr(RtPtr::ByteCarrier);
        let u64_place = RtTy::Ptr(RtPtr::Place(PlaceTy::Value(Ty::Scalar(Scalar::U64))));
        let record = |t| RtTy::Ptr(RtPtr::Place(PlaceTy::Declared(t)));
        let (params, results) = match self {
            RtOp::Spawn { x, r } => (
                vec![
                    w(u64_),
                    take(x),
                    w(RtTy::Ptr(RtPtr::SpawnFn {
                        x,
                        r,
                        with_env: true,
                    })),
                    w(u64_),
                ],
                vec![task, u64_],
            ),
            RtOp::Join { r } | RtOp::TryJoin { r } => (vec![w(task), out(r)], vec![u8_, causes]),
            RtOp::Cancel => (vec![w(task)], vec![]),
            RtOp::Widen => (vec![w(task), w(u64_)], vec![u64_, u64_]),
            RtOp::GiveBack => (vec![w(u64_)], vec![u64_, u64_]),
            RtOp::CheckCancel => (vec![], vec![]),
            RtOp::ChannelNew { .. } => (vec![w(u64_)], vec![sender, receiver, u64_]),
            RtOp::ChannelDepth => (vec![w(receiver)], vec![u64_]),
            RtOp::ChannelSender => (vec![w(sender)], vec![sender]),
            RtOp::Send { item } => (vec![w(sender), take(item)], vec![bool_]),
            RtOp::TrySend { item } => (vec![w(sender), take(item)], vec![u8_]),
            RtOp::Receive { item } => (vec![w(receiver), out(item)], vec![bool_]),
            RtOp::ReceiveRec { item } => (vec![w(u64_place), w(receiver), out(item)], vec![bool_]),
            RtOp::ReceiveUntil { item } => (
                vec![w(receiver), out(item), w(u8_), w(u64_), w(u64_)],
                vec![u8_],
            ),
            RtOp::TryReceive { item } => (vec![w(receiver), out(item)], vec![u8_]),
            // The root takes the Arc only when it is admitted; a refusal leaves it
            // the caller's, so the call borrows it, as `SharedNew` takes its place.
            RtOp::LatestNew { item } => (
                vec![w(RtTy::Ptr(RtPtr::LatestArcNode(item)))],
                vec![latest, u64_],
            ),
            RtOp::ConnNew { .. } => (vec![w(u64_), w(u64_)], vec![client, inbox, u64_]),
            RtOp::ConnClient => (vec![w(client)], vec![client]),
            RtOp::ConnSend { item } | RtOp::ConnTrySend { item } => {
                (vec![w(client), take(item)], vec![u8_])
            }
            RtOp::ConnReceive { item } | RtOp::ConnTryReceive { item } => {
                (vec![w(inbox), out(item)], vec![u8_, u64_, u64_])
            }
            RtOp::ConnReceiveUntil { item } => (
                vec![w(inbox), out(item), w(u8_), w(u64_), w(u64_)],
                vec![u8_, u64_, u64_],
            ),
            RtOp::SpawnUnit { x, r } => (
                vec![
                    w(u64_),
                    take(x),
                    w(RtTy::Ptr(RtPtr::SpawnFn {
                        x,
                        r,
                        with_env: true,
                    })),
                    w(u64_),
                ],
                vec![task, u64_, u64_],
            ),
            RtOp::SpawnUnitOn { x, r } => (
                vec![
                    w(u64_),
                    take(x),
                    w(RtTy::Ptr(RtPtr::SpawnFn {
                        x,
                        r,
                        with_env: true,
                    })),
                    w(u64_),
                    w(cores),
                ],
                vec![task, u64_, u64_],
            ),
            RtOp::CoresAvailable => (vec![w(cores)], vec![u32_]),
            RtOp::CoresSplit => (vec![w(cores), w(u32_)], vec![cores, u64_, u64_]),
            RtOp::LatestHandle => (vec![w(latest)], vec![latest]),
            RtOp::LatestRead { item } => {
                (vec![w(latest)], vec![RtTy::Ptr(RtPtr::LatestArcNode(item))])
            }
            RtOp::LatestPublish { item } => (
                vec![
                    w(latest),
                    RtParam::own(RtTy::Ptr(RtPtr::LatestArcNode(item))),
                ],
                vec![],
            ),
            // The root takes the Shared only when admitted; a refusal leaves it the caller's.
            RtOp::PostedNew { item } => (
                vec![w(RtTy::Ptr(RtPtr::SharedNode(item)))],
                vec![posted_publisher, posted_reader, u64_],
            ),
            RtOp::PostedReader => (vec![w(posted_reader)], vec![posted_reader]),
            RtOp::PostedPublish { item } => (
                vec![
                    w(posted_publisher),
                    RtParam::own(RtTy::Ptr(RtPtr::SharedNode(item))),
                ],
                vec![u64_],
            ),
            RtOp::PostedRead { item } => (
                vec![w(posted_reader)],
                vec![u64_, RtTy::Ptr(RtPtr::SharedNode(item))],
            ),
            RtOp::PostedReadIfNewer { item } => (
                vec![w(posted_reader), w(u64_)],
                vec![u64_, RtTy::Ptr(RtPtr::SharedNode(item))],
            ),
            RtOp::SharedNew { item } => (
                vec![take(item), w(u64_)],
                vec![RtTy::Ptr(RtPtr::SharedNode(item)), u64_],
            ),
            RtOp::SharedShare { item } => (
                vec![w(RtTy::Ptr(RtPtr::SharedNode(item)))],
                vec![RtTy::Ptr(RtPtr::SharedNode(item))],
            ),
            RtOp::SharedRelease { item } => (
                vec![RtParam::own(RtTy::Ptr(RtPtr::SharedNode(item)))],
                vec![],
            ),
            RtOp::WriterAppend { callback } => (
                vec![
                    RtParam::Borrow {
                        ptr: RtPtr::WriterParent(callback),
                        loan: Loan::Mut,
                    },
                    w(RtTy::Ptr(RtPtr::Token(TokenKind::Region))),
                    view(callback),
                    RtParam::Address {
                        place: PlaceTy::Value(Ty::Scalar(Scalar::Bool)),
                        loan: Loan::Mut,
                    },
                ],
                vec![],
            ),
            RtOp::WriterEmitLeaf(s) => (
                vec![
                    RtParam::Own(RtPtr::WriterLeaf(s)),
                    w(RtTy::Ptr(RtPtr::Token(TokenKind::Region))),
                    RtParam::Address {
                        place: PlaceTy::Value(Ty::Scalar(s)),
                        loan: Loan::View,
                    },
                    RtParam::Address {
                        place: PlaceTy::Value(Ty::Scalar(Scalar::Bool)),
                        loan: Loan::Mut,
                    },
                    RtParam::Address {
                        place: PlaceTy::Value(Ty::Scalar(Scalar::U64)),
                        loan: Loan::Mut,
                    },
                    RtParam::Address {
                        place: PlaceTy::Value(Ty::Scalar(Scalar::U64)),
                        loan: Loan::Mut,
                    },
                ],
                vec![],
            ),
            RtOp::WriterCloseText | RtOp::WriterCloseSequence { .. } => (
                vec![
                    RtParam::Own(match self {
                        RtOp::WriterCloseSequence { row } => RtPtr::WriterOfSequence(row),
                        _ => RtPtr::WriterText,
                    }),
                    w(RtTy::Ptr(RtPtr::Token(TokenKind::Region))),
                    RtParam::Address {
                        place: PlaceTy::Value(Ty::Scalar(Scalar::Bool)),
                        loan: Loan::Mut,
                    },
                    RtParam::Address {
                        place: PlaceTy::Value(Ty::Scalar(Scalar::U64)),
                        loan: Loan::Mut,
                    },
                    RtParam::Address {
                        place: PlaceTy::Value(Ty::Scalar(Scalar::U64)),
                        loan: Loan::Mut,
                    },
                ],
                vec![],
            ),
            RtOp::WriterPush { .. } | RtOp::WriterScalar => (
                vec![
                    RtParam::Borrow {
                        ptr: RtPtr::WriterText,
                        loan: Loan::Mut,
                    },
                    w(RtTy::Ptr(RtPtr::Token(TokenKind::Region))),
                    match self {
                        RtOp::WriterPush { input } => view(input),
                        _ => w(RtTy::Scalar(Scalar::Char)),
                    },
                    RtParam::Address {
                        place: PlaceTy::Value(Ty::Scalar(Scalar::Bool)),
                        loan: Loan::Mut,
                    },
                ],
                vec![],
            ),
            RtOp::WriterPlain { input, .. } => (
                vec![
                    w(RtTy::Ptr(RtPtr::WriterOfSequence(input))),
                    w(RtTy::Ptr(RtPtr::Token(TokenKind::Region))),
                    w(u64_),
                ],
                vec![],
            ),
            RtOp::WriterCompleted { output } => (
                vec![
                    w(RtTy::Ptr(RtPtr::WriterSequence(output))),
                    w(RtTy::Ptr(RtPtr::Token(TokenKind::Region))),
                    w(RtTy::Scalar(Scalar::U64)),
                ],
                vec![],
            ),
            RtOp::WriterLast { output } => (
                vec![
                    w(RtTy::Ptr(RtPtr::WriterSequence(output))),
                    w(RtTy::Ptr(RtPtr::Token(TokenKind::Region))),
                ],
                vec![],
            ),
            RtOp::BuildStream { callback, .. } => (
                vec![
                    w(RtTy::Ptr(RtPtr::Token(TokenKind::Region))),
                    w(u64_),
                    view(callback),
                ],
                vec![],
            ),
            RtOp::FinishBuilder { input, .. } => (
                vec![take(input), w(RtTy::Ptr(RtPtr::Token(TokenKind::Region)))],
                vec![],
            ),
            RtOp::LocatorElement { input, .. } => (vec![view(input), w(u64_)], vec![]),
            RtOp::LocatorField { input, .. } => (vec![view(input)], vec![]),
            RtOp::SequenceOffsets { input, .. }
            | RtOp::CloneLocator { row: input }
            | RtOp::TextCopyIn { input, .. } => (
                vec![w(RtTy::Ptr(RtPtr::Token(TokenKind::Region))), view(input)],
                vec![],
            ),
            RtOp::SealBuilder { input, .. } => (
                vec![
                    take(input),
                    w(RtTy::Ptr(RtPtr::Token(TokenKind::Region))),
                    w(u64_),
                    w(u64_),
                    w(u64_),
                    w(u64_),
                    w(u64_),
                ],
                vec![],
            ),
            RtOp::FreezeSpan { input, .. } => (
                vec![take(input), w(RtTy::Ptr(RtPtr::Token(TokenKind::Region)))],
                vec![],
            ),
            RtOp::LocatorStep { input, .. } => (
                vec![
                    view(input),
                    RtParam::Address {
                        place: PlaceTy::Value(Ty::Scalar(Scalar::U64)),
                        loan: Loan::Mut,
                    },
                ],
                vec![],
            ),
            RtOp::SeqIndexElement { input, .. } => (vec![view(input), w(u64_)], vec![]),
            RtOp::WriterEmitPlain { input } => (
                vec![
                    RtParam::Own(RtPtr::WriterPlainValue(input)),
                    w(RtTy::Ptr(RtPtr::Token(TokenKind::Region))),
                    view(input),
                    RtParam::Address {
                        place: PlaceTy::Value(Ty::Scalar(Scalar::Bool)),
                        loan: Loan::Mut,
                    },
                    RtParam::Address {
                        place: PlaceTy::Value(Ty::Scalar(Scalar::U64)),
                        loan: Loan::Mut,
                    },
                    RtParam::Address {
                        place: PlaceTy::Value(Ty::Scalar(Scalar::U64)),
                        loan: Loan::Mut,
                    },
                ],
                vec![],
            ),
            RtOp::WriterCase { row, .. } => (
                vec![
                    RtParam::Borrow {
                        ptr: RtPtr::WriterCompact(row),
                        loan: Loan::Mut,
                    },
                    w(RtTy::Ptr(RtPtr::Token(TokenKind::Region))),
                    RtParam::Address {
                        place: PlaceTy::Value(Ty::Scalar(Scalar::Bool)),
                        loan: Loan::Mut,
                    },
                ],
                vec![],
            ),
            RtOp::WriterField { row, callback, .. } => (
                vec![
                    RtParam::Borrow {
                        ptr: RtPtr::WriterCompact(row),
                        loan: Loan::Mut,
                    },
                    w(RtTy::Ptr(RtPtr::Token(TokenKind::Region))),
                    view(callback),
                    RtParam::Address {
                        place: PlaceTy::Value(Ty::Scalar(Scalar::Bool)),
                        loan: Loan::Mut,
                    },
                ],
                vec![],
            ),
            RtOp::WriterFieldScalar { row, scalar, .. } => (
                vec![
                    RtParam::Borrow {
                        ptr: RtPtr::WriterCompact(row),
                        loan: Loan::Mut,
                    },
                    w(RtTy::Ptr(RtPtr::Token(TokenKind::Region))),
                    RtParam::Address {
                        place: PlaceTy::Value(Ty::Scalar(scalar)),
                        loan: Loan::View,
                    },
                    RtParam::Address {
                        place: PlaceTy::Value(Ty::Scalar(Scalar::Bool)),
                        loan: Loan::Mut,
                    },
                ],
                vec![],
            ),
            RtOp::WriterFieldValue { row, input, .. } => (
                vec![
                    RtParam::Borrow {
                        ptr: RtPtr::WriterCompact(row),
                        loan: Loan::Mut,
                    },
                    w(RtTy::Ptr(RtPtr::Token(TokenKind::Region))),
                    view(input),
                    RtParam::Address {
                        place: PlaceTy::Value(Ty::Scalar(Scalar::Bool)),
                        loan: Loan::Mut,
                    },
                ],
                vec![],
            ),
            RtOp::WriterFinishRecord { row, .. } => (
                vec![
                    RtParam::Own(RtPtr::WriterCompact(row)),
                    w(RtTy::Ptr(RtPtr::Token(TokenKind::Region))),
                    RtParam::Address {
                        place: PlaceTy::Value(Ty::Scalar(Scalar::Bool)),
                        loan: Loan::Mut,
                    },
                    RtParam::Address {
                        place: PlaceTy::Value(Ty::Scalar(Scalar::U64)),
                        loan: Loan::Mut,
                    },
                    RtParam::Address {
                        place: PlaceTy::Value(Ty::Scalar(Scalar::U64)),
                        loan: Loan::Mut,
                    },
                ],
                vec![],
            ),
            RtOp::DestId | RtOp::GlueMark | RtOp::StepRemaining => (vec![], vec![u64_]),
            RtOp::CompareBytes => (vec![w(rd), w(u64_), w(rd), w(u64_)], vec![i8_]),
            RtOp::MapHashBytes | RtOp::MapPlaceBytes | RtOp::MapStrongBytes => {
                (vec![w(rd), w(u64_)], vec![u64_])
            }
            RtOp::MapHashWord | RtOp::MapPlaceWord | RtOp::MapStrongWord => {
                (vec![w(u64_)], vec![u64_])
            }
            RtOp::MapHashStart | RtOp::MapStrongStart => {
                (vec![w(RtTy::Ptr(RtPtr::PlainMut(32)))], vec![])
            }
            RtOp::MapHashAddWord => (vec![w(RtTy::Ptr(RtPtr::PlainMut(32))), w(u64_)], vec![]),
            RtOp::MapHashAddBytes => (
                vec![w(RtTy::Ptr(RtPtr::PlainMut(32))), w(rd), w(u64_)],
                vec![],
            ),
            RtOp::MapHashFinish => (vec![w(RtTy::Ptr(RtPtr::PlainMut(32)))], vec![u64_]),
            RtOp::Xxh3Short => (vec![w(rd), w(u64_)], vec![u64_]),
            RtOp::Xxh3Stripes | RtOp::Xxh3Blocks => (
                vec![w(RtTy::Ptr(RtPtr::PlainMut(64))), w(rd), w(rd), w(u64_)],
                vec![],
            ),
            RtOp::Sha1Blocks | RtOp::Sha1Compress => (
                vec![w(RtTy::Ptr(RtPtr::PlainMut(20))), w(rd), w(u64_)],
                vec![],
            ),
            RtOp::ZeroBytes => (
                vec![
                    w(RtTy::Ptr(RtPtr::ZeroBytesStorage)),
                    w(RtTy::Ptr(RtPtr::ZeroBytesElement)),
                    w(u64_),
                ],
                vec![],
            ),
            RtOp::GluePush { frame } => (vec![view(frame)], vec![]),
            RtOp::GluePop { frame } => (vec![w(u64_), out(frame)], vec![bool_]),
            RtOp::GlueCut => (vec![w(u64_)], vec![]),
            RtOp::Sha256Blocks => (
                vec![w(RtTy::Ptr(RtPtr::PlainMut(32))), w(rd), w(u64_)],
                vec![],
            ),
            RtOp::Sha512Blocks => (
                vec![w(RtTy::Ptr(RtPtr::PlainMut(64))), w(rd), w(u64_)],
                vec![],
            ),
            RtOp::Crc32 | RtOp::Crc32c => (vec![w(u32_), w(rd), w(u64_)], vec![u32_]),
            RtOp::CtBarrier => (vec![w(u64_)], vec![u64_]),
            RtOp::TryAesRound => {
                let packet = w(RtTy::Ptr(RtPtr::PlainMut(16)));
                (vec![packet, packet, w(bool_)], vec![bool_])
            }
            RtOp::TryClmul => (
                vec![w(RtTy::Ptr(RtPtr::PlainMut(16))), w(u64_), w(u64_)],
                vec![bool_],
            ),
            RtOp::Crc64Nvme => (vec![w(u64_), w(rd), w(u64_)], vec![u64_]),
            RtOp::TelemetryEmit => (vec![w(u32_), w(rd), w(u64_)], vec![]),
            RtOp::TelemetryOpen => (vec![w(u64_)], vec![]),
            RtOp::TelemetryClose => (vec![w(u64_), w(u32_), w(rd), w(u64_)], vec![]),
            RtOp::TelemetryAdd => (vec![w(u32_), w(u64_)], vec![]),
            RtOp::TelemetryDrain => (
                vec![w(u64_), w(u64_), w(RtTy::Ptr(RtPtr::PlainMut(0))), w(u64_)],
                vec![u64_],
            ),
            RtOp::TelemetryCell => (vec![w(u64_), w(u64_), w(u64_)], vec![u64_]),
            RtOp::Mldsa65Verify => (
                vec![w(rd), w(u64_), w(rd), w(u64_), w(rd), w(u64_)],
                vec![u64_],
            ),
            RtOp::Argon2id => (
                vec![
                    w(rd),
                    w(u64_),
                    w(rd),
                    w(u64_),
                    w(rd),
                    w(u64_),
                    w(rd),
                    w(u64_),
                    w(u32_),
                    w(u32_),
                    w(u32_),
                    w(u64_),
                    RtParam::out(byte_carrier),
                ],
                vec![u64_, u64_, u8_],
            ),
            RtOp::FailCauses => (vec![RtParam::own(causes)], vec![]),
            RtOp::GuestExit => (vec![w(u32_)], vec![]),
            RtOp::GuestTrap => (vec![], vec![]),
            RtOp::CauseNext => (vec![w(causes)], vec![causes]),
            RtOp::CauseValue => (vec![w(causes)], vec![RtTy::Ptr(RtPtr::CauseRow)]),
            RtOp::ArgsLen => (vec![w(u64_)], vec![u64_]),
            RtOp::ArgsGet => (vec![w(u64_), w(u64_)], vec![byte_carrier]),
            RtOp::InstalledBindings { output } => (vec![out(output), w(u64_)], vec![]),
            RtOp::AdoptBindings { output } => (vec![out(output), w(u64_), w(u64_)], vec![]),
            RtOp::ReleaseBindings => (vec![w(u64_)], vec![]),
            RtOp::RunnerQuery {
                output,
                declarations,
                input,
            } => (
                vec![
                    out(output),
                    w(u64_),
                    w(u64_),
                    view(declarations),
                    view(input),
                ],
                vec![],
            ),
            RtOp::RunnerCompute { output, input } => {
                (vec![out(output), w(u64_), w(u64_), view(input)], vec![])
            }
            RtOp::RunnerGranted { output, input } => {
                (vec![out(output), w(u64_), w(u64_), take(input)], vec![])
            }
            RtOp::RunnerTransactLocal {
                output,
                draft,
                indexes,
                input,
            }
            | RtOp::RunnerTransactServe {
                output,
                draft,
                indexes,
                input,
            }
            | RtOp::RunnerTransactResume {
                output,
                draft,
                indexes,
                input,
            }
            | RtOp::RunnerTransactTrigger {
                output,
                draft,
                indexes,
                input,
            }
            | RtOp::RunnerTransactAttempt {
                output,
                draft,
                indexes,
                input,
            }
            | RtOp::RunnerFencedAttempt {
                output,
                draft,
                indexes,
                input,
            } => (
                vec![
                    out(output),
                    w(u64_),
                    w(u64_),
                    out(draft),
                    view(indexes),
                    view(input),
                ],
                vec![],
            ),
            RtOp::ByteGrant { .. } => (vec![], vec![u64_, u64_]),
            RtOp::FrontSession | RtOp::LifecycleSession | RtOp::StartupScratch => {
                (vec![], vec![u64_])
            }
            RtOp::LaunchWord | RtOp::IngressRight | RtOp::SeatRight => {
                (vec![w(u64_), w(u64_)], vec![u64_])
            }
            RtOp::SecretShare => (vec![w(u64_)], vec![u64_]),
            RtOp::FrameRecord(t) => (vec![w(u64_)], vec![record(t)]),
            RtOp::Transfer { x, r } => (
                vec![
                    take(x),
                    w(RtTy::Ptr(RtPtr::SpawnFn {
                        x,
                        r,
                        with_env: false,
                    })),
                    w(u8_),
                ],
                vec![bool_],
            ),
            RtOp::Returnable(wait) => {
                let row = wait.row().descriptor();
                let mut params = vec![w(u64_place)];
                params.extend(row.params);
                (params, row.results)
            }
            RtOp::LaunchTarget { view: v }
            | RtOp::ServingFields { view: v }
            | RtOp::PrepareFields { view: v }
            | RtOp::ClassInstallFields { view: v } => (vec![out(v)], vec![]),
            RtOp::DescribeEmit | RtOp::ClassInstallReply => (vec![w(byte_carrier)], vec![bool_]),
            RtOp::Flow(_) => (
                vec![
                    w(flow),
                    w(RtTy::Ptr(RtPtr::FlowRecord)),
                    RtParam::out(RtTy::Ptr(RtPtr::FlowRecord)),
                ],
                vec![],
            ),
            RtOp::StepRoom => (vec![w(u64_)], vec![bool_]),
            RtOp::StepPaid => (vec![w(u64_)], vec![]),
            RtOp::StepEnter => (vec![w(u64_)], vec![bool_, u64_]),
            RtOp::StepEnterClamped => (vec![w(u64_)], vec![u64_]),
            RtOp::WorkSteps => (vec![w(u64_), w(u64_), w(u64_)], vec![]),
            RtOp::StepLeave | RtOp::IsolateLeave | RtOp::Closed(_) => (vec![], vec![]),
            RtOp::StepCatch => (vec![], vec![bool_, u64_]),
            RtOp::IsolateEnter => (vec![], vec![bool_, u64_]),
            RtOp::IsolateCatch => (vec![], vec![causes]),
            RtOp::CodeBind => (
                vec![w(RtTy::Ptr(RtPtr::PackDescriptor))],
                vec![RtTy::Ptr(RtPtr::PackHandle)],
            ),
            RtOp::CodeShare => (
                vec![w(RtTy::Ptr(RtPtr::PackHandle))],
                vec![RtTy::Ptr(RtPtr::PackHandle)],
            ),
            RtOp::HeldNew { item } => (vec![take(item), w(rd), w(u64_)], vec![held, u64_]),
            RtOp::HeldTake { item } => (vec![w(held), w(rd), out(item)], vec![bool_]),
            RtOp::ResourceOrigin { item } => {
                (vec![w(RtTy::Ptr(RtPtr::ResourceNode(item)))], vec![])
            }
            RtOp::StaticString => (
                vec![w(RtTy::Ptr(RtPtr::StaticBytes)), w(u64_)],
                vec![byte_storage, u64_],
            ),
            RtOp::StaticFrozen => (vec![w(byte_storage), w(u64_)], vec![byte_storage, u64_]),
            RtOp::DataDecode {
                witness,
                bytes,
                output,
            } => {
                let mut params = vec![view(witness), view(bytes)];
                params.extend((0..9).map(|_| w(u64_)));
                params.push(out(output));
                (params, vec![])
            }
            RtOp::ReleaseStaticBytes => (vec![w(u64_)], vec![]),
            RtOp::DropStaticStrings => (
                vec![RtParam::out(RtTy::Ptr(RtPtr::StaticStringsRow)), w(u64_)],
                vec![],
            ),
            RtOp::ShareStaticFrozen => (vec![w(u64_)], vec![bool_]),
            RtOp::ByteCapacity { .. } => (vec![w(u64_)], vec![u64_]),
            RtOp::CodeSlotNew => (vec![w(u64_)], vec![RtTy::Ptr(RtPtr::PackSlot)]),
            RtOp::CodeLoad => (
                vec![
                    w(u64_),
                    // The key and entry id are read only.
                    RtParam::Borrow {
                        ptr: RtPtr::PlainMut(32),
                        loan: Loan::View,
                    },
                    RtParam::Borrow {
                        ptr: RtPtr::PlainMut(32),
                        loan: Loan::View,
                    },
                    w(RtTy::Ptr(RtPtr::StaticBytes)),
                    w(u8_),
                    w(RtTy::Ptr(RtPtr::OutPackHandle)),
                    w(u64_place),
                    w(RtTy::Ptr(RtPtr::ByteCarrier)),
                ],
                vec![u8_],
            ),
            RtOp::CodeActivate => (
                vec![
                    w(RtTy::Ptr(RtPtr::PackSlot)),
                    w(u64_),
                    w(RtTy::Ptr(RtPtr::PackHandle)),
                    w(u64_place),
                ],
                vec![u8_],
            ),
            RtOp::CodeDispatchBegin => (
                vec![w(RtTy::Ptr(RtPtr::PackSlot)), w(u64_place)],
                vec![RtTy::Ptr(RtPtr::PackEntry)],
            ),
            RtOp::CodeDispatchEnd => (vec![w(u64_)], vec![]),
            RtOp::CodeIdentity => (
                vec![w(RtTy::Ptr(RtPtr::PackHandle)), RtParam::out(byte_carrier)],
                vec![],
            ),
            RtOp::CodeRevision => (
                vec![w(RtTy::Ptr(RtPtr::PackHandle)), RtParam::out(byte_carrier)],
                vec![u8_],
            ),
            RtOp::Host(op) => op.operand_descriptor(),
        };
        RtSig { params, results }
    }
}
