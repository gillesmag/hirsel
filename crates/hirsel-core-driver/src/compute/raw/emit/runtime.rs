use super::*;

impl Code<'_> {
    pub(super) fn runtime(
        &mut self,
        op: RtOp,
        args: &[Arg],
        results: &[ValueId],
        fail: Option<BlockId>,
        site: &str,
    ) -> Result<()> {
        let registers = self.registers;
        let arg = |i: usize| match args[i] {
            Arg::Address(ptr) => registers.address(ptr),
            Arg::Value(id) => registers.value(id),
        };
        let ptr = |i, ty| format!("({ty} *)(uintptr_t){}", arg(i));
        let bytes = |i| ptr(i, "const uint8_t");
        let mut result = |i, expr: String| {
            writeln!(self.out, "{} = {expr};", registers.value(results[i])).unwrap()
        };
        match op {
            RtOp::Host(host) => {
                let symbol = crate::compute::operations::packet_symbol(host)
                    .ok_or_else(|| io::Error::other(format!("unavailable compute host operation {host:?}")))?;
                let operands = (0..args.len()).map(arg).collect::<Vec<_>>().join(", ");
                writeln!(self.out, "{{ PacketResult packet = {symbol}({operands});").unwrap();
                writeln!(self.out, "if (stopped()) return;").unwrap();
                writeln!(self.out, "if (packet.tag == PACKET_FAULT) {{ cause(1, {site}); {} }}", failure(fail)).unwrap();
                for (id, field) in results.iter().zip(["value", "tag", "code", "available"]) {
                    writeln!(self.out, "{} = packet.{field};", registers.value(*id)).unwrap();
                }
                writeln!(self.out, "}}").unwrap();
            }
            RtOp::IsolateEnter => {
                result(0, format!("isolate_enter(&{})", registers.value(results[1])));
                writeln!(self.out, "if (stopped()) return;").unwrap();
            }
            RtOp::IsolateLeave => writeln!(self.out, "close_isolation(0);").unwrap(),
            RtOp::IsolateCatch => {
                result(0, "isolate_catch()".into());
                writeln!(self.out, "if (!{}) {{ {} }}", registers.value(results[0]), failure(fail)).unwrap();
            }
            RtOp::Closed(index)
                if matches!(
                    hirsel_core_ir::CLOSED.get(usize::from(index)),
                    Some(&"code.revision" | &"unique.new")
                ) => {}
            RtOp::DestId => {
                result(0, "next_dest_id()".into());
                writeln!(self.out, "if (stopped()) return;").unwrap();
            }
            RtOp::CauseValue => result(0, arg(0)),
            RtOp::CauseNext => result(
                0,
                format!("(uintptr_t)((Cell *)(uintptr_t){})->next", arg(0)),
            ),
            RtOp::StepEnter => {
                result(0, format!("enter_steps({})", arg(0)));
                writeln!(self.out, "if (stopped()) return;").unwrap();
            }
            RtOp::StepLeave => writeln!(self.out, "leave_steps();").unwrap(),
            RtOp::StepCatch => result(0, "catch_steps()".into()),
            RtOp::WorkSteps => writeln!(
                self.out,
                "if (!work_steps({}, {}, {}, {site})) {{ {} }}",
                arg(0),
                arg(1),
                arg(2),
                failure(fail)
            )
            .unwrap(),
            RtOp::CompareBytes => {
                result(0, format!("compare_bytes({}, {}, {}, {})", arg(0), arg(1), arg(2), arg(3)));
                writeln!(self.out, "if (stopped()) return;").unwrap();
            }
            RtOp::ZeroBytes => writeln!(self.out,"if (!fits({},{})) {{ invocation.status=2; return; }} if ({}) __builtin_memset((void *)(uintptr_t){},0,{});",arg(1),arg(2),arg(2),arg(1),arg(2)).unwrap(),
            RtOp::GlueMark => result(0, "glue_mark()".into()),
            RtOp::GluePush => writeln!(
                self.out,
                "glue_push({}, {}, {}, {}); if (stopped()) return;",
                arg(0),
                arg(1),
                arg(2),
                arg(3)
            )
            .unwrap(),
            RtOp::GluePop => result(0, format!("glue_pop({})", arg(0))),
            RtOp::GlueCut => writeln!(self.out, "glue_cut({});", arg(0)).unwrap(),
            RtOp::StaticString => {
                result(0, arg(0));
                result(1, "0".into());
            }
            RtOp::StaticFrozen => {
                result(0, arg(0));
                result(1, arg(1));
            }
            RtOp::ShareStaticFrozen => result(
                0,
                format!(
                    "{} == {}ull",
                    arg(0),
                    hirsel_core_layout::FROZEN_STATIC_UNCHARGED
                ),
            ),
            RtOp::ByteCapacity { .. } => result(0, arg(0)),
            RtOp::MapHashWord | RtOp::MapStrongWord | RtOp::MapHashBytes | RtOp::MapStrongBytes => {
                let key = if matches!(op, RtOp::MapStrongWord | RtOp::MapStrongBytes) {
                    "invocation.map_strong"
                } else {
                    "invocation.map_hash"
                };
                let expr = if matches!(op, RtOp::MapHashWord | RtOp::MapStrongWord) {
                    format!("map_hash_word({key}, {})", arg(0))
                } else {
                    format!("map_hash_bytes({key}, {}, {})", bytes(0), arg(1))
                };
                result(0, expr);
            }
            RtOp::MapPlaceWord => result(0, format!("map_fold({} ^ invocation.map_fast[0], MAP_MIX)", arg(0))),
            RtOp::MapPlaceBytes => result(0, format!("map_fast_bytes({}, {})", bytes(0), arg(1))),
            RtOp::MapHashStart | RtOp::MapStrongStart => {
                let key = if op == RtOp::MapStrongStart { "map_strong" } else { "map_hash" };
                writeln!(self.out, "map_write_state({}, invocation.{key});", arg(0)).unwrap();
            }
            RtOp::MapHashAddWord | RtOp::MapHashAddBytes => {
                let state = arg(0);
                let add = if op == RtOp::MapHashAddWord {
                    format!("map_add_word(&state, {});", arg(1))
                } else {
                    format!("map_add_bytes(&state, {}, {});", bytes(1), arg(2))
                };
                writeln!(self.out, "{{ MapHash state = map_read_state({state}); {add} map_write_state({state}, state); }}").unwrap();
            }
            RtOp::MapHashFinish => result(0, format!("map_finish_stream(map_read_state({}))", arg(0))),
            RtOp::Sha256Blocks | RtOp::Sha512Blocks | RtOp::Sha1Blocks | RtOp::Sha1Compress => {
                let (kernel, word) = match op {
                    RtOp::Sha256Blocks => ("sha256_blocks", "uint32_t"),
                    RtOp::Sha512Blocks => ("sha512_blocks", "uint64_t"),
                    RtOp::Sha1Blocks => ("sha1_blocks", "uint32_t"),
                    RtOp::Sha1Compress => ("sha1_compress", "uint32_t"),
                    _ => unreachable!(),
                };
                writeln!(
                    self.out,
                    "hirsel_core_{kernel}({}, {}, {});",
                    ptr(0, word),
                    bytes(1),
                    arg(2)
                )
                .unwrap();
            }
            RtOp::Crc32c | RtOp::Crc64Nvme => {
                let kernel = if op == RtOp::Crc32c { "crc32c" } else { "crc64nvme" };
                result(0, format!("hirsel_core_{kernel}({}, {}, {})", arg(0), bytes(1), arg(2)));
            }
            RtOp::Crc32cCombine | RtOp::Crc64NvmeCombine => {
                let kernel = if op == RtOp::Crc32cCombine { "crc32c" } else { "crc64nvme" };
                result(0, format!("hirsel_core_{kernel}_combine({}, {}, {})", arg(0), arg(1), arg(2)));
            }
            RtOp::Xxh3Short => result(0, format!("hirsel_core_xxh3_short({}, {})", bytes(0), arg(1))),
            RtOp::Xxh3Stripes => writeln!(
                self.out,
                "hirsel_core_xxh3_stripes({}, {}, {}, {});",
                ptr(0, "uint64_t"),
                bytes(1),
                bytes(2),
                arg(3)
            )
            .unwrap(),
            RtOp::Argon2id => {
                writeln!(
                    self.out,
                    "if (!compute_argon2id({}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, (addr){}, {site}, &{}, &{}, &{})) {{ if (stopped()) return; {} }}",
                    arg(0), arg(1), arg(2), arg(3), arg(4), arg(5), arg(6), arg(7),
                    arg(8), arg(9), arg(10), arg(11), arg(12),
                    registers.value(results[0]),
                    registers.value(results[1]),
                    registers.value(results[2]),
                    failure(fail),
                )
                .unwrap();
            }
            RtOp::Ed25519Verify
            | RtOp::P256Verify
            | RtOp::P256VerifyDer
            | RtOp::P384Verify
            | RtOp::P384VerifyDer => {
                let kernel = match op {
                    RtOp::Ed25519Verify => "ed25519_verify",
                    RtOp::P256Verify => "p256_verify",
                    RtOp::P256VerifyDer => "p256_verify_der",
                    RtOp::P384Verify => "p384_verify",
                    RtOp::P384VerifyDer => "p384_verify_der",
                    _ => unreachable!(),
                };
                writeln!(
                    self.out,
                    "if (!check_span({}, {}) || !check_span({}, {}) || !check_span({}, {})) return;\n{} = hirsel_core_{kernel}({}, {}, {}, {}, {}, {});",
                    arg(0), arg(1), arg(2), arg(3), arg(4), arg(5),
                    registers.value(results[0]),
                    bytes(0), arg(1), bytes(2), arg(3), bytes(4), arg(5),
                )
                .unwrap();
            }
            RtOp::RsaVerifyPkcs1Sha256 | RtOp::RsaVerifyPssSha256 => {
                let kernel = if op == RtOp::RsaVerifyPkcs1Sha256 {
                    "rsa_verify_pkcs1_sha256"
                } else {
                    "rsa_verify_pss_sha256"
                };
                writeln!(
                    self.out,
                    "if (!check_span({}, {}) || !check_span({}, {}) || !check_span({}, {}) || !check_span({}, {})) return;\n{} = hirsel_core_{kernel}({}, {}, {}, {}, {}, {}, {}, {});",
                    arg(0), arg(1), arg(2), arg(3), arg(4), arg(5), arg(6), arg(7),
                    registers.value(results[0]),
                    bytes(0), arg(1), bytes(2), arg(3), bytes(4), arg(5), bytes(6), arg(7),
                )
                .unwrap();
            }
            RtOp::ResourceOrigin { .. } | RtOp::DropStaticStrings | RtOp::ReleaseStaticBytes => {}
            _ => {
                return Err(io::Error::other(format!(
                    "unavailable compute runtime symbol {op:?}"
                )));
            }
        }
        Ok(())
    }
}
