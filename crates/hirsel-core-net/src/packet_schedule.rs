//! Protocol state holds keys by direction and packet space.
use crate::{
    ImportKind, ImportUse,
    packet_epoch::{
        DirectionKeys, Epoch, ImportError, IssueError, Opener, Sealer, tls13_labels,
        traffic_profile,
    },
    packet_nonce::NonceFormat,
    packet_sframe::Sframe,
    secret_aead::AeadAlg,
    srtp_cipher::{SrtpKeys, SrtpProfile},
    tls_kdf::{
        Side, Tls13Direction, Tls13Handshake, Tls13PacketKeys, Tls13Traffic, TlsHash,
        dtls12::Dtls12Keys,
    },
};

mod snapshot;
pub use snapshot::snapshot_packet_profile;

/// Packet-number space in the order of `core.packet.Space` and tape tags.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Space {
    Initial = 0,
    Handshake = 1,
    Application = 2,
    Rtp = 3,
    Rtcp = 4,
}

impl Space {
    const ALL: [Self; 5] = [
        Self::Initial,
        Self::Handshake,
        Self::Application,
        Self::Rtp,
        Self::Rtcp,
    ];

    pub fn from_tag(tag: u64) -> Result<Self, IssueError> {
        usize::try_from(tag)
            .ok()
            .and_then(|index| Self::ALL.get(index).copied())
            .ok_or(IssueError::Invalid)
    }

    pub const fn tag(self) -> u8 {
        self as u8
    }

    const fn index(self) -> usize {
        self as usize
    }
}

#[derive(Clone, Copy)]
pub enum ImportProfile {
    Traffic(NonceFormat, AeadAlg),
    Srtp(SrtpProfile),
    /// `AES_128_GCM_SHA256_128`, `SframeSuite`'s one case.
    Sframe,
}

impl ImportProfile {
    pub fn from_case(kind: ImportKind, profile: u64, suite: u64) -> Option<Self> {
        match kind {
            ImportKind::Traffic => traffic_profile(profile, suite)
                .map(|(format, algorithm)| Self::Traffic(format, algorithm)),
            ImportKind::Srtp => SrtpProfile::from_case(profile).map(Self::Srtp),
            ImportKind::Sframe => (profile == 0 && suite == 0).then_some(Self::Sframe),
        }
    }

    pub fn import<C>(
        self,
        authority: ImportUse,
        bytes: Option<&[u8]>,
    ) -> Result<Schedule<C>, ImportError> {
        match self {
            Self::Traffic(format, algorithm) => {
                Schedule::import_traffic(format, algorithm, authority, bytes)
            }
            Self::Srtp(profile) => Schedule::import_srtp(profile, authority, bytes),
            Self::Sframe => {
                let ImportUse::Sframe(direction) = authority else {
                    return Err(ImportError::Denied);
                };
                let sframe = Sframe::import(direction, bytes).ok_or(ImportError::Invalid)?;
                Ok(Schedule {
                    spaces: std::array::from_fn(|_| None),
                    kind: Kind::Sframe(Box::new(sframe)),
                })
            }
        }
    }
}

pub struct Schedule<C> {
    spaces: [Option<Box<Epoch<C>>>; Space::ALL.len()],
    kind: Kind<C>,
}

/// Public protocol state for a schedule crossing units.
pub struct Snapshot {
    pub application: bool,
    retired: [bool; Space::ALL.len()],
    pub exported: bool,
    pub domains: Vec<(Space, u64)>,
}

impl Snapshot {
    pub fn retired_bits(&self) -> u8 {
        Space::ALL.into_iter().fold(0, |bits, space| {
            bits | (u8::from(self.retired[space.index()]) << space.tag())
        })
    }
}

enum Kind<C> {
    Fixed,
    Tls13 {
        format: NonceFormat,
        algorithm: AeadAlg,
        side: Side,
        handshake: Option<Tls13Handshake>,
        application: Option<Tls13Traffic>,
        resumption_exported: bool,
    },
    Dtls12 {
        algorithm: AeadAlg,
        local: Side,
        keys: Option<Dtls12Keys>,
        srtp_issued: bool,
    },
    TrafficImport {
        local: bool,
        traffic: Option<Tls13Direction>,
    },
    Sframe(Box<Sframe<C>>),
}

