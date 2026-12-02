//! DER for a self-signed pinned P-256 identity, as in std.x509_build.
use super::{ALGORITHM_OID, CURVE, HostSigner, ObjectIdentifier};
use crate::key_wrap::{KeyFailure, p256_fixed_to_der};
use p256::pkcs8::{SubjectPublicKeyInfo, spki::AlgorithmIdentifierWithOid};
use ring::rand::{SecureRandom, SystemRandom};
use sec1::der::{
    self, DateTime, Encode, Tag, TagMode, TagNumber,
    asn1::{
        AnyRef, BitStringRef, ContextSpecific, GeneralizedTime, UintRef, UtcTime, Utf8StringRef,
    },
};
use std::time::Duration;

const ECDSA_SHA256: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.10045.4.3.2");
const COMMON_NAME: ObjectIdentifier = ObjectIdentifier::new_unwrap("2.5.4.3");

impl HostSigner {
    /// Issue an X.509 v3 leaf for peers that trust this key's SPKI pin. Both
    /// validity bounds are whole seconds since the Unix epoch.
    pub fn self_signed_certificate(
        &self,
        common_name: &str,
        not_before: u64,
        not_after: u64,
    ) -> Result<Vec<u8>, KeyFailure> {
        if common_name.is_empty() || not_before >= not_after {
            return Err(KeyFailure::Invalid);
        }
        let mut serial = [0; 20];
        SystemRandom::new()
            .fill(&mut serial)
            .map_err(|_| KeyFailure::Provider("P-256 certificate serial generation failed"))?;
        // Keep the 20-octet serial positive and nonzero (RFC 5280 §4.1.2.2).
        serial[0] = (serial[0] & 0x7f) | 0x40;

        let der_error = |_| KeyFailure::Provider("P-256 certificate DER encoding failed");
        let (body, algorithm) = certificate_body(
            &serial,
            common_name,
            not_before,
            not_after,
            self.public_key(),
        )
        .map_err(der_error)?;
        let signature = p256_fixed_to_der(&self.sign(&body)?);
        let encoded = || {
            let signature = encode(&BitStringRef::from_bytes(&signature)?)?;
            sequence(&[&body, &algorithm, &signature])
        };
        encoded().map_err(der_error)
    }
}

fn certificate_body(
    serial: &[u8],
    common_name: &str,
    not_before: u64,
    not_after: u64,
    public_key: &[u8],
) -> der::Result<(Vec<u8>, Vec<u8>)> {
    let algorithm = encode(&AlgorithmIdentifierWithOid {
        oid: ECDSA_SHA256,
        parameters: None,
    })?;
    let common_name = encode(&Utf8StringRef::new(common_name)?)?;
    let attribute = sequence(&[&encode(&COMMON_NAME)?, &common_name])?;
    let name = sequence(&[&tagged(Tag::Set, &attribute)?])?;
    let validity = sequence(&[&time(not_before)?, &time(not_after)?])?;
    let spki = encode(&SubjectPublicKeyInfo {
        algorithm: AlgorithmIdentifierWithOid {
            oid: ALGORITHM_OID,
            parameters: Some(CURVE),
        },
        subject_public_key: BitStringRef::from_bytes(public_key)?,
    })?;
    let version = ContextSpecific {
        tag_number: TagNumber(0),
        tag_mode: TagMode::Explicit,
        value: 2u8,
    };
    let body = sequence(&[
        &encode(&version)?,
        &encode(&UintRef::new(serial)?)?,
        &algorithm,
        &name,
        &validity,
        &name,
        &spki,
    ])?;
    Ok((body, algorithm))
}

fn time(seconds: u64) -> der::Result<Vec<u8>> {
    let date = DateTime::from_unix_duration(Duration::from_secs(seconds))?;
    if date.year() <= UtcTime::MAX_YEAR {
        encode(&UtcTime::from_date_time(date)?)
    } else {
        encode(&GeneralizedTime::from(date))
    }
}

fn sequence(fields: &[&[u8]]) -> der::Result<Vec<u8>> {
    tagged(Tag::Sequence, &fields.concat())
}

fn tagged(tag: Tag, bytes: &[u8]) -> der::Result<Vec<u8>> {
    encode(&AnyRef::new(tag, bytes)?)
}

fn encode(value: &impl Encode) -> der::Result<Vec<u8>> {
    let mut der = vec![0; usize::try_from(value.encoded_len()?)?];
    value.encode_to_slice(&mut der)?;
    Ok(der)
}
