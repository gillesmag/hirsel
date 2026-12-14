use super::HostOp;
use crate::ir::{PlaceTy, RtParam, RtPtr, RtTy, Scalar, TokenKind, Ty};
use hirsel_core_layout::Handle;

impl HostOp {
    pub(in crate::ir) fn operand_descriptor(self) -> (Vec<RtParam>, Vec<RtTy>) {
        let u8_ = RtTy::Scalar(Scalar::U8);
        let u16_ = RtTy::Scalar(Scalar::U16);
        let u32_ = RtTy::Scalar(Scalar::U32);
        let u64_ = RtTy::Scalar(Scalar::U64);
        let bool_ = RtTy::Scalar(Scalar::Bool);
        let bytes = RtTy::Ptr(RtPtr::ByteCarrier);
        let plain_list = RtTy::Ptr(RtPtr::CarrierOfPlain);
        let bytes_list = RtTy::Ptr(RtPtr::CarrierOfByteCarriers);
        let secret_list = RtTy::Ptr(RtPtr::CarrierOfSecrets);
        let receipt = RtTy::Ptr(RtPtr::Place(PlaceTy::Value(Ty::Scalar(Scalar::U64))));
        let sender = RtTy::Ptr(RtPtr::Token(TokenKind::Handle(Handle::Sender)));
        let conn = RtTy::Ptr(RtPtr::ConnHandle);
        let v = RtParam::word;
        let op = self;
        let outcome = vec![u64_, u8_, u32_, u64_];
        let handshake = [&outcome[..], &[u64_; 4]].concat();
        match op {
            HostOp::AdmitModule => (
                vec![
                    v(u64_),
                    v(u64_),
                    v(RtTy::Ptr(RtPtr::PlainReadBytes)),
                    v(RtTy::Ptr(RtPtr::PlainReadBytes)),
                ],
                outcome,
            ),
            HostOp::CompilerCheckLibraryInput => {
                (vec![v(u64_), v(u64_), v(bytes), v(bytes)], outcome)
            }
            HostOp::CompilerLibraryPipe => (vec![v(u64_)], outcome),
            HostOp::CheckLibrary
            | HostOp::CompileModule
            | HostOp::CompilerEvaluate
            | HostOp::PlacesCall => (vec![v(u64_), v(bytes), v(bytes)], outcome),
            HostOp::HubCall => (vec![v(u64_), v(bytes), v(u32_), v(bytes)], outcome),
            HostOp::ChildCall => (
                vec![v(u64_), v(bytes), v(u32_), v(bytes), v(u32_), v(bytes)],
                outcome,
            ),
            HostOp::PlacesNarrow => (vec![v(u64_), v(bytes), v(u64_)], outcome),
            HostOp::PlaceLinkOpen => (
                vec![v(u64_), v(u64_), v(bytes), v(bytes), v(u64_), v(bytes)],
                outcome,
            ),
            HostOp::PlaceLinkSend | HostOp::PlaceLinkRecv => (vec![v(u64_), v(bytes)], outcome),
            HostOp::PlaceLinkAccept => (vec![v(u64_), v(u64_), v(bytes)], outcome),
            HostOp::PlaceLinkClose => (vec![v(u64_), v(u64_)], outcome),
            HostOp::SeedRead => (vec![v(u64_), v(u64_), v(bytes)], outcome),
            HostOp::PlacesScope => (vec![v(u64_), v(u64_), v(bytes)], outcome),
            HostOp::CompilerReadSource => (
                vec![v(u64_), v(bytes), v(bytes), v(u64_), v(bytes)],
                outcome,
            ),
            HostOp::Connect => (
                vec![
                    v(u64_),
                    v(u8_),
                    v(u64_),
                    v(u64_),
                    v(u16_),
                    v(u8_),
                    v(u64_),
                    v(u64_),
                ],
                outcome,
            ),
            HostOp::ConnectWith => (
                vec![
                    v(u64_),
                    v(u8_),
                    v(u64_),
                    v(u64_),
                    v(u16_),
                    v(RtTy::Ptr(RtPtr::PlainReadBytes)),
                    v(u8_),
                    v(u64_),
                    v(u64_),
                ],
                outcome,
            ),
            HostOp::TcpSetOption => (vec![v(u64_), v(u8_), v(u32_), v(u32_), v(u32_)], outcome),
            HostOp::TcpQuickAck | HostOp::SharedTxStampsDropped => (vec![v(u64_)], outcome),
            HostOp::TcpOptions => (vec![v(u64_), v(RtTy::Ptr(RtPtr::PlainMut(48)))], outcome),
            HostOp::TcpInfo | HostOp::ReadInfo | HostOp::WriteInfo => {
                (vec![v(u64_), v(RtTy::Ptr(RtPtr::PlainMut(104)))], outcome)
            }
            HostOp::RecvStamped => (
                vec![
                    v(u64_),
                    v(bytes),
                    v(u64_),
                    v(u8_),
                    v(u64_),
                    v(u64_),
                    v(RtTy::Ptr(RtPtr::PlainMut(16))),
                ],
                outcome,
            ),
            HostOp::SharedTakeStamped => (
                vec![v(u64_), v(bytes), v(RtTy::Ptr(RtPtr::PlainMut(16)))],
                outcome,
            ),
            HostOp::SharedSendStamped => (vec![v(u64_), v(u64_), v(bytes), v(bytes)], outcome),
            HostOp::SharedTxStamp => (vec![v(u64_), v(RtTy::Ptr(RtPtr::PlainMut(24)))], outcome),
            HostOp::SharedInfo => (
                vec![v(u64_), v(u64_), v(RtTy::Ptr(RtPtr::PlainMut(104)))],
                outcome,
            ),
            HostOp::NetNarrowCeiling => (
                vec![v(u64_), v(u32_), v(u32_), v(u32_), v(u8_), v(u64_)],
                outcome,
            ),
            HostOp::NetPermitsConnect => {
                (vec![v(u64_), v(u8_), v(u64_), v(u64_), v(u16_)], outcome)
            }
            HostOp::Listen
            | HostOp::ListenWith
            | HostOp::Accept
            | HostOp::LocalAddr
            | HostOp::PeerAddr
            | HostOp::UdpBind
            | HostOp::UdpBindGroup
            | HostOp::UdpLocalAddr
            | HostOp::NetDenials => op.address_descriptor(),
            HostOp::UdpOpen => (
                vec![v(u64_), v(bool_), v(RtTy::Ptr(RtPtr::PlainReadBytes))],
                outcome,
            ),
            HostOp::UdpRecv | HostOp::UdpSend => (
                vec![v(u64_), v(bytes), v(plain_list), v(u8_), v(u64_), v(u64_)],
                outcome,
            ),
            HostOp::UdpTryRecv => (vec![v(u64_), v(bytes), v(plain_list)], outcome),
            HostOp::RecvBounded => (
                vec![v(u64_), v(bytes), v(u64_), v(u8_), v(u64_), v(u64_)],
                outcome,
            ),
            HostOp::Resolve => (
                vec![v(u64_), v(bytes), v(plain_list), v(u8_), v(u64_), v(u64_)],
                outcome,
            ),
            HostOp::CredFetch | HostOp::UnixConnect | HostOp::SendPair => (
                vec![v(u64_), v(bytes), v(bytes), v(u8_), v(u64_), v(u64_)],
                outcome,
            ),
            HostOp::NetNarrowResolve => (vec![v(u64_), v(bytes)], outcome),
            HostOp::ExecNarrow => (
                vec![
                    v(u64_),
                    v(u32_),
                    v(bytes),
                    v(RtTy::Ptr(RtPtr::ExecRuleArgument)),
                ],
                outcome,
            ),
            HostOp::UnixListen => (vec![v(u64_), v(bytes), v(bytes), v(u16_)], outcome),
            HostOp::UnixAccept | HostOp::RecvReady | HostOp::ExecWait => {
                (vec![v(u64_), v(u8_), v(u64_), v(u64_)], outcome)
            }
            HostOp::DatagramSend | HostOp::DatagramRecv => {
                (vec![v(u64_), v(bytes), v(u8_), v(u64_), v(u64_)], outcome)
            }
            HostOp::DatagramSendTo => (
                vec![
                    v(u64_),
                    v(bytes),
                    v(bytes),
                    v(bytes),
                    v(u8_),
                    v(u64_),
                    v(u64_),
                ],
                outcome,
            ),
            HostOp::NetNarrowUnix => (vec![v(u64_), v(u8_), v(bytes), v(bytes)], outcome),
            HostOp::NetNarrowBegin | HostOp::NetNarrowEnd => (vec![v(u64_)], outcome),
            HostOp::NetNarrow => (
                vec![
                    v(u64_),
                    v(u8_),
                    v(u8_),
                    v(u64_),
                    v(u64_),
                    v(u8_),
                    v(u8_),
                    v(u16_),
                    v(u16_),
                ],
                outcome,
            ),
            HostOp::TlsConnect => (
                vec![
                    v(u64_),
                    v(u64_),
                    v(bytes),
                    v(u8_),
                    v(bytes),
                    v(bytes_list),
                    v(u8_),
                    v(u64_),
                    v(u64_),
                    v(u16_),
                    v(receipt),
                ],
                handshake,
            ),
            HostOp::TlsConnectPresenting => (
                vec![
                    v(u64_),
                    v(u64_),
                    v(bytes),
                    v(u8_),
                    v(bytes),
                    v(bytes_list),
                    v(u64_),
                    v(bytes_list),
                    v(u8_),
                    v(u64_),
                    v(u64_),
                    v(u16_),
                    v(receipt),
                ],
                handshake,
            ),
            HostOp::SendSecret => (
                vec![
                    v(u64_),
                    v(bytes),
                    v(secret_list),
                    v(plain_list),
                    v(u8_),
                    v(u64_),
                    v(u64_),
                ],
                outcome,
            ),
            HostOp::TlsHello => (vec![v(u64_), v(u8_), v(u64_), v(u64_)], outcome),
            HostOp::TlsAccept => (
                vec![
                    v(u64_),
                    v(bytes_list),
                    v(u64_),
                    v(bytes_list),
                    v(u8_),
                    v(u64_),
                    v(u64_),
                    v(u16_),
                    v(receipt),
                ],
                outcome,
            ),
            HostOp::TlsAcceptVerified => (
                vec![
                    v(u64_),
                    v(u64_),
                    v(bytes_list),
                    v(u64_),
                    v(bytes),
                    v(u8_),
                    v(bytes),
                    v(bytes_list),
                    v(u8_),
                    v(u64_),
                    v(u64_),
                    v(u16_),
                    v(receipt),
                ],
                handshake,
            ),
            HostOp::TlsServerName | HostOp::TlsVerifiedName => {
                (vec![v(u64_)], vec![bytes, u8_, u32_, u64_])
            }
            HostOp::TlsAlpnOffers => (vec![v(u64_)], vec![bytes_list, u8_, u32_, u64_]),
            HostOp::ScramSha256 => (
                vec![
                    v(u64_),
                    v(u64_),
                    v(bytes),
                    v(bytes),
                    v(bytes),
                    v(bytes),
                    v(u8_),
                    v(u64_),
                    v(u64_),
                ],
                outcome,
            ),
            HostOp::ScramVerify | HostOp::SecretNarrow | HostOp::SecretRedactFinish => {
                (vec![v(u64_), v(bytes)], outcome)
            }
            HostOp::SecretOfferClient => (vec![v(u64_), v(u64_), v(bytes)], outcome),
            HostOp::SecretAnswerServer => (vec![v(u64_), v(bytes), v(u64_), v(bytes)], outcome),
            HostOp::SecretFinishClient => (vec![v(u64_), v(bytes)], outcome),
            HostOp::ScheduleTls13Pq => {
                (vec![v(u64_), v(u64_), v(u64_), v(u64_), v(bytes)], outcome)
            }
            HostOp::MlKemDraw => (vec![v(u64_), v(bytes)], outcome),
            HostOp::MlKemShared => (vec![v(bytes)], outcome),
            HostOp::SecretTicketKey => (vec![v(u64_)], outcome),
            HostOp::SecretTicketSeal => (
                vec![v(u64_), v(u64_), v(bytes), v(bytes), v(bytes)],
                outcome,
            ),
            HostOp::SecretTicketOpen => (vec![v(u64_), v(bytes), v(bytes), v(bytes)], outcome),
            HostOp::Hse1Recipient => (vec![v(u64_), v(bytes)], outcome),
            HostOp::Hse1Open => (vec![v(u64_), v(bytes), v(bytes)], outcome),
            HostOp::Hse1OpenChunk => (vec![v(u64_), v(u64_), v(bytes), v(bytes)], outcome),
            HostOp::Hse1Seal => (
                vec![v(bytes), v(bytes), v(u64_), v(u64_), v(bytes)],
                outcome,
            ),
            HostOp::Hse1SealChunk => (vec![v(u64_), v(bytes)], outcome),
            HostOp::TlsAcceptWithTickets => (
                vec![
                    v(u64_),
                    v(bytes_list),
                    v(u64_),
                    v(bytes_list),
                    v(secret_list),
                    v(u8_),
                    v(u64_),
                    v(u64_),
                ],
                outcome,
            ),
            HostOp::SecretRedactor => (vec![v(u64_)], outcome),
            HostOp::SecretRedactorAdd => (vec![v(u64_), v(u64_)], outcome),
            HostOp::SecretSeal => (vec![v(bytes), v(bytes)], outcome),
            HostOp::SecretDeriveHmac | HostOp::SecretDeriveBase64 => {
                (vec![v(u64_), v(bytes), v(bytes), v(bytes)], outcome)
            }
            HostOp::SecretDeriveDigest => (
                vec![v(u64_), v(u32_), v(bytes), v(u32_), v(bytes), v(bytes)],
                outcome,
            ),
            HostOp::TlsDerive => (vec![v(u64_), v(u64_), v(u64_), v(bytes), v(bytes)], outcome),
            HostOp::SecretDeriveHkdf => (
                vec![v(u64_), v(bytes), v(bytes), v(u64_), v(bytes)],
                outcome,
            ),
            HostOp::SecretDeriveArgon2id => (
                vec![
                    v(u64_),
                    v(bytes),
                    v(u32_),
                    v(u32_),
                    v(u32_),
                    v(u64_),
                    v(bytes),
                ],
                outcome,
            ),
            HostOp::SecretHmacSha1 => (
                vec![v(u64_), v(bytes), v(RtTy::Ptr(RtPtr::PlainMut(20)))],
                outcome,
            ),
            HostOp::SecretHmac => (
                vec![v(u64_), v(bytes), v(RtTy::Ptr(RtPtr::PlainMut(32)))],
                outcome,
            ),
            HostOp::SecretHmacSha384 => (
                vec![v(u64_), v(bytes), v(RtTy::Ptr(RtPtr::PlainMut(48)))],
                outcome,
            ),
            HostOp::SecretHmacSha512 => (
                vec![v(u64_), v(bytes), v(RtTy::Ptr(RtPtr::PlainMut(64)))],
                outcome,
            ),
            HostOp::SecretVerifyHmacSha1
            | HostOp::SecretVerifyHmac
            | HostOp::SecretVerifyHmacSha384
            | HostOp::SecretVerifyHmacSha512
            | HostOp::SecretUnwrap
            | HostOp::DatagramBind
            | HostOp::DatagramConnect
            | HostOp::ScramFinalLen
            | HostOp::SecretRedact
            | HostOp::Rename
            | HostOp::RenameDir => (vec![v(u64_), v(bytes), v(bytes)], outcome),
            HostOp::SecretJwsHmacSign => (
                vec![
                    v(u64_),
                    v(bytes),
                    v(RtTy::Ptr(RtPtr::PlainMut(64))),
                    v(u64_),
                ],
                outcome,
            ),
            HostOp::SecretJwsHmacVerify => (vec![v(u64_), v(bytes), v(bytes), v(u64_)], outcome),
            HostOp::SecretSign | HostOp::SecretSignTlsServerVerify => {
                (vec![v(u64_), v(u64_), v(u64_), v(bytes), v(bytes)], outcome)
            }
            HostOp::SecretAeadSeal | HostOp::SecretAeadOpen => (
                vec![
                    v(u64_),
                    v(u64_),
                    v(u8_),
                    v(bytes),
                    v(u64_),
                    v(u64_),
                    v(bytes),
                    v(bytes),
                    v(bytes),
                ],
                outcome,
            ),
            HostOp::NetNarrowTls => (
                vec![v(u64_), v(bytes), v(u16_), v(u16_), v(u8_), v(bytes)],
                outcome,
            ),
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
            | HostOp::PortNext => (vec![v(u64_)], outcome),
            HostOp::ProvideProcess => (vec![], outcome),
            HostOp::ProvideRandomTape => (vec![v(bytes)], outcome),
            HostOp::ProvideStdout | HostOp::ProvideStderr => (vec![v(u64_), v(u64_)], outcome),
            HostOp::StdinTerminal
            | HostOp::StdoutTerminal
            | HostOp::StderrTerminal
            | HostOp::StdoutSize
            | HostOp::StderrSize => (vec![v(u64_)], outcome),
            HostOp::ExecSignal => (vec![v(u64_), v(u8_)], outcome),
            HostOp::ExecResize => (vec![v(u64_), v(u16_), v(u16_)], outcome),
            HostOp::CallWord
            | HostOp::CallSecret
            | HostOp::NetJoin
            | HostOp::SharedRemove
            | HostOp::SharedRemoveWriter
            | HostOp::SharedDetachWriter
            | HostOp::SharedForget => (vec![v(u64_), v(u64_)], outcome),
            HostOp::SharedWatch => (vec![v(u64_), v(conn), v(u64_)], outcome),
            HostOp::SharedReserve => (vec![v(u64_), v(conn), v(u64_), v(u64_)], outcome),
            HostOp::SharedWritable => (vec![v(u64_)], outcome),
            HostOp::SharedSend | HostOp::SharedCommit => {
                (vec![v(u64_), v(u64_), v(bytes), v(bytes)], outcome)
            }
            HostOp::SharedReceive => (vec![v(sender), v(u64_)], outcome),
            HostOp::UdpFillPackets => (vec![v(u64_), v(u64_), v(plain_list)], outcome),
            HostOp::CallPayload
            | HostOp::PortFill
            | HostOp::ReadAt
            | HostOp::WriteAt
            | HostOp::SecretWrap
            | HostOp::SecretPublicKey
            | HostOp::SecretKeyShare => (vec![v(u64_), v(u64_), v(bytes)], outcome),
            HostOp::SecretAgree => (vec![v(u64_), v(bytes), v(bytes)], outcome),
            HostOp::SecretSignKey | HostOp::SecretSignKeyFromSeed => {
                (vec![v(u64_), v(u64_), v(bytes), v(bytes)], outcome)
            }
            HostOp::ScheduleQuicInitial => (vec![v(u64_), v(bytes)], outcome),
            HostOp::ScheduleImportTraffic => (vec![v(u64_); 3], outcome),
            HostOp::ScheduleTls13 => (
                vec![v(u64_), v(u64_), v(u64_), v(u64_), v(bytes), v(bytes)],
                outcome,
            ),
            HostOp::TlsHandshakePsk => (
                vec![
                    v(u64_),
                    v(u64_),
                    v(u64_),
                    v(u64_),
                    v(bytes),
                    v(bytes),
                    v(u64_),
                ],
                outcome,
            ),
            HostOp::TlsResumptionMaster | HostOp::ScheduleApplication => {
                (vec![v(u64_), v(bytes)], outcome)
            }
            HostOp::ScheduleKeyUpdate => (vec![v(u64_), v(bool_)], outcome),
            HostOp::ScheduleRetire => (vec![v(u64_); 2], outcome),
            HostOp::ScheduleImportSrtp
            | HostOp::ScheduleSrtp
            | HostOp::ScheduleImportSframe
            | HostOp::ScheduleSframeRatchet => (vec![v(u64_); 2], outcome),
            HostOp::ScheduleSframeOpener
            | HostOp::ScheduleSframeSendOverlaps
            | HostOp::SharedAdd
            | HostOp::SharedCredit
            | HostOp::SharedAddWriter => (vec![v(u64_); 3], outcome),
            HostOp::SharedTake => (vec![v(u64_), v(bytes)], outcome),
            HostOp::HandoverExchange => (
                vec![v(u64_), v(u8_), v(u64_), v(bytes), v(u8_), v(u64_), v(u64_)],
                outcome,
            ),
            HostOp::HandoverClaim => (
                vec![
                    v(u64_),
                    v(u64_),
                    v(u8_),
                    v(u64_),
                    v(u64_),
                    v(u8_),
                    v(u64_),
                    v(u64_),
                    v(bytes),
                ],
                outcome,
            ),
            HostOp::HandoverInspect => {
                (vec![v(u64_), v(u8_), v(u64_), v(bytes), v(bytes)], outcome)
            }
            HostOp::HandoverAdopt => (vec![v(u64_), v(u64_), v(u8_), v(u64_), v(bytes)], outcome),
            HostOp::HandoverMeta => (vec![v(u64_), v(u8_), v(u64_), v(bytes)], outcome),
            HostOp::SharedDetachReader => (vec![v(u64_), v(u64_), v(bytes)], outcome),
            HostOp::SharedAddCredit | HostOp::ScheduleSframeSealer => (vec![v(u64_); 4], outcome),
            HostOp::ScheduleFinished | HostOp::ScheduleVerifyFinished => {
                (vec![v(u64_), v(u64_), v(bytes), v(bytes)], outcome)
            }
            HostOp::ScheduleDtls12 => (
                vec![
                    v(u64_),
                    v(u64_),
                    v(u16_),
                    v(u64_),
                    v(bytes),
                    v(bytes),
                    v(bytes),
                    v(bytes),
                ],
                outcome,
            ),
            HostOp::ScheduleSealer => (vec![v(u64_); 4], outcome),
            HostOp::ScheduleSealerPair => (vec![v(u64_); 6], outcome),
            HostOp::ScheduleNextOpener => (vec![v(u64_)], outcome),
            HostOp::ScheduleOpener | HostOp::ScheduleSpaceInfo => (vec![v(u64_); 2], outcome),
            HostOp::ScheduleHeaderMask => (vec![v(u64_), v(u64_), v(bool_)], outcome),
            HostOp::PacketSeal => (
                vec![v(u64_), v(u64_), v(bytes), v(u64_), v(u64_), v(bytes)],
                outcome,
            ),
            HostOp::PacketSealInto => (
                vec![
                    v(u64_),
                    v(u64_),
                    v(bytes),
                    v(u64_),
                    v(bytes),
                    v(u64_),
                    v(bytes),
                ],
                outcome,
            ),
            HostOp::PacketOpen => (
                vec![
                    v(u64_),
                    v(u64_),
                    v(u64_),
                    v(bytes),
                    v(u64_),
                    v(u64_),
                    v(bytes),
                ],
                outcome,
            ),
            HostOp::PacketOpenInto => (
                vec![
                    v(u64_),
                    v(u64_),
                    v(u64_),
                    v(bytes),
                    v(u64_),
                    v(u64_),
                    v(bytes),
                    v(bytes),
                ],
                outcome,
            ),
            HostOp::PacketMask => (
                vec![v(u64_), v(bytes), v(u64_), v(RtTy::Ptr(RtPtr::PlainMut(5)))],
                outcome,
            ),
            HostOp::CallPayloadPrefix => (vec![v(u64_), v(u64_), v(u64_), v(bytes)], outcome),
            HostOp::PortReply => (vec![v(u64_); 9], outcome),
            HostOp::ProvideClock | HostOp::ClockAdvance | HostOp::ClockSetWall => {
                (vec![v(u64_), v(u64_)], outcome)
            }
            HostOp::ClockAdvanceBoot => (vec![v(u64_); 3], outcome),
            HostOp::EnvGet | HostOp::EnvName => {
                let input = if op == HostOp::EnvGet { bytes } else { u64_ };
                (vec![v(u64_), v(input)], vec![bytes, u8_, u32_, u64_])
            }
            HostOp::ExecSpawn => {
                let mut results = outcome;
                results.extend([u64_; 3]);
                (
                    vec![
                        v(u64_),
                        v(bytes),
                        v(bytes_list),
                        v(bytes_list),
                        v(bytes),
                        v(bytes),
                        v(u8_),
                        v(u16_),
                        v(u16_),
                    ],
                    results,
                )
            }
            HostOp::StdinRead | HostOp::StdinSecret => {
                (vec![v(u64_), v(bytes), v(u8_), v(u64_), v(u64_)], outcome)
            }
            HostOp::Open => (vec![v(u64_), v(bytes), v(u8_)], outcome),
            HostOp::SleepUntil | HostOp::SleepUntilWall | HostOp::WaitUntil => {
                (vec![v(u64_), v(u64_)], outcome)
            }
            HostOp::Stat | HostOp::StatFile => {
                let mut metadata = outcome;
                metadata[3] = RtTy::Scalar(Scalar::I64);
                metadata.extend([u8_, u64_]);
                let params = if op == HostOp::Stat {
                    vec![v(u64_), v(bytes)]
                } else {
                    vec![v(u64_)]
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
            | HostOp::DirWindowsBacked => (vec![v(u64_)], outcome),
            HostOp::ZeroAt => (vec![v(u64_), v(u64_), v(u64_)], outcome),
            HostOp::Random => (vec![v(u64_), v(bytes)], vec![]),
            HostOp::Stopped => (vec![v(u64_)], vec![]),
            HostOp::WallMs | HostOp::MonoNs | HostOp::BootNs => (vec![v(u64_)], vec![u64_]),
            _ => (vec![v(u64_), v(bytes)], outcome),
        }
    }

    pub(super) fn address_descriptor(self) -> (Vec<RtParam>, Vec<RtTy>) {
        let byte = RtTy::Scalar(Scalar::U8);
        let short = RtTy::Scalar(Scalar::U16);
        let word = RtTy::Scalar(Scalar::U32);
        let long = RtTy::Scalar(Scalar::U64);
        let v = RtParam::word;
        let mut args = vec![v(long)];
        match self {
            Self::Listen | Self::ListenWith | Self::UdpBind | Self::UdpBindGroup => {
                args.extend([v(byte), v(long), v(long), v(short)]);
                if self == Self::Listen {
                    args.push(v(short));
                } else if self == Self::ListenWith {
                    args.extend([v(short), v(RtTy::Ptr(RtPtr::PlainReadBytes))]);
                } else {
                    args.push(v(RtTy::Ptr(RtPtr::PlainReadBytes)));
                    if self == Self::UdpBindGroup {
                        args.extend([v(short), v(word), v(RtTy::Ptr(RtPtr::CarrierOfSockets))]);
                    }
                }
            }
            Self::NetDenials => args.push(v(RtTy::Ptr(RtPtr::Place(PlaceTy::Value(Ty::Scalar(
                Scalar::U64,
            )))))),
            Self::Accept => args.extend([v(byte), v(long), v(long)]),
            Self::LocalAddr | Self::PeerAddr | Self::UdpLocalAddr => {}
            _ => unreachable!("this operand table is called only for network socket operations"),
        }
        (args, vec![long, byte, word, long, byte, long, long, short])
    }
}
