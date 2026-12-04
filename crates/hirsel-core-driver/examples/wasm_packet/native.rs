//! The native reference: hirsel-core-net composed in the media adapters' order.
use super::{AES128_GCM, Answer, Packet, TLS13};
use hirsel_core_net::{
    ImportKind, ImportUse,
    packet_aead::{self, PacketError, PacketLengths},
    packet_cipher::PacketCipher,
    packet_epoch::{ImportError, Opener, Sealer},
    packet_nonce::{ReceiverNonce, SenderCounter},
    packet_protection::{Algorithm, Cipher},
    packet_schedule::{ImportProfile, Schedule, Space},
};
use std::mem::MaybeUninit;

pub(super) fn native_import(side: ImportUse, secret: &[u8]) -> Result<Schedule<()>, ImportError> {
    let profile = ImportProfile::from_case(ImportKind::Traffic, TLS13, AES128_GCM).unwrap();
    profile.import::<()>(side, Some(secret))
}

pub(super) struct NativeSealer {
    counter: SenderCounter,
    algorithm: Algorithm,
    cipher: Cipher<PacketCipher>,
}

pub(super) struct NativeOpener {
    nonce: ReceiverNonce,
    algorithm: Algorithm,
    cipher: Cipher<PacketCipher>,
}

pub(super) fn native_sealer(
    schedule: &mut Schedule<()>,
    space: u64,
    domain: u64,
    floor: u64,
) -> Result<NativeSealer, Answer> {
    native_sealer_with_room(schedule, space, domain, floor, u64::MAX)
}

pub(super) fn native_sealer_with_room(
    schedule: &mut Schedule<()>,
    space: u64,
    domain: u64,
    floor: u64,
    room: u64,
) -> Result<NativeSealer, Answer> {
    let space = Space::from_tag(space).map_err(Answer::issue)?;
    let epoch = schedule.epoch(space).map_err(Answer::issue)?;
    let Sealer {
        counter,
        algorithm,
        key,
        ..
    } = epoch
        .sealer(domain, floor, |requested| {
            if requested > room {
                Err(room)
            } else {
                Ok(((), ()))
            }
        })
        .map_err(Answer::issue)?;
    let cipher = Cipher::new(algorithm, key.expect("live send key")).unwrap();
    Ok(NativeSealer {
        counter,
        algorithm,
        cipher,
    })
}

pub(super) fn native_opener(schedule: &Schedule<()>, space: u64) -> Result<NativeOpener, Answer> {
    native_opener_with_room(schedule, space, u64::MAX)
}

pub(super) fn native_opener_with_room(
    schedule: &Schedule<()>,
    space: u64,
    room: u64,
) -> Result<NativeOpener, Answer> {
    let space = Space::from_tag(space).map_err(Answer::issue)?;
    let epoch = schedule.view_epoch(space).map_err(Answer::issue)?;
    let Opener {
        nonce,
        algorithm,
        key,
        ..
    } = epoch
        .opener(|requested| if requested > room { Err(room) } else { Ok(()) })
        .map_err(Answer::issue)?;
    let cipher = Cipher::new(algorithm, key.expect("live receive key")).unwrap();
    Ok(NativeOpener {
        nonce,
        algorithm,
        cipher,
    })
}

fn joined(p: &Packet<'_>) -> Vec<u8> {
    [p.header, p.extra].concat()
}

fn bytes(out: Vec<MaybeUninit<u8>>) -> Vec<u8> {
    // SAFETY: the cipher initialized every element before returning Ok.
    out.into_iter()
        .map(|b| unsafe { b.assume_init() })
        .collect()
}

impl NativeSealer {
    pub(super) fn seal(&mut self, seq: u64, p: &Packet<'_>, available: usize) -> (Answer, Vec<u8>) {
        let sealed = (|| {
            let nonce = self.counter.packet_nonce(seq)?;
            PacketLengths::new(p.body.len(), p.header.len(), p.extra.len())
                .check(self.algorithm)?;
            let append = packet_aead::sealed_len(p.body.len(), 16, available)?;
            let aad = joined(p);
            let mut out = vec![MaybeUninit::uninit(); append];
            self.cipher
                .seal_into(nonce, (&aad, &[]), p.body, &mut out)
                .expect("validated packet sizes");
            self.counter.commit(seq);
            Ok(bytes(out))
        })();
        match sealed {
            Ok(out) => (Answer::packet(Ok(out.len())), out),
            Err(error) => (Answer::packet(Err(error)), Vec::new()),
        }
    }
}

impl NativeOpener {
    pub(super) fn open(
        &self,
        domain: u64,
        seq: u64,
        p: &Packet<'_>,
        available: usize,
    ) -> (Answer, Vec<u8>) {
        let opened = (|| {
            let nonce = self.nonce.packet_nonce(domain, seq)?;
            let plain = p.body.len().saturating_sub(16);
            let lengths = PacketLengths::new(plain, p.header.len(), p.extra.len());
            lengths.check(self.algorithm)?;
            lengths.spare(plain, available)?;
            let aad = joined(p);
            let mut out = vec![MaybeUninit::uninit(); plain];
            self.cipher
                .open_into(nonce, (&aad, &[]), p.body, &mut out)
                .map_err(|_| PacketError::Tampered)?;
            Ok(bytes(out))
        })();
        match opened {
            Ok(out) => (Answer::packet(Ok(out.len())), out),
            Err(error) => (Answer::packet(Err(error)), Vec::new()),
        }
    }
}
