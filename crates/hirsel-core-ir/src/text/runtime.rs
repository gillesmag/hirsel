use super::{Line, R};
use crate::{RtOp, TypeId, Wait};

pub(super) fn type_args(l: &mut Line, op: &str, n: usize) -> R<Vec<TypeId>> {
    let types = l.seq("[", "]", |l| Ok(TypeId(l.id('t')?)))?;
    if types.len() == n {
        Ok(types)
    } else {
        Err(format!("`{op}` takes {n} types"))
    }
}

pub(super) fn parse_indexed_writer(name: &str, l: &mut Line, op: &str) -> R<Option<RtOp>> {
    Ok(Some(match name {
        "locator_field" => {
            let ts = type_args(l, op, 2)?;
            RtOp::LocatorField {
                input: ts[0],
                output: ts[1],
                case: l.num()?,
                field: l.num()?,
            }
        }
        "writer_case" => RtOp::WriterCase {
            row: type_args(l, op, 1)?[0],
            case: l.num()?,
        },
        "writer_field" => {
            let ts = type_args(l, op, 2)?;
            RtOp::WriterField {
                row: ts[0],
                callback: ts[1],
                case: l.num()?,
                field: l.num()?,
            }
        }
        "writer_field_value" => {
            let ts = type_args(l, op, 2)?;
            RtOp::WriterFieldValue {
                row: ts[0],
                input: ts[1],
                case: l.num()?,
                field: l.num()?,
            }
        }
        "writer_finish_record" => RtOp::WriterFinishRecord {
            row: type_args(l, op, 1)?[0],
            case: l.num()?,
        },
        name if let Some(scalar) = name
            .strip_prefix("writer_field_")
            .and_then(crate::Scalar::from_name) =>
        {
            RtOp::WriterFieldScalar {
                row: type_args(l, op, 1)?[0],
                case: l.num()?,
                field: l.num()?,
                scalar,
            }
        }
        _ => return Ok(None),
    }))
}