pub struct SealerPair<'a, C> {
    epochs: [&'a mut Epoch<C>; 2],
    domain: u64,
}

impl<'a, C> SealerPair<'a, C> {
    pub fn issue(self, floors: [u64; 2], charges: [(C, C); 2]) -> [Sealer<'a, C>; 2] {
        let [first, second] = self.epochs;
        let [first_charge, second_charge] = charges;
        [
            first.issue_sealer(self.domain, floors[0], first_charge),
            second.issue_sealer(self.domain, floors[1], second_charge),
        ]
    }
}

impl<C> Schedule<C> {
    pub fn single(space: Space, epoch: Epoch<C>) -> Self {
        let mut spaces = std::array::from_fn(|_| None);
        spaces[space.index()] = Some(Box::new(epoch));
        Self {
            spaces,
            kind: Kind::Fixed,
        }
    }

    pub fn tls13(
        format: NonceFormat,
        algorithm: AeadAlg,
        side: Side,
        handshake: Option<Tls13Handshake>,
    ) -> Self {
        let handshake_format = if format == NonceFormat::QuicMultipath {
            NonceFormat::Quic
        } else {
            format
        };
        let mut schedule = Self::single(
            Space::Handshake,
            Epoch::traffic(
                handshake_format,
                algorithm,
                side,
                handshake.as_ref().map(Tls13Handshake::traffic),
            ),
        );
        schedule.kind = Kind::Tls13 {
            format,
            algorithm,
            side,
            handshake,
            application: None,
            resumption_exported: false,
        };
        schedule
    }

    pub fn dtls12(epoch: u16, algorithm: AeadAlg, local: Side, keys: Option<Dtls12Keys>) -> Self {
        let packet_keys = |side| {
            keys.as_ref().map_or(DirectionKeys::Opaque, |keys| {
                DirectionKeys::Live(Tls13PacketKeys::new(keys.payload(side), keys.iv(side)))
            })
        };
        let mut schedule = Self::single(
            Space::Application,
            Epoch::new(
                NonceFormat::Dtls12 { epoch },
                algorithm,
                packet_keys(local),
                packet_keys(local.peer()),
            ),
        );
        schedule.kind = Kind::Dtls12 {
            algorithm,
            local,
            keys,
            srtp_issued: false,
        };
        schedule
    }

    pub fn check_srtp(&self) -> Result<(), IssueError> {
        match self.kind {
            Kind::Dtls12 {
                srtp_issued: false, ..
            } => Ok(()),
            Kind::Dtls12 {
                srtp_issued: true, ..
            } => Err(IssueError::Issued),
            _ => Err(IssueError::Invalid),
        }
    }

    pub fn srtp(&mut self, profile: SrtpProfile) -> Self {
        let Kind::Dtls12 {
            local,
            keys,
            srtp_issued,
            ..
        } = &mut self.kind
        else {
            unreachable!("the caller validated the parent schedule");
        };
        let directions = keys
            .as_mut()
            .map(|keys| keys.take_srtp(profile, *local).unwrap().map(Some))
            .unwrap_or([None, None]);
        *srtp_issued = true;
        Self::srtp_spaces(profile, directions, [true, true])
    }

    fn import_srtp(
        profile: SrtpProfile,
        authority: ImportUse,
        bytes: Option<&[u8]>,
    ) -> Result<Self, ImportError> {
        let sending = match authority {
            ImportUse::SrtpSend => true,
            ImportUse::SrtpReceive => false,
            _ => return Err(ImportError::Denied),
        };
        let keys = bytes
            .map(|bytes| SrtpKeys::import(profile, authority, bytes))
            .transpose()?;
        let directions = if sending { [keys, None] } else { [None, keys] };
        Ok(Self::srtp_spaces(profile, directions, [sending, !sending]))
    }

