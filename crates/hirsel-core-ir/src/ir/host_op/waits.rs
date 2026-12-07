use super::HostOp;

impl HostOp {
    /// Whether the operation waits (a cancellation point, so it can fail).
    pub const fn waits(self) -> bool {
        !self.is_media()
            && !self.is_secret_derivation()
            && !matches!(
                self,
                HostOp::WallMs
                    | HostOp::MonoNs
                    | HostOp::BootNs
                    | HostOp::Random
                    | HostOp::NetNarrow
                    | HostOp::NetPermitsConnect
                    | HostOp::NetDenials
                    | HostOp::NetNarrowBegin
                    | HostOp::NetNarrowEnd
                    | HostOp::ExecNarrow
                    | HostOp::NetNarrowTls
                    | HostOp::NetNarrowResolve
                    | HostOp::NetNarrowUnix
                    | HostOp::SecretSeal
                    | HostOp::SecretNarrow
                    | HostOp::SecretHmac
                    | HostOp::SecretHmacSha1
                    | HostOp::SecretVerifyHmacSha1
                    | HostOp::SecretHmacSha384
                    | HostOp::SecretHmacSha512
                    | HostOp::SecretVerifyHmacSha384
                    | HostOp::SecretVerifyHmacSha512
                    | HostOp::SecretJwsHmacSign
                    | HostOp::SecretJwsHmacVerify
                    | HostOp::SecretVerifyHmac
                    | HostOp::SecretTicketKey
                    | HostOp::SecretTicketSeal
                    | HostOp::SecretTicketOpen
                    | HostOp::Hse1Recipient
                    | HostOp::Hse1Open
                    | HostOp::Hse1OpenChunk
                    | HostOp::SecretWrap
                    | HostOp::SecretUnwrap
                    | HostOp::SecretSign
                    | HostOp::SecretSignTlsServerVerify
                    | HostOp::SecretSignKey
                    | HostOp::SecretSignKeyFromSeed
                    | HostOp::SecretPublicKey
                    | HostOp::SecretKeyShare
                    | HostOp::SecretAgree
                    | HostOp::SecretAeadSeal
                    | HostOp::SecretAeadOpen
                    | HostOp::SecretRedactor
                    | HostOp::SecretRedactorAdd
                    | HostOp::SecretRedact
                    | HostOp::SecretRedactFinish
                    | HostOp::NetSplit
                    | HostOp::NetJoin
                    | HostOp::ScramFinalLen
                    | HostOp::ScramVerify
                    | HostOp::EnvGet
                    | HostOp::EnvLen
                    | HostOp::EnvName
                    | HostOp::EnvNarrow
                    | HostOp::TlsServerName
                    | HostOp::TlsAlpnOffers
                    | HostOp::TlsVerifiedName
                    | HostOp::ProvideClock
                    | HostOp::ProvideRandom
                    | HostOp::ProvideRandomTape
                    | HostOp::ProvideProcess
                    | HostOp::ClockAdvance
                    | HostOp::ClockAdvanceBoot
                    | HostOp::ClockSetWall
                    | HostOp::ProcessTrigger
                    | HostOp::ProvideStdout
                    | HostOp::ProvideStderr
                    | HostOp::CallWord
                    | HostOp::CallSecret
                    | HostOp::PortReply
                    | HostOp::ProvideDir
                    | HostOp::ProvideNet
                    | HostOp::ProvideExec
                    | HostOp::PortFill
                    | HostOp::UdpFillPackets
                    | HostOp::StdinTerminal
                    | HostOp::StdoutTerminal
                    | HostOp::StderrTerminal
                    | HostOp::StdoutSize
                    | HostOp::StderrSize
                    | HostOp::SharedReceive
                    | HostOp::SharedAdd
                    | HostOp::SharedRemove
                    | HostOp::SharedTake
                    | HostOp::SharedAddWriter
                    | HostOp::SharedRemoveWriter
                    | HostOp::SharedSend
                    | HostOp::SharedCommit
                    | HostOp::SharedWritable
                    | HostOp::SharedWatch
                    | HostOp::SharedReserve
                    | HostOp::SharedAddCredit
                    | HostOp::SharedCredit
                    | HostOp::SharedForget
                    | HostOp::PlacesNarrow
                    | HostOp::SeedRead
            )
    }
}
