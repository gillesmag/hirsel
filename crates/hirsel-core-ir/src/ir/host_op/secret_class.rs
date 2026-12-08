use super::HostOp;

impl HostOp {
    pub const fn is_secret_key(self) -> bool {
        matches!(
            self,
            Self::MlKemDraw
                | Self::SecretOfferClient
                | Self::SecretAnswerServer
                | Self::SecretFinishClient
                | Self::MlKemShared
                | Self::SecretTicketKey
                | Self::SecretTicketSeal
                | Self::SecretTicketOpen
                | Self::SecretWrap
                | Self::SecretUnwrap
                | Self::SecretSign
                | Self::SecretSignTlsServerVerify
                | Self::SecretSignKey
                | Self::SecretPublicKey
                | Self::SecretSignKeyFromSeed
                | Self::SecretKeyShare
                | Self::SecretAgree
                | Self::SecretAeadSeal
                | Self::SecretAeadOpen
                | Self::SecretRedactor
                | Self::SecretRedactorAdd
                | Self::SecretRedact
                | Self::SecretRedactFinish
                | Self::Hse1Recipient
                | Self::Hse1Open
                | Self::Hse1OpenChunk
                | Self::Hse1Seal
                | Self::Hse1SealChunk
        )
    }

    pub const fn is_secret_derivation(self) -> bool {
        matches!(
            self,
            Self::SecretDeriveHmac
                | Self::SecretDeriveDigest
                | Self::SecretDeriveBase64
                | Self::SecretDeriveHkdf
                | Self::TlsDerive
                | Self::SecretDeriveArgon2id
        )
    }

    /// The secret MAC signing and verification operations, including JWS.
    pub const fn is_secret_mac(self) -> bool {
        self.secret_mac_signs()
            || matches!(
                self,
                Self::SecretVerifyHmac
                    | Self::SecretVerifyHmacSha1
                    | Self::SecretVerifyHmacSha384
                    | Self::SecretVerifyHmacSha512
                    | Self::SecretJwsHmacVerify
            )
    }

    /// Whether a Secret MAC operation returns a tag instead of a verdict.
    pub const fn secret_mac_signs(self) -> bool {
        matches!(
            self,
            Self::SecretHmac
                | Self::SecretHmacSha1
                | Self::SecretHmacSha384
                | Self::SecretHmacSha512
                | Self::SecretJwsHmacSign
        )
    }
}
