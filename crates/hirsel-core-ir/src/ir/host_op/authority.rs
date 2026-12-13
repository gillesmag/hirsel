use super::HostOp;
use hirsel_core_ids::launch::GrantKind;

impl HostOp {
    pub const fn authority(self) -> &'static [GrantKind] {
        match self {
            Self::SecretSign | Self::SecretSignTlsServerVerify => {
                &[GrantKind::Secret, GrantKind::Random]
            }
            Self::SendSecret
            | Self::TlsAcceptWithTickets
            | Self::TlsAccept
            | Self::TlsAcceptVerified
            | Self::TlsConnectPresenting
            | Self::ScramSha256 => &[GrantKind::Net, GrantKind::Secret],
            Self::Open
            | Self::Read
            | Self::Write
            | Self::Close
            | Self::TryLock
            | Self::Unlock
            | Self::Mkdir
            | Self::Mkdtemp
            | Self::Remove
            | Self::RemoveTree
            | Self::Rename
            | Self::RenameDir
            | Self::Sync
            | Self::SyncDir
            | Self::OpenDir
            | Self::Entries
            | Self::NextEntries
            | Self::Stat
            | Self::StatFile
            | Self::ReadAt
            | Self::WriteAt
            | Self::ProvideDir
            | Self::Mkstemp
            | Self::ZeroExtension
            | Self::DirWindowsBacked
            | Self::TryLockShared
            | Self::ZeroAt => &[GrantKind::Dir],
            Self::WallMs
            | Self::MonoNs
            | Self::BootNs
            | Self::SleepUntil
            | Self::WaitUntil
            | Self::SleepUntilWall
            | Self::ProvideClock => &[GrantKind::Clock],
            Self::Stdout | Self::ProvideStdout | Self::StdoutTerminal | Self::StdoutSize => {
                &[GrantKind::Stdout]
            }
            Self::Stderr | Self::ProvideStderr | Self::StderrTerminal | Self::StderrSize => {
                &[GrantKind::Stderr]
            }
            Self::StdinRead | Self::StdinSecret | Self::StdinTerminal => &[GrantKind::Stdin],
            Self::Random
            | Self::ProvideRandom
            | Self::ProvideRandomTape
            | Self::SecretOfferClient
            | Self::SecretAnswerServer
            | Self::MlKemDraw
            | Self::SecretTicketKey
            | Self::SecretSignKey
            | Self::SecretKeyShare
            | Self::Hse1Seal => &[GrantKind::Random],
            Self::HandoverClaim | Self::HandoverAdopt => &[GrantKind::Handover, GrantKind::Net],
            Self::HandoverInspect | Self::HandoverMeta | Self::HandoverExchange => {
                &[GrantKind::Handover]
            }
            Self::Connect
            | Self::ConnectWith
            | Self::Listen
            | Self::ListenWith
            | Self::TcpSetOption
            | Self::TcpQuickAck
            | Self::TcpOptions
            | Self::TcpInfo
            | Self::ReadInfo
            | Self::WriteInfo
            | Self::Accept
            | Self::LocalAddr
            | Self::PeerAddr
            | Self::RecvBounded
            | Self::RecvStamped
            | Self::RecvReady
            | Self::SendPair
            | Self::NetNarrow
            | Self::NetNarrowCeiling
            | Self::NetPermitsConnect
            | Self::NetSplit
            | Self::TlsConnect
            | Self::NetNarrowTls
            | Self::Resolve
            | Self::NetNarrowResolve
            | Self::ProvideNet
            | Self::NetJoin
            | Self::SharedReceive
            | Self::SharedAdd
            | Self::SharedRemove
            | Self::SharedDetachReader
            | Self::SharedTake
            | Self::SharedTakeStamped
            | Self::SharedAddWriter
            | Self::SharedRemoveWriter
            | Self::SharedDetachWriter
            | Self::SharedSend
            | Self::SharedSendStamped
            | Self::SharedTxStamp
            | Self::SharedTxStampsDropped
            | Self::SharedInfo
            | Self::SharedCommit
            | Self::SharedWritable
            | Self::SharedWatch
            | Self::SharedReserve
            | Self::SharedAddCredit
            | Self::SharedCredit
            | Self::SharedForget
            | Self::UnixConnect
            | Self::UnixListen
            | Self::UnixAccept
            | Self::DatagramOpen
            | Self::DatagramBind
            | Self::DatagramConnect
            | Self::DatagramSend
            | Self::DatagramSendTo
            | Self::DatagramRecv
            | Self::UdpOpen
            | Self::UdpBind
            | Self::UdpBindGroup
            | Self::UdpRecv
            | Self::UdpTryRecv
            | Self::UdpSend
            | Self::UdpLocalAddr
            | Self::NetNarrowUnix
            | Self::NetDenials
            | Self::NetNarrowBegin
            | Self::NetNarrowEnd
            | Self::TlsHello
            | Self::TlsServerName
            | Self::TlsAlpnOffers
            | Self::TlsVerifiedName
            | Self::ScramFinalLen => &[GrantKind::Net],
            Self::AdmitModule => &[GrantKind::Compiler, GrantKind::Loader],
            Self::CompileModule
            | Self::CompilerEvaluate
            | Self::CheckLibrary
            | Self::CompilerLibraryPipe
            | Self::CompilerCheckLibraryInput
            | Self::CompilerReadSource => &[GrantKind::Compiler],
            Self::PlacesCall | Self::PlacesNarrow => &[GrantKind::Places],
            Self::HubCall => &[GrantKind::Hub],
            Self::ChildCall => &[GrantKind::ChildCall],
            Self::PlaceLinkOpen => &[GrantKind::Places, GrantKind::Net],
            Self::PlaceLinkAccept => &[GrantKind::Args],
            Self::SeedRead => &[GrantKind::Seed],
            Self::PlacesScope => &[GrantKind::Places],
            Self::CredFetch => &[GrantKind::Cred],
            Self::Stopped | Self::ProvideProcess | Self::ProcessTrigger => &[GrantKind::Process],
            Self::EnvGet | Self::EnvLen | Self::EnvName | Self::EnvNarrow => &[GrantKind::Env],
            Self::ExecSpawn
            | Self::ExecWait
            | Self::ExecSignal
            | Self::ExecResize
            | Self::ExecNarrow
            | Self::ProvideExec => &[GrantKind::Exec],
            Self::SecretSeal
            | Self::SecretNarrow
            | Self::SecretHmac
            | Self::SecretVerifyHmac
            | Self::SecretDeriveHmac
            | Self::SecretTicketSeal
            | Self::SecretTicketOpen
            | Self::Hse1Recipient
            | Self::Hse1Open
            | Self::Hse1OpenChunk
            | Self::SecretWrap
            | Self::SecretPublicKey
            | Self::SecretSignKeyFromSeed
            | Self::SecretUnwrap
            | Self::SecretAeadSeal
            | Self::SecretAeadOpen
            | Self::SecretRedactor
            | Self::SecretRedactorAdd
            | Self::SecretRedact
            | Self::SecretRedactFinish
            | Self::SecretDeriveHkdf
            | Self::TlsDerive
            | Self::SecretDeriveArgon2id
            | Self::SecretHmacSha384
            | Self::SecretHmacSha512
            | Self::SecretVerifyHmacSha384
            | Self::SecretVerifyHmacSha512
            | Self::SecretJwsHmacSign
            | Self::SecretJwsHmacVerify
            | Self::SecretHmacSha1
            | Self::SecretVerifyHmacSha1
            | Self::SecretDeriveDigest
            | Self::SecretDeriveBase64
            | Self::ScramVerify
            | Self::ScheduleImportTraffic
            | Self::ScheduleImportSrtp
            | Self::ScheduleImportSframe
            | Self::SecretFinishClient
            | Self::ScheduleTls13Pq
            | Self::ScheduleTls13
            | Self::TlsHandshakePsk
            | Self::TlsResumptionMaster
            | Self::SecretAgree
            | Self::ScheduleDtls12 => &[GrantKind::Secret],
            Self::ClockAdvance
            | Self::ClockAdvanceBoot
            | Self::ClockSetWall
            | Self::ClockIdle
            | Self::ClockIdleArmed
            | Self::PortNext
            | Self::CallWord
            | Self::CallSecret
            | Self::CallPayload
            | Self::PortReply
            | Self::PortFill
            | Self::UdpFillPackets
            | Self::CallPayloadPrefix
            | Self::ScheduleQuicInitial
            | Self::ScheduleApplication
            | Self::ScheduleKeyUpdate
            | Self::ScheduleRetire
            | Self::ScheduleFinished
            | Self::ScheduleVerifyFinished
            | Self::ScheduleSrtp
            | Self::ScheduleSpaceInfo
            | Self::ScheduleSealerPair
            | Self::ScheduleSframeSealer
            | Self::ScheduleSframeOpener
            | Self::ScheduleSframeSendOverlaps
            | Self::ScheduleSframeRatchet
            | Self::ScheduleSealer
            | Self::ScheduleOpener
            | Self::ScheduleNextOpener
            | Self::ScheduleHeaderMask
            | Self::PacketSeal
            | Self::PacketSealInto
            | Self::PacketOpen
            | Self::PacketOpenInto
            | Self::PacketMask
            | Self::MlKemShared
            | Self::PlaceLinkSend
            | Self::PlaceLinkRecv
            | Self::PlaceLinkClose
            | Self::Hse1SealChunk => &[],
        }
    }
}