pub(super) fn parse_pack(
    name: &str,
    tys: &mut impl FnMut(usize) -> Result<Vec<TypeId>, String>,
) -> Result<Option<RtOp>, String> {
    Ok(Some(match name {
        "installed_bindings" => RtOp::InstalledBindings { output: tys(1)?[0] },
        "adopt_bindings" => RtOp::AdoptBindings { output: tys(1)?[0] },
        "runner_compute" => {
            let rows = tys(2)?;
            RtOp::RunnerCompute {
                output: rows[0],
                input: rows[1],
            }
        }
        "runner_granted" => {
            let rows = tys(2)?;
            RtOp::RunnerGranted {
                output: rows[0],
                input: rows[1],
            }
        }
        "runner_transact_local" => {
            let rows = tys(4)?;
            RtOp::RunnerTransactLocal {
                output: rows[0],
                draft: rows[1],
                indexes: rows[2],
                input: rows[3],
            }
        }
        "runner_transact_serve" => {
            let rows = tys(4)?;
            RtOp::RunnerTransactServe {
                output: rows[0],
                draft: rows[1],
                indexes: rows[2],
                input: rows[3],
            }
        }
        "runner_transact_resume" => {
            let rows = tys(4)?;
            RtOp::RunnerTransactResume {
                output: rows[0],
                draft: rows[1],
                indexes: rows[2],
                input: rows[3],
            }
        }
        "runner_transact_trigger" => {
            let rows = tys(4)?;
            RtOp::RunnerTransactTrigger {
                output: rows[0],
                draft: rows[1],
                indexes: rows[2],
                input: rows[3],
            }
        }
        "runner_transact_attempt" => {
            let rows = tys(4)?;
            RtOp::RunnerTransactAttempt {
                output: rows[0],
                draft: rows[1],
                indexes: rows[2],
                input: rows[3],
            }
        }
        "runner_query" => {
            let rows = tys(3)?;
            RtOp::RunnerQuery {
                output: rows[0],
                declarations: rows[1],
                input: rows[2],
            }
        }
        "runner_fenced_attempt" => {
            let rows = tys(4)?;
            RtOp::RunnerFencedAttempt {
                output: rows[0],
                draft: rows[1],
                indexes: rows[2],
                input: rows[3],
            }
        }
        "front_session" => RtOp::FrontSession,
        "ingress_right" => RtOp::IngressRight,
        "seat_right" => RtOp::SeatRight,
        "lifecycle_session" => RtOp::LifecycleSession,
        "startup_scratch" => RtOp::StartupScratch,
        "release_bindings" => RtOp::ReleaseBindings,
        "class_install_reply" => RtOp::ClassInstallReply,
        "prepare_fields" => RtOp::PrepareFields { view: tys(1)?[0] },
        "class_install_fields" => RtOp::ClassInstallFields { view: tys(1)?[0] },
        "serving_fields" => RtOp::ServingFields { view: tys(1)?[0] },
        "code_bind" => RtOp::CodeBind,
        "code_load" => RtOp::CodeLoad,
        "code_share" => RtOp::CodeShare,
        "code_slot_new" => RtOp::CodeSlotNew,
        "code_activate" => RtOp::CodeActivate,
        "code_dispatch_begin" => RtOp::CodeDispatchBegin,
        "code_dispatch_end" => RtOp::CodeDispatchEnd,
        "code_identity" => RtOp::CodeIdentity,
        "code_revision" => RtOp::CodeRevision,
        "posted_new" => RtOp::PostedNew { item: tys(1)?[0] },
        "posted_reader" => RtOp::PostedReader,
        "posted_publish" => RtOp::PostedPublish { item: tys(1)?[0] },
        "posted_read" => RtOp::PostedRead { item: tys(1)?[0] },
        "posted_read_if_newer" => RtOp::PostedReadIfNewer { item: tys(1)?[0] },
        "writer_push" => RtOp::WriterPush { input: tys(1)?[0] },
        "writer_close_sequence" => RtOp::WriterCloseSequence { row: tys(1)?[0] },
        "writer_plain_last" | "writer_plain_completed" => {
            let rows = tys(2)?;
            RtOp::WriterPlain {
                input: rows[0],
                output: rows[1],
                last: name == "writer_plain_last",
            }
        }
        "writer_close_text" => RtOp::WriterCloseText,
        name if let Some(s) = name
            .strip_prefix("writer_emit_")
            .and_then(crate::Scalar::from_name) =>
        {
            RtOp::WriterEmitLeaf(s)
        }
        "writer_append" => RtOp::WriterAppend {
            callback: tys(1)?[0],
        },
        "writer_scalar" => RtOp::WriterScalar,
        "writer_completed" => RtOp::WriterCompleted { output: tys(1)?[0] },
        "writer_last" => RtOp::WriterLast { output: tys(1)?[0] },
        name @ ("finish_builder" | "finish_trim_builder") => {
            let rows = tys(2)?;
            RtOp::FinishBuilder {
                input: rows[0],
                output: rows[1],
                trim: name == "finish_trim_builder",
            }
        }
        "build_stream" => {
            let rows = tys(2)?;
            RtOp::BuildStream {
                callback: rows[0],
                output: rows[1],
            }
        }
        "locator_element" => {
            let rows = tys(2)?;
            RtOp::LocatorElement {
                input: rows[0],
                output: rows[1],
            }
        }
        "sequence_offsets" => {
            let rows = tys(2)?;
            RtOp::SequenceOffsets {
                input: rows[0],
                output: rows[1],
            }
        }
        "clone_locator" => RtOp::CloneLocator { row: tys(1)?[0] },
        "text_copy_in" => {
            let rows = tys(2)?;
            RtOp::TextCopyIn {
                input: rows[0],
                output: rows[1],
            }
        }
        "seal_builder" => {
            let rows = tys(2)?;
            RtOp::SealBuilder {
                input: rows[0],
                output: rows[1],
            }
        }
        "freeze_span" => {
            let rows = tys(2)?;
            RtOp::FreezeSpan {
                input: rows[0],
                output: rows[1],
            }
        }
        "locator_step" => {
            let rows = tys(2)?;
            RtOp::LocatorStep {
                input: rows[0],
                output: rows[1],
            }
        }
        "seq_index_element" => {
            let rows = tys(2)?;
            RtOp::SeqIndexElement {
                input: rows[0],
                output: rows[1],
            }
        }
        "writer_emit_plain" => RtOp::WriterEmitPlain { input: tys(1)?[0] },
        "data_decode" => {
            let rows = tys(3)?;
            RtOp::DataDecode {
                witness: rows[0],
                bytes: rows[1],
                output: rows[2],
            }
        }
        "held_new" => RtOp::HeldNew { item: tys(1)?[0] },
        "held_take" => RtOp::HeldTake { item: tys(1)?[0] },
        "resource_origin" => RtOp::ResourceOrigin { item: tys(1)?[0] },
        "static_string" => RtOp::StaticString,
        "static_frozen" => RtOp::StaticFrozen,
        "root_grant" => RtOp::ByteGrant { current: false },
        "current_grant" => RtOp::ByteGrant { current: true },
        "byte_capacity" => RtOp::ByteCapacity {
            carrier: tys(1)?[0],
        },
        "share_static_frozen" => RtOp::ShareStaticFrozen,
        "drop_static_strings" => RtOp::DropStaticStrings,
        "release_static_bytes" => RtOp::ReleaseStaticBytes,
        _ => return Ok(None),
    }))
}

