use super::Host;
use super::{Machine, RtOp};

impl<'m, H: Host<'m>> Machine<'m, H> {
    /// A signature verifier's result, or `None` when `op` verifies nothing.
    pub(super) fn verify_signature(&self, op: RtOp, a: &[u64]) -> Option<bool> {
        use hirsel_core_net as net;
        let range = |index: usize| {
            let (data, len) = (a[index], a[index + 1] as usize);
            if len == 0 { &[] } else { self.get(data, len) }
        };
        let verify: fn(&[u8], &[u8], &[u8]) -> bool = match op {
            RtOp::Ed25519Verify => net::verify_ed25519,
            RtOp::P256Verify => net::verify_p256_fixed,
            RtOp::P256VerifyDer => net::verify_p256_asn1,
            RtOp::P384Verify => net::verify_p384_fixed,
            RtOp::P384VerifyDer => net::verify_p384_asn1,
            RtOp::Mldsa65Verify => net::verify_mldsa65,
            RtOp::RsaVerifyPkcs1Sha256 => {
                let (a0, a2, a4, a6) = (range(0), range(2), range(4), range(6));
                return Some(super::task_stack::on_host(|| {
                    net::verify_rsa_pkcs1_sha256(a0, a2, a4, a6)
                }));
            }
            RtOp::RsaVerifyPssSha256 => {
                let (a0, a2, a4, a6) = (range(0), range(2), range(4), range(6));
                return Some(super::task_stack::on_host(|| {
                    net::verify_rsa_pss_sha256(a0, a2, a4, a6)
                }));
            }
            _ => return None,
        };
        let (key, msg, sig) = (range(0), range(2), range(4));
        Some(super::task_stack::on_host(|| verify(key, msg, sig)))
    }
}