    fn srtp_spaces(
        profile: SrtpProfile,
        directions: [Option<SrtpKeys>; 2],
        permitted: [bool; 2],
    ) -> Self {
        let per_space = |keys: Option<SrtpKeys>, allowed: bool| match keys {
            Some(keys) => keys.into_spaces().map(|keys| {
                if let Some((_, payload, iv)) = keys.aead_material() {
                    DirectionKeys::Live(Tls13PacketKeys::new(payload, iv))
                } else {
                    DirectionKeys::Cm(keys)
                }
            }),
            None => std::array::from_fn(|_| {
                if allowed {
                    DirectionKeys::Opaque
                } else {
                    DirectionKeys::Missing
                }
            }),
        };
        let [tx, rx] = directions;
        let [rtp_tx, rtcp_tx] = per_space(tx, permitted[0]);
        let [rtp_rx, rtcp_rx] = per_space(rx, permitted[1]);
        let mut schedule = Self::single(
            Space::Rtp,
            Epoch::srtp(NonceFormat::SrtpRtp, profile, rtp_tx, rtp_rx),
        );
        schedule.spaces[Space::Rtcp.index()] = Some(Box::new(Epoch::srtp(
            NonceFormat::SrtpRtcp,
            profile,
            rtcp_tx,
            rtcp_rx,
        )));
        schedule
    }

    fn import_traffic(
        format: NonceFormat,
        algorithm: AeadAlg,
        authority: ImportUse,
        bytes: Option<&[u8]>,
    ) -> Result<Self, ImportError> {
        let labels = tls13_labels(format).ok_or(ImportError::Invalid)?;
        if matches!(
            authority,
            ImportUse::QuicEarlySend | ImportUse::QuicEarlyReceive
        ) {
            if format != NonceFormat::Quic {
                return Err(ImportError::Invalid);
            }
            let keys = match bytes {
                Some(secret) => Some(
                    Tls13PacketKeys::import(labels, algorithm, secret)
                        .ok_or(ImportError::Invalid)?,
                ),
                None => None,
            };
            return Ok(Self::single(
                Space::Application,
                Epoch::directional(
                    format,
                    algorithm,
                    authority == ImportUse::QuicEarlySend,
                    keys,
                ),
            ));
        }
        let local = match authority {
            ImportUse::TrafficSend => true,
            ImportUse::TrafficReceive => false,
            _ => return Err(ImportError::Denied),
        };
        let (epoch, traffic) = match bytes {
            Some(bytes) => {
                let traffic =
                    Tls13Direction::new(labels, algorithm, bytes).ok_or(ImportError::Invalid)?;
                let epoch =
                    Epoch::directional(format, algorithm, local, Some(traffic.packet_keys()));
                (epoch, Some(traffic))
            }
            None => (Epoch::directional(format, algorithm, local, None), None),
        };
        let mut schedule = Self::single(Space::Application, epoch);
        schedule.kind = Kind::TrafficImport { local, traffic };
        Ok(schedule)
    }

    pub fn epoch(&mut self, space: Space) -> Result<&mut Epoch<C>, IssueError> {
        self.spaces[space.index()]
            .as_deref_mut()
            .ok_or(IssueError::Invalid)
    }

    pub fn view_epoch(&self, space: Space) -> Result<&Epoch<C>, IssueError> {
        self.spaces[space.index()]
            .as_deref()
            .ok_or(IssueError::Invalid)
    }