pub(super) fn task(name: &str) -> Option<RtOp> {
    Some(match name {
        "cancel" => RtOp::Cancel,
        "widen" => RtOp::Widen,
        "give_back" => RtOp::GiveBack,
        "channel_depth" => RtOp::ChannelDepth,
        "channel_sender" => RtOp::ChannelSender,
        "check_cancel" => RtOp::CheckCancel,
        "cores_available" => RtOp::CoresAvailable,
        "cores_split" => RtOp::CoresSplit,
        _ => return None,
    })
}

pub(super) fn step(name: &str) -> Option<RtOp> {
    Some(match name {
        "step_enter" => RtOp::StepEnter,
        "step_remaining" => RtOp::StepRemaining,
        "step_enter_clamped" => RtOp::StepEnterClamped,
        "step_leave" => RtOp::StepLeave,
        "step_catch" => RtOp::StepCatch,
        "step_paid" => RtOp::StepPaid,
        "step_room" => RtOp::StepRoom,
        "work_steps" => RtOp::WorkSteps,
        _ => return None,
    })
}

pub(super) fn telemetry(name: &str) -> Option<RtOp> {
    Some(match name {
        "telemetry_emit" => RtOp::TelemetryEmit,
        "telemetry_open" => RtOp::TelemetryOpen,
        "telemetry_close" => RtOp::TelemetryClose,
        "telemetry_add" => RtOp::TelemetryAdd,
        "telemetry_drain" => RtOp::TelemetryDrain,
        "telemetry_cell" => RtOp::TelemetryCell,
        "prof_mark" => RtOp::ProfMark,
        "prof_link" => RtOp::ProfLink,
        "prof_unit_state" => RtOp::ProfUnitState,
        "prof_count" => RtOp::ProfCount,
        _ => return None,
    })
}

pub(super) fn stop(name: &str) -> Option<RtOp> {
    Some(match name {
        "fail_causes" => RtOp::FailCauses,
        "guest_exit" => RtOp::GuestExit,
        "guest_trap" => RtOp::GuestTrap,
        _ => return None,
    })
}

pub(super) fn crypto(name: &str) -> Option<RtOp> {
    Some(match name {
        "ct_barrier" => RtOp::CtBarrier,
        "try_aes_round" => RtOp::TryAesRound,
        "try_clmul" => RtOp::TryClmul,
        "sha1_blocks" => RtOp::Sha1Blocks,
        "sha1_compress" => RtOp::Sha1Compress,
        "sha256_blocks" => RtOp::Sha256Blocks,
        "sha512_blocks" => RtOp::Sha512Blocks,
        "crc32" => RtOp::Crc32,
        "crc32c" => RtOp::Crc32c,
        "crc64nvme" => RtOp::Crc64Nvme,
        "xxh3_blocks" => RtOp::Xxh3Blocks,
        _ => return None,
    })
}

pub(super) fn verify(name: &str) -> Option<RtOp> {
    (name == "mldsa65_verify").then_some(RtOp::Mldsa65Verify)
}

