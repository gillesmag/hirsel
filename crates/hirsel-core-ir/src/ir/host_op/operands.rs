use super::HostOp;

impl HostOp {
    /// The operation's native operands and outcome words.
    pub(in crate::ir) fn operand_signature(self) -> (Vec<crate::ir::Param>, Vec<crate::ir::Ty>) {
        use crate::ir::{Param::Value as V, Scalar, Ty};
        let (u8_, u64_, p) = (Ty::Scalar(Scalar::U8), Ty::Scalar(Scalar::U64), Ty::Ptr);
        let u16_ = Ty::Scalar(Scalar::U16);
        let op = self;
        let outcome = vec![u64_, u8_, Ty::Scalar(Scalar::U32), u64_];
        // `TlsConnect`'s outcome words, then its 32-byte peer digest.
        let handshake = [&outcome[..], &[u64_; 4]].concat();
        match op {
            HostOp::AdmitModule | HostOp::CompilerCheckLibraryInput => {
                (vec![V(u64_), V(u64_), V(p), V(p)], outcome)
            }
            HostOp::CompilerLibraryPipe => (vec![V(u64_)], outcome),
            HostOp::CheckLibrary
            | HostOp::CompileModule
            | HostOp::CompilerEvaluate
            | HostOp::PlacesCall => (vec![V(u64_), V(p), V(p)], outcome),
            HostOp::PlacesNarrow => (vec![V(u64_), V(p), V(u64_)], outcome),
            HostOp::SeedRead => (vec![V(u64_), V(u64_), V(p)], outcome),
            HostOp::CompilerReadSource => (vec![V(u64_), V(p), V(p), V(u64_), V(p)], outcome),
            HostOp::Connect => (
                vec![
                    V(u64_),
                    V(u8_),
                    V(u64_),
                    V(u64_),
                    V(u16_),
                    V(u8_),
                    V(u64_),
                    V(u64_),
                ],
                outcome,
            ),
            HostOp::NetPermitsConnect => {
                (vec![V(u64_), V(u8_), V(u64_), V(u64_), V(u16_)], outcome)
            }
            HostOp::Listen
            | HostOp::Accept
            | HostOp::LocalAddr
            | HostOp::PeerAddr
            | HostOp::UdpBind
            | HostOp::UdpBindGroup
            | HostOp::UdpLocalAddr
            | HostOp::NetDenials => op.address_signature(),
            HostOp::UdpOpen => (
                vec![
                    V(u64_),
                    V(Ty::Scalar(Scalar::Bool)),
                    V(Ty::Scalar(Scalar::U32)),
                    V(Ty::Scalar(Scalar::U32)),
                    V(Ty::Scalar(Scalar::U32)),
                    V(Ty::Scalar(Scalar::U32)),
                ],
                outcome,
            ),
            HostOp::UdpRecv | HostOp::UdpSend => {
                (vec![V(u64_), V(p), V(p), V(u8_), V(u64_), V(u64_)], outcome)
            }
            HostOp::UdpTryRecv => (vec![V(u64_), V(p), V(p)], outcome),
            HostOp::RecvBounded => (
                vec![V(u64_), V(p), V(u64_), V(u8_), V(u64_), V(u64_)],
                outcome,
            ),
            HostOp::Resolve | HostOp::CredFetch | HostOp::UnixConnect | HostOp::SendPair => {
                (vec![V(u64_), V(p), V(p), V(u8_), V(u64_), V(u64_)], outcome)
            }
            HostOp::NetNarrowResolve => (vec![V(u64_), V(p)], outcome),
            HostOp::ExecNarrow => (
                vec![V(u64_), V(Ty::Scalar(Scalar::U32)), V(p), V(p)],
                outcome,
            ),
            HostOp::UnixListen => (vec![V(u64_), V(p), V(p), V(u16_)], outcome),
            HostOp::UnixAccept | HostOp::RecvReady | HostOp::ExecWait => {
                (vec![V(u64_), V(u8_), V(u64_), V(u64_)], outcome)
            }
            HostOp::DatagramSend | HostOp::DatagramRecv => {
                (vec![V(u64_), V(p), V(u8_), V(u64_), V(u64_)], outcome)
            }
            HostOp::DatagramSendTo => (
                vec![V(u64_), V(p), V(p), V(p), V(u8_), V(u64_), V(u64_)],
                outcome,
            ),
            HostOp::NetNarrowUnix => (vec![V(u64_), V(u8_), V(p), V(p)], outcome),
            HostOp::NetNarrowBegin | HostOp::NetNarrowEnd => (vec![V(u64_)], outcome),
            HostOp::NetNarrow => (
                vec![
                    V(u64_),
                    V(u8_),
                    V(u8_),
                    V(u64_),
                    V(u64_),
                    V(u8_),
                    V(u8_),
                    V(u16_),
                    V(u16_),
                ],
                outcome,
            ),
            HostOp::TlsConnect => (
                vec![
                    V(u64_),
                    V(u64_),
                    V(p),
                    V(u8_),
                    V(p),
                    V(p),
                    V(u8_),
                    V(u64_),
                    V(u64_),
                ],
                handshake,
            ),
            // `TlsConnect`'s operands with the chain carrier and the key's
            // designation after the roots.
            HostOp::TlsConnectPresenting => (
                vec![
                    V(u64_),
                    V(u64_),
                    V(p),
                    V(u8_),
                    V(p),
                    V(p),
                    V(u64_),
                    V(p),
                    V(u8_),
                    V(u64_),
                    V(u64_),
                ],
                handshake,
            ),
            HostOp::SendSecret => (
                vec![V(u64_), V(p), V(p), V(p), V(u8_), V(u64_), V(u64_)],
                outcome,
            ),
            HostOp::TlsHello => (vec![V(u64_), V(u8_), V(u64_), V(u64_)], outcome),
            // The Hello, the chain and ALPN carriers and the key's designation.
            HostOp::TlsAccept => (
                vec![V(u64_), V(p), V(u64_), V(p), V(u8_), V(u64_), V(u64_)],
                outcome,
            ),
            // The Net, then `TlsAccept`'s operands with the roots carrier
            // after the key; the result carries the peer digest as
            // `TlsConnect`'s does.
            HostOp::TlsAcceptVerified => (
                vec![
                    V(u64_),
                    V(u64_),
                    V(p),
                    V(u64_),
                    V(p),
                    V(p),
                    V(u8_),
                    V(u64_),
                    V(u64_),
                ],
                handshake,
            ),
            HostOp::TlsServerName | HostOp::TlsAlpnOffers | HostOp::TlsVerifiedName => {
                (vec![V(u64_)], vec![p, u8_, Ty::Scalar(Scalar::U32), u64_])
            }
            HostOp::ScramSha256 => (
                vec![
                    V(u64_),
                    V(u64_),
                    V(p),
                    V(p),
                    V(p),
                    V(p),
                    V(u8_),
                    V(u64_),
                    V(u64_),
                ],
                outcome,
            ),
            HostOp::ScramVerify | HostOp::SecretNarrow | HostOp::SecretRedactFinish => {
                (vec![V(u64_), V(p)], outcome)
            }
            HostOp::SecretTicketKey => (vec![V(u64_)], outcome),
            HostOp::SecretTicketSeal => (vec![V(u64_), V(u64_), V(p), V(p), V(p)], outcome),
            HostOp::SecretTicketOpen => (vec![V(u64_), V(p), V(p), V(p)], outcome),
            HostOp::Hse1Recipient => (vec![V(u64_), V(p)], outcome),
            // The key, the object fields and the headers.
            HostOp::Hse1Open => (vec![V(u64_), V(p), V(p)], outcome),
            // The Opening, the index, the proof and the chunk opened in place.
            HostOp::Hse1OpenChunk => (vec![V(u64_), V(u64_), V(p), V(p)], outcome),
            // The fields, the public keys, the length, the Random and the headers.
            HostOp::Hse1Seal => (vec![V(p), V(p), V(u64_), V(u64_), V(p)], outcome),
            HostOp::Hse1SealChunk => (vec![V(u64_), V(p)], outcome),
            HostOp::TlsAcceptWithTickets => (
                vec![V(u64_), V(p), V(u64_), V(p), V(p), V(u8_), V(u64_), V(u64_)],
                outcome,
            ),
            HostOp::SecretRedactor => (vec![V(u64_)], outcome),
            HostOp::SecretRedactorAdd => (vec![V(u64_), V(u64_)], outcome),
            // The caller retains the carrier, whose owned bytes are wiped on success.
            HostOp::SecretSeal => (vec![V(p), V(p)], outcome),
            HostOp::SecretDeriveHmac | HostOp::SecretDeriveBase64 => {
                (vec![V(u64_), V(p), V(p), V(p)], outcome)
            }
            HostOp::SecretDeriveDigest => (
                vec![
                    V(u64_),
                    V(Ty::Scalar(Scalar::U32)),
                    V(p),
                    V(Ty::Scalar(Scalar::U32)),
                    V(p),
                    V(p),
                ],
                outcome,
            ),
            HostOp::TlsDerive => (vec![V(u64_), V(u64_), V(u64_), V(p), V(p)], outcome),
            HostOp::SecretDeriveHkdf => (vec![V(u64_), V(p), V(p), V(u64_), V(p)], outcome),
            HostOp::SecretDeriveArgon2id => {
                let w = V(Ty::Scalar(Scalar::U32));
                (vec![V(u64_), V(p), w, w, w, V(u64_), V(p)], outcome)
            }
            HostOp::SecretHmac
            | HostOp::SecretHmacSha1
            | HostOp::SecretVerifyHmacSha1
            | HostOp::SecretVerifyHmac
            | HostOp::SecretHmacSha384
            | HostOp::SecretHmacSha512
            | HostOp::SecretVerifyHmacSha384
            | HostOp::SecretVerifyHmacSha512
            | HostOp::SecretUnwrap
            | HostOp::DatagramBind
            | HostOp::DatagramConnect
            | HostOp::ScramFinalLen
            | HostOp::SecretRedact
            | HostOp::Rename
            | HostOp::RenameDir => (vec![V(u64_), V(p), V(p)], outcome),
            HostOp::SecretJwsHmacSign | HostOp::SecretJwsHmacVerify => {
                (vec![V(u64_), V(p), V(p), V(u64_)], outcome)
            }
            HostOp::SecretSign | HostOp::SecretSignTlsServerVerify => {
                (vec![V(u64_), V(u64_), V(u64_), V(p), V(p)], outcome)
            }
            // key, alg, the Nonce (kind, Public carrier, Sealed secret and seq), aad, input, out
            HostOp::SecretAeadSeal | HostOp::SecretAeadOpen => {
                let mut args = vec![V(u64_), V(u64_), V(u8_), V(p), V(u64_), V(u64_)];
                args.extend([V(p), V(p), V(p)]);
                (args, outcome)
            }
            HostOp::NetNarrowTls => (vec![V(u64_), V(p), V(u16_), V(u16_), V(u8_), V(p)], outcome),
            HostOp::DatagramOpen
            | HostOp::NetSplit
            | HostOp::EnvLen
            | HostOp::ProvideRandom
            | HostOp::ClockIdle
            | HostOp::ClockIdleArmed
            | HostOp::ProcessTrigger
            | HostOp::ProvideDir
            | HostOp::ProvideNet
            | HostOp::ProvideExec
            | HostOp::PortNext => (vec![V(u64_)], outcome),
            HostOp::ProvideProcess => (vec![], outcome),
            HostOp::ProvideRandomTape => (vec![V(p)], outcome),
            HostOp::ProvideStdout | HostOp::ProvideStderr => (vec![V(u64_), V(u64_)], outcome),
            HostOp::StdinTerminal
            | HostOp::StdoutTerminal
            | HostOp::StderrTerminal
            | HostOp::StdoutSize
            | HostOp::StderrSize => (vec![V(u64_)], outcome),
            HostOp::ExecSignal => (vec![V(u64_), V(u8_)], outcome),
            HostOp::ExecResize => (vec![V(u64_), V(u16_), V(u16_)], outcome),
            HostOp::CallWord
            | HostOp::CallSecret
            | HostOp::NetJoin
            | HostOp::SharedRemove
            | HostOp::SharedRemoveWriter
            | HostOp::SharedForget => (vec![V(u64_), V(u64_)], outcome),
            HostOp::SharedWatch => (vec![V(u64_), V(p), V(u64_)], outcome),
            HostOp::SharedReserve => (vec![V(u64_), V(p), V(u64_), V(u64_)], outcome),
            HostOp::SharedWritable => (vec![V(u64_)], outcome),
            HostOp::SharedSend | HostOp::SharedCommit => {
                (vec![V(u64_), V(u64_), V(p), V(p)], outcome)
            }
            HostOp::SharedReceive => (vec![V(p), V(u64_)], outcome),
            HostOp::CallPayload
            | HostOp::PortFill
            | HostOp::UdpFillPackets
            | HostOp::ReadAt
            | HostOp::WriteAt
            | HostOp::SecretWrap
            | HostOp::SecretPublicKey
            | HostOp::SecretKeyShare => (vec![V(u64_), V(u64_), V(p)], outcome),
            HostOp::SecretAgree => (vec![V(u64_), V(p), V(p)], outcome),
            HostOp::SecretSignKey | HostOp::SecretSignKeyFromSeed => {
                (vec![V(u64_), V(u64_), V(p), V(p)], outcome)
            }
            HostOp::ScheduleQuicInitial => (vec![V(u64_), V(p)], outcome),
            HostOp::ScheduleImportTraffic => (vec![V(u64_); 3], outcome),
            HostOp::ScheduleTls13 => (
                vec![V(u64_), V(u64_), V(u64_), V(u64_), V(p), V(p)],
                outcome,
            ),
            HostOp::TlsHandshakePsk => (
                vec![V(u64_), V(u64_), V(u64_), V(u64_), V(p), V(p), V(u64_)],
                outcome,
            ),
            HostOp::TlsResumptionMaster | HostOp::ScheduleApplication => {
                (vec![V(u64_), V(p)], outcome)
            }
            HostOp::ScheduleKeyUpdate => (vec![V(u64_), V(Ty::Scalar(Scalar::Bool))], outcome),
            HostOp::ScheduleRetire => (vec![V(u64_); 2], outcome),
            HostOp::ScheduleImportSrtp
            | HostOp::ScheduleSrtp
            | HostOp::ScheduleImportSframe
            | HostOp::ScheduleSframeRatchet => (vec![V(u64_); 2], outcome),
            HostOp::ScheduleSframeOpener
            | HostOp::ScheduleSframeSendOverlaps
            | HostOp::SharedAdd
            | HostOp::SharedCredit
            | HostOp::SharedAddWriter => (vec![V(u64_); 3], outcome),
            HostOp::SharedTake => (vec![V(u64_), V(p)], outcome),
            HostOp::SharedAddCredit | HostOp::ScheduleSframeSealer => (vec![V(u64_); 4], outcome),
            HostOp::ScheduleFinished | HostOp::ScheduleVerifyFinished => {
                (vec![V(u64_), V(u64_), V(p), V(p)], outcome)
            }
            HostOp::ScheduleDtls12 => (
                vec![V(u64_), V(u64_), V(u16_), V(u64_), V(p), V(p), V(p), V(p)],
                outcome,
            ),
            HostOp::ScheduleSealer => (vec![V(u64_), V(u64_), V(u64_), V(u64_)], outcome),
            HostOp::ScheduleSealerPair => (vec![V(u64_); 6], outcome),
            HostOp::ScheduleNextOpener => (vec![V(u64_)], outcome),
            HostOp::ScheduleOpener | HostOp::ScheduleSpaceInfo => (vec![V(u64_); 2], outcome),
            HostOp::ScheduleHeaderMask => {
                (vec![V(u64_), V(u64_), V(Ty::Scalar(Scalar::Bool))], outcome)
            }
            HostOp::PacketSeal => (
                vec![V(u64_), V(u64_), V(p), V(u64_), V(u64_), V(p)],
                outcome,
            ),
            HostOp::PacketSealInto => (
                vec![V(u64_), V(u64_), V(p), V(u64_), V(p), V(u64_), V(p)],
                outcome,
            ),
            HostOp::PacketOpen => (
                vec![V(u64_), V(u64_), V(u64_), V(p), V(u64_), V(u64_), V(p)],
                outcome,
            ),
            HostOp::PacketOpenInto => (
                vec![
                    V(u64_),
                    V(u64_),
                    V(u64_),
                    V(p),
                    V(u64_),
                    V(u64_),
                    V(p),
                    V(p),
                ],
                outcome,
            ),
            HostOp::PacketMask => (vec![V(u64_), V(p), V(u64_), V(p)], outcome),
            HostOp::CallPayloadPrefix => (vec![V(u64_), V(u64_), V(u64_), V(p)], outcome),
            HostOp::PortReply => (vec![V(u64_); 9], outcome),
            HostOp::ProvideClock | HostOp::ClockAdvance | HostOp::ClockSetWall => {
                (vec![V(u64_), V(u64_)], outcome)
            }
            HostOp::ClockAdvanceBoot => (vec![V(u64_); 3], outcome),
            HostOp::EnvGet | HostOp::EnvName => {
                let input = if op == HostOp::EnvGet { p } else { u64_ };
                (
                    vec![V(u64_), V(input)],
                    vec![p, u8_, Ty::Scalar(Scalar::U32), u64_],
                )
            }
            HostOp::ExecSpawn => {
                let mut results = outcome;
                results.extend([u64_; 3]);
                (
                    vec![
                        V(u64_),
                        V(p),
                        V(p),
                        V(p),
                        V(p),
                        V(p),
                        V(u8_),
                        V(u16_),
                        V(u16_),
                    ],
                    results,
                )
            }
            HostOp::StdinRead | HostOp::StdinSecret => {
                (vec![V(u64_), V(p), V(u8_), V(u64_), V(u64_)], outcome)
            }
            HostOp::Open => (vec![V(u64_), V(p), V(u8_)], outcome),
            HostOp::SleepUntil | HostOp::SleepUntilWall | HostOp::WaitUntil => {
                (vec![V(u64_), V(u64_)], outcome)
            }
            HostOp::Stat | HostOp::StatFile => {
                let mut metadata = outcome;
                metadata[3] = Ty::Scalar(Scalar::I64);
                metadata.extend([u8_, u64_]);
                let params = if op == HostOp::Stat {
                    vec![V(u64_), V(p)]
                } else {
                    vec![V(u64_)]
                };
                (params, metadata)
            }
            HostOp::Close
            | HostOp::TryLock
            | HostOp::TryLockShared
            | HostOp::Unlock
            | HostOp::Sync
            | HostOp::SyncDir
            | HostOp::ZeroExtension
            | HostOp::DirWindowsBacked => (vec![V(u64_)], outcome),
            HostOp::ZeroAt => (vec![V(u64_), V(u64_), V(u64_)], outcome),
            HostOp::Random => (vec![V(u64_), V(p)], vec![]),
            HostOp::Stopped => (vec![V(u64_)], vec![]),
            HostOp::WallMs | HostOp::MonoNs | HostOp::BootNs => (vec![V(u64_)], vec![u64_]),
            _ => (vec![V(u64_), V(p)], outcome),
        }
    }
}