    pub fn check_sealer_pair(
        &mut self,
        first: Space,
        second: Space,
        domain: u64,
    ) -> Result<SealerPair<'_, C>, IssueError> {
        if first == second {
            return Err(IssueError::Invalid);
        }
        self.view_epoch(first)?.check_sealer(domain)?;
        self.view_epoch(second)?.check_sealer(domain)?;
        let [first, second] = self
            .spaces
            .get_disjoint_mut([first.index(), second.index()])
            .unwrap();
        Ok(SealerPair {
            epochs: [
                first.as_deref_mut().unwrap(),
                second.as_deref_mut().unwrap(),
            ],
            domain,
        })
    }

    pub fn snapshot(&self) -> Snapshot {
        let mut retired = [false; Space::ALL.len()];
        let mut domains = Vec::new();
        for space in Space::ALL {
            if let Some(epoch) = &self.spaces[space.index()] {
                retired[space.index()] = epoch.retired();
                domains.extend(epoch.domains().map(|domain| (space, domain)));
            }
        }
        if let Kind::Sframe(sframe) = &self.kind {
            domains.extend(sframe.domains().map(|kid| (Space::Application, kid)));
        }
        Snapshot {
            application: [Space::Application, Space::Rtp, Space::Rtcp]
                .into_iter()
                .any(|space| self.spaces[space.index()].is_some())
                || matches!(self.kind, Kind::Sframe(_)),
            retired,
            exported: matches!(
                self.kind,
                Kind::Dtls12 {
                    srtp_issued: true,
                    ..
                } | Kind::Tls13 {
                    resumption_exported: true,
                    ..
                }
            ),
            domains,
        }
    }

    pub fn into_ledger(self) -> impl Iterator<Item = C> {
        let sframe = match self.kind {
            Kind::Sframe(sframe) => Some(sframe.into_ledger()),
            _ => None,
        };
        self.spaces
            .into_iter()
            .flatten()
            .flat_map(|epoch| epoch.into_ledger())
            .chain(sframe.into_iter().flatten())
    }

    /// The SFrame state of an `import_sframe` schedule; `Invalid` for any other.
    pub fn sframe(&self) -> Result<&Sframe<C>, IssueError> {
        match &self.kind {
            Kind::Sframe(sframe) => Ok(sframe),
            _ => Err(IssueError::Invalid),
        }
    }

    pub fn sframe_mut(&mut self) -> Result<&mut Sframe<C>, IssueError> {
        match &mut self.kind {
            Kind::Sframe(sframe) => Ok(sframe),
            _ => Err(IssueError::Invalid),
        }
    }

    pub fn check_application(&self, hash: &[u8]) -> Result<(), IssueError> {
        let Kind::Tls13 { algorithm, .. } = self.kind else {
            return Err(IssueError::Invalid);
        };
        if self.spaces[Space::Application.index()].is_some()
            || hash.len() != TlsHash::for_aead(algorithm).output_len()
        {
            return Err(IssueError::Invalid);
        }
        Ok(())
    }

    pub fn application(&mut self, hash: &[u8]) {
        let Kind::Tls13 {
            format,
            algorithm,
            side,
            handshake,
            application,
            ..
        } = &mut self.kind
        else {
            unreachable!("application admitted on a TLS 1.3 schedule")
        };
        *application = handshake
            .as_mut()
            .map(|handshake| handshake.application(hash).unwrap());
        self.spaces[Space::Application.index()] = Some(Box::new(Epoch::traffic(
            *format,
            *algorithm,
            *side,
            application.as_ref(),
        )));
    }

    pub fn check_resumption(&self, transcript: &[u8]) -> Result<(), IssueError> {
        let Kind::Tls13 {
            format,
            algorithm,
            resumption_exported,
            ..
        } = self.kind
        else {
            return Err(IssueError::Invalid);
        };
        if format == NonceFormat::Dtls13
            || self.view_epoch(Space::Application).is_err()
            || transcript.len() != TlsHash::for_aead(algorithm).output_len()
        {
            return Err(IssueError::Invalid);
        }
        if resumption_exported {
            return Err(IssueError::Issued);
        }
        Ok(())
    }

    pub fn take_resumption_master(
        &mut self,
        transcript: &[u8],
    ) -> Option<zeroize::Zeroizing<Vec<u8>>> {
        let Kind::Tls13 {
            handshake,
            resumption_exported,
            ..
        } = &mut self.kind
        else {
            unreachable!()
        };
        *resumption_exported = true;
        handshake
            .as_mut()
            .map(|hs| hs.take_resumption_master(transcript))
    }

    pub fn check_update(&self, local: bool) -> Result<(), IssueError> {
        match &self.kind {
            Kind::TrafficImport {
                local: permitted, ..
            } if local == *permitted => Ok(()),
            Kind::Tls13 { .. } if self.spaces[Space::Application.index()].is_some() => Ok(()),
            _ => Err(IssueError::Invalid),
        }
    }

    pub fn next_opener<T>(
        &self,
        admit: impl FnOnce(u64) -> Result<C, u64>,
        issue: impl FnOnce(Opener<'_, C>) -> T,
    ) -> Result<T, IssueError> {
        self.check_update(false)?;
        self.view_epoch(Space::Application)?.next_opener(
            admit,
            || match &self.kind {
                Kind::Tls13 {
                    side,
                    algorithm,
                    application,
                    ..
                } => application
                    .as_ref()
                    .map(|traffic| traffic.next_packet_keys(side.peer(), *algorithm)),
                Kind::TrafficImport { traffic, .. } => {
                    traffic.as_ref().map(Tls13Direction::next_packet_keys)
                }
                _ => unreachable!("checked receive key update"),
            },
            issue,
        )
    }

    pub fn key_update(&mut self, local: bool) -> impl Iterator<Item = C> {
        let keys = match &mut self.kind {
            Kind::Tls13 {
                side,
                algorithm,
                application,
                ..
            } => application.as_mut().map(|traffic| {
                let sending = if local { *side } else { side.peer() };
                traffic.update_packet_keys(sending, *algorithm)
            }),
            Kind::TrafficImport { traffic, .. } => traffic.as_mut().map(Tls13Direction::key_update),
            Kind::Fixed | Kind::Dtls12 { .. } | Kind::Sframe(_) => {
                unreachable!("checked key update")
            }
        };
        self.spaces[Space::Application.index()]
            .as_mut()
            .unwrap()
            .key_update(local, keys)
    }

    pub fn check_retire(&self, space: Space) -> Result<(), IssueError> {
        if space != Space::Handshake || !matches!(self.kind, Kind::Tls13 { .. }) {
            return Err(IssueError::Invalid);
        }
        if self.spaces[Space::Handshake.index()]
            .as_ref()
            .unwrap()
            .retired()
        {
            return Err(IssueError::Spent);
        }
        Ok(())
    }

    pub fn retire(&mut self) -> impl Iterator<Item = C> {
        if let Kind::Tls13 {
            handshake: Some(handshake),
            ..
        } = &mut self.kind
        {
            handshake.retire();
        }
        self.spaces[Space::Handshake.index()]
            .as_mut()
            .unwrap()
            .retire_entries()
    }

    pub fn finished_size(&self, transcript_hash: &[u8]) -> Result<usize, IssueError> {
        let (algorithm, dtls12) = match self.kind {
            Kind::Tls13 { algorithm, .. } => (algorithm, false),
            Kind::Dtls12 { algorithm, .. } => (algorithm, true),
            _ => return Err(IssueError::Invalid),
        };
        let size = TlsHash::for_aead(algorithm).output_len();
        if transcript_hash.len() != size {
            return Err(IssueError::Invalid);
        }
        if dtls12 {
            Ok(12)
        } else {
            self.check_retire(Space::Handshake)?;
            Ok(size)
        }
    }

    pub fn verify_finished(&self, of: Side, hash: &[u8], received: &[u8], size: usize) -> bool {
        use subtle::ConstantTimeEq;
        let mut computed = [0u8; 48];
        let computed = &mut computed[..size];
        self.finished(of, hash, computed);
        bool::from(computed.ct_eq(received))
    }

    pub fn finished(&self, of: Side, transcript_hash: &[u8], out: &mut [u8]) {
        match &self.kind {
            Kind::Tls13 {
                handshake: Some(handshake),
                ..
            } => {
                handshake.finished(of, transcript_hash, out).unwrap();
            }
            Kind::Dtls12 {
                keys: Some(keys), ..
            } => {
                out.copy_from_slice(&keys.finished(of, transcript_hash).unwrap());
            }
            _ => unreachable!("Finished uses a live schedule with admitted operands"),
        }
    }
}