pub fn rt(op: RtOp) -> String {
    match op {
        RtOp::Spawn { x, r } => format!("rt.spawn[t{}, t{}]", x.0, r.0),
        RtOp::Join { r } => format!("rt.join[t{}]", r.0),
        RtOp::TryJoin { r } => format!("rt.try_join[t{}]", r.0),
        RtOp::Cancel => "rt.cancel".into(),
        RtOp::Widen => "rt.widen".into(),
        RtOp::GiveBack => "rt.give_back".into(),
        RtOp::CheckCancel => "rt.check_cancel".into(),
        RtOp::WriterPush { input } => format!("rt.writer_push[t{}]", input.0),
        RtOp::WriterCloseSequence { row } => format!("rt.writer_close_sequence[t{}]", row.0),
        RtOp::WriterPlain {
            input,
            output,
            last,
        } => format!(
            "rt.writer_plain_{}[t{},t{}]",
            if last { "last" } else { "completed" },
            input.0,
            output.0
        ),
        RtOp::WriterCloseText => "rt.writer_close_text".into(),
        RtOp::WriterEmitLeaf(s) => format!("rt.writer_emit_{}", s.name()),
        RtOp::WriterAppend { callback } => format!("rt.writer_append[t{}]", callback.0),
        RtOp::WriterScalar => "rt.writer_scalar".into(),
        RtOp::WriterCompleted { output } => format!("rt.writer_completed[t{}]", output.0),
        RtOp::WriterLast { output } => format!("rt.writer_last[t{}]", output.0),
        RtOp::LocatorField {
            input,
            output,
            case,
            field,
        } => format!(
            "rt.locator_field[t{},t{}] {case} {field}",
            input.0, output.0
        ),
        RtOp::FinishBuilder {
            input,
            output,
            trim,
        } => {
            let name = if trim {
                "finish_trim_builder"
            } else {
                "finish_builder"
            };
            format!("rt.{name}[t{},t{}]", input.0, output.0)
        }
        RtOp::BuildStream { callback, output } => {
            format!("rt.build_stream[t{},t{}]", callback.0, output.0)
        }
        RtOp::LocatorElement { input, output } => {
            format!("rt.locator_element[t{},t{}]", input.0, output.0)
        }
        RtOp::SequenceOffsets { input, output } => {
            format!("rt.sequence_offsets[t{},t{}]", input.0, output.0)
        }
        RtOp::CloneLocator { row } => format!("rt.clone_locator[t{}]", row.0),
        RtOp::TextCopyIn { input, output } => {
            format!("rt.text_copy_in[t{},t{}]", input.0, output.0)
        }
        RtOp::SealBuilder { input, output } => {
            format!("rt.seal_builder[t{},t{}]", input.0, output.0)
        }
        RtOp::FreezeSpan { input, output } => {
            format!("rt.freeze_span[t{},t{}]", input.0, output.0)
        }
        RtOp::LocatorStep { input, output } => {
            format!("rt.locator_step[t{},t{}]", input.0, output.0)
        }
        RtOp::SeqIndexElement { input, output } => {
            format!("rt.seq_index_element[t{},t{}]", input.0, output.0)
        }
        RtOp::WriterEmitPlain { input } => format!("rt.writer_emit_plain[t{}]", input.0),
        RtOp::WriterCase { row, case } => format!("rt.writer_case[t{}] {case}", row.0),
        RtOp::WriterField {
            row,
            case,
            field,
            callback,
        } => format!("rt.writer_field[t{},t{}] {case} {field}", row.0, callback.0),
        RtOp::WriterFieldScalar {
            row,
            case,
            field,
            scalar,
        } => format!(
            "rt.writer_field_{}[t{}] {case} {field}",
            scalar.name(),
            row.0
        ),
        RtOp::WriterFieldValue {
            row,
            case,
            field,
            input,
        } => format!(
            "rt.writer_field_value[t{},t{}] {case} {field}",
            row.0, input.0
        ),
        RtOp::WriterFinishRecord { row, case } => {
            format!("rt.writer_finish_record[t{}] {case}", row.0)
        }
        RtOp::DataDecode {
            witness,
            bytes,
            output,
        } => format!("rt.data_decode[t{},t{},t{}]", witness.0, bytes.0, output.0),
        RtOp::HeldNew { item } => format!("rt.held_new[t{}]", item.0),
        RtOp::HeldTake { item } => format!("rt.held_take[t{}]", item.0),
        RtOp::ResourceOrigin { item } => format!("rt.resource_origin[t{}]", item.0),
        RtOp::StaticString => "rt.static_string".into(),
        RtOp::StaticFrozen => "rt.static_frozen".into(),
        RtOp::ByteCapacity { carrier } => format!("rt.byte_capacity[t{}]", carrier.0),
        RtOp::ShareStaticFrozen => "rt.share_static_frozen".into(),
        RtOp::DropStaticStrings => "rt.drop_static_strings".into(),
        RtOp::ReleaseStaticBytes => "rt.release_static_bytes".into(),
        RtOp::ChannelNew { item } => format!("rt.channel_new[t{}]", item.0),
        RtOp::ChannelDepth => "rt.channel_depth".into(),
        RtOp::ChannelSender => "rt.channel_sender".into(),
        RtOp::Send { item } => format!("rt.send[t{}]", item.0),
        RtOp::TrySend { item } => format!("rt.try_send[t{}]", item.0),
        RtOp::Receive { item } => format!("rt.receive[t{}]", item.0),
        RtOp::ReceiveRec { item } => format!("rt.receive_rec[t{}]", item.0),
        RtOp::ReceiveUntil { item } => format!("rt.receive_until[t{}]", item.0),
        RtOp::TryReceive { item } => format!("rt.try_receive[t{}]", item.0),
        RtOp::LatestNew { item } => format!("rt.latest_new[t{}]", item.0),
        RtOp::LatestHandle => "rt.latest_handle".into(),
        RtOp::ConnNew { item } => format!("rt.conn_new[t{}]", item.0),
        RtOp::ConnClient => "rt.conn_client".into(),
        RtOp::ConnSend { item } => format!("rt.conn_send[t{}]", item.0),
        RtOp::ConnTrySend { item } => format!("rt.conn_try_send[t{}]", item.0),
        RtOp::ConnReceive { item } => format!("rt.conn_receive[t{}]", item.0),
        RtOp::ConnTryReceive { item } => format!("rt.conn_try_receive[t{}]", item.0),
        RtOp::ConnReceiveUntil { item } => format!("rt.conn_receive_until[t{}]", item.0),
        RtOp::SpawnUnit { x, r } => format!("rt.spawn_unit[t{}, t{}]", x.0, r.0),
        RtOp::SpawnUnitOn { x, r } => format!("rt.spawn_unit_on[t{}, t{}]", x.0, r.0),
        RtOp::CoresAvailable => "rt.cores_available".into(),
        RtOp::CoresSplit => "rt.cores_split".into(),
        RtOp::LatestPublish { item } => format!("rt.latest_publish[t{}]", item.0),
        RtOp::LatestRead { item } => format!("rt.latest_read[t{}]", item.0),
        RtOp::PostedNew { item } => format!("rt.posted_new[t{}]", item.0),
        RtOp::PostedReader => "rt.posted_reader".into(),
        RtOp::PostedPublish { item } => format!("rt.posted_publish[t{}]", item.0),
        RtOp::PostedRead { item } => format!("rt.posted_read[t{}]", item.0),
        RtOp::PostedReadIfNewer { item } => format!("rt.posted_read_if_newer[t{}]", item.0),
        RtOp::SharedNew { item } => format!("rt.shared_new[t{}]", item.0),
        RtOp::SharedShare { item } => format!("rt.shared_share[t{}]", item.0),
        RtOp::SharedRelease { item } => format!("rt.shared_release[t{}]", item.0),
        RtOp::DestId => "rt.dest_id".into(),
        RtOp::CompareBytes => "rt.compare_bytes".into(),
        RtOp::MapHashBytes => "rt.map_hash_bytes".into(),
        RtOp::MapHashWord => "rt.map_hash_word".into(),
        RtOp::MapHashStart => "rt.map_hash_start".into(),
        RtOp::MapHashAddWord => "rt.map_hash_add_word".into(),
        RtOp::MapHashAddBytes => "rt.map_hash_add_bytes".into(),
        RtOp::MapHashFinish => "rt.map_hash_finish".into(),
        RtOp::MapPlaceWord => "rt.map_place_word".into(),
        RtOp::MapPlaceBytes => "rt.map_place_bytes".into(),
        RtOp::MapStrongWord => "rt.map_strong_word".into(),
        RtOp::MapStrongBytes => "rt.map_strong_bytes".into(),
        RtOp::MapStrongStart => "rt.map_strong_start".into(),
        RtOp::Xxh3Short => "rt.xxh3_short".into(),
        RtOp::Xxh3Stripes => "rt.xxh3_stripes".into(),
        RtOp::Xxh3Blocks => "rt.xxh3_blocks".into(),
        RtOp::Sha1Blocks => "rt.sha1_blocks".into(),
        RtOp::Sha1Compress => "rt.sha1_compress".into(),
        RtOp::ZeroBytes => "rt.zero_bytes".into(),
        RtOp::GlueMark => "rt.glue_mark".into(),
        RtOp::GluePush { frame } => format!("rt.glue_push[t{}]", frame.0),
        RtOp::GluePop { frame } => format!("rt.glue_pop[t{}]", frame.0),
        RtOp::GlueCut => "rt.glue_cut".into(),
        RtOp::Sha256Blocks => "rt.sha256_blocks".into(),
        RtOp::Sha512Blocks => "rt.sha512_blocks".into(),
        RtOp::Crc32 => "rt.crc32".into(),
        RtOp::Crc32c => "rt.crc32c".into(),
        RtOp::CtBarrier => "rt.ct_barrier".into(),
        RtOp::TryAesRound => "rt.try_aes_round".into(),
        RtOp::TryClmul => "rt.try_clmul".into(),
        RtOp::Crc64Nvme => "rt.crc64nvme".into(),
        RtOp::TelemetryEmit => "rt.telemetry_emit".into(),
        RtOp::TelemetryOpen => "rt.telemetry_open".into(),
        RtOp::TelemetryClose => "rt.telemetry_close".into(),
        RtOp::TelemetryAdd => "rt.telemetry_add".into(),
        RtOp::TelemetryDrain => "rt.telemetry_drain".into(),
        RtOp::TelemetryCell => "rt.telemetry_cell".into(),
        RtOp::ProfMark => "rt.prof_mark".into(),
        RtOp::ProfLink => "rt.prof_link".into(),
        RtOp::ProfUnitState => "rt.prof_unit_state".into(),
        RtOp::ProfCount => "rt.prof_count".into(),
        RtOp::Mldsa65Verify => "rt.mldsa65_verify".into(),
        RtOp::Argon2id => "rt.argon2id".into(),
        RtOp::FailCauses => "rt.fail_causes".into(),
        RtOp::GuestExit => "rt.guest_exit".into(),
        RtOp::GuestTrap => "rt.guest_trap".into(),
        RtOp::CauseNext => "rt.cause_next".into(),
        RtOp::CauseValue => "rt.cause_value".into(),
        RtOp::ArgsLen => "rt.args_len".into(),
        RtOp::ArgsGet => "rt.args_get".into(),
        RtOp::ByteGrant { current: false } => "rt.root_grant".into(),
        RtOp::ByteGrant { current: true } => "rt.current_grant".into(),
        RtOp::LaunchWord => "rt.launch_word".into(),
        RtOp::InstalledBindings { output } => format!("rt.installed_bindings[t{}]", output.0),
        RtOp::AdoptBindings { output } => format!("rt.adopt_bindings[t{}]", output.0),
        RtOp::ReleaseBindings => "rt.release_bindings".into(),
        RtOp::RunnerCompute { output, input } => {
            format!("rt.runner_compute[t{}, t{}]", output.0, input.0)
        }
        RtOp::RunnerGranted { output, input } => {
            format!("rt.runner_granted[t{}, t{}]", output.0, input.0)
        }
        RtOp::RunnerTransactLocal {
            output,
            draft,
            indexes,
            input,
        } => format!(
            "rt.runner_transact_local[t{}, t{}, t{}, t{}]",
            output.0, draft.0, indexes.0, input.0
        ),
        RtOp::RunnerTransactServe {
            output,
            draft,
            indexes,
            input,
        } => format!(
            "rt.runner_transact_serve[t{}, t{}, t{}, t{}]",
            output.0, draft.0, indexes.0, input.0
        ),
        RtOp::RunnerTransactResume {
            output,
            draft,
            indexes,
            input,
        } => format!(
            "rt.runner_transact_resume[t{}, t{}, t{}, t{}]",
            output.0, draft.0, indexes.0, input.0
        ),
        RtOp::RunnerTransactTrigger {
            output,
            draft,
            indexes,
            input,
        } => format!(
            "rt.runner_transact_trigger[t{}, t{}, t{}, t{}]",
            output.0, draft.0, indexes.0, input.0
        ),
        RtOp::RunnerTransactAttempt {
            output,
            draft,
            indexes,
            input,
        } => format!(
            "rt.runner_transact_attempt[t{}, t{}, t{}, t{}]",
            output.0, draft.0, indexes.0, input.0
        ),
        RtOp::RunnerQuery {
            output,
            declarations,
            input,
        } => {
            format!(
                "rt.runner_query[t{}, t{}, t{}]",
                output.0, declarations.0, input.0
            )
        }
        RtOp::RunnerFencedAttempt {
            output,
            draft,
            indexes,
            input,
        } => format!(
            "rt.runner_fenced_attempt[t{}, t{}, t{}, t{}]",
            output.0, draft.0, indexes.0, input.0
        ),
        RtOp::FrontSession => "rt.front_session".into(),
        RtOp::IngressRight => "rt.ingress_right".into(),
        RtOp::SeatRight => "rt.seat_right".into(),
        RtOp::LifecycleSession => "rt.lifecycle_session".into(),
        RtOp::StartupScratch => "rt.startup_scratch".into(),
        RtOp::SecretShare => "rt.secret_share".into(),
        RtOp::ClassInstallReply => "rt.class_install_reply".into(),
        RtOp::PrepareFields { view } => format!("rt.prepare_fields[t{}]", view.0),
        RtOp::ClassInstallFields { view } => format!("rt.class_install_fields[t{}]", view.0),
        RtOp::DescribeEmit => "rt.describe_emit".into(),
        RtOp::ServingFields { view } => format!("rt.serving_fields[t{}]", view.0),
        RtOp::Flow(op) => format!("rt.{}", op.name()),
        RtOp::Closed(i) => format!("rt.closed_{i}"),
        RtOp::LaunchTarget { view } => format!("rt.launch_target[t{}]", view.0),
        RtOp::Host(op) => format!("rt.{}", op.name()),
        RtOp::FrameRecord(row) => format!("rt.frame_record[t{}]", row.0),
        RtOp::Transfer { x, r } => format!("rt.transfer[t{}, t{}]", x.0, r.0),
        RtOp::Returnable(wait) => match wait {
            Wait::Host(op) => format!("rt.{}_rec", op.name()),
            Wait::Join { r } => format!("rt.join_rec[t{}]", r.0),
            Wait::ConnSend { item } => format!("rt.conn_send_rec[t{}]", item.0),
            Wait::ConnReceive { item } => format!("rt.conn_receive_rec[t{}]", item.0),
        },
        RtOp::IsolateEnter => "rt.isolate_enter".into(),
        RtOp::IsolateLeave => "rt.isolate_leave".into(),
        RtOp::IsolateCatch => "rt.isolate_catch".into(),
        RtOp::StepPaid => "rt.step_paid".into(),
        RtOp::StepRoom => "rt.step_room".into(),
        RtOp::StepEnter => "rt.step_enter".into(),
        RtOp::StepRemaining => "rt.step_remaining".into(),
        RtOp::StepEnterClamped => "rt.step_enter_clamped".into(),
        RtOp::StepLeave => "rt.step_leave".into(),
        RtOp::StepCatch => "rt.step_catch".into(),
        RtOp::WorkSteps => "rt.work_steps".into(),
        RtOp::CodeBind => "rt.code_bind".into(),
        RtOp::CodeLoad => "rt.code_load".into(),
        RtOp::CodeShare => "rt.code_share".into(),
        RtOp::CodeSlotNew => "rt.code_slot_new".into(),
        RtOp::CodeActivate => "rt.code_activate".into(),
        RtOp::CodeDispatchBegin => "rt.code_dispatch_begin".into(),
        RtOp::CodeDispatchEnd => "rt.code_dispatch_end".into(),
        RtOp::CodeIdentity => "rt.code_identity".into(),
        RtOp::CodeRevision => "rt.code_revision".into(),
    }
}
