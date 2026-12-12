//! Value codec field types used by the generated operator bindings.
use super::{
    AssetFile, ClassCount, ClassLine, ClassRollout, EntryLine, FrontName, LifecycleEvent,
    NodeAssignment, NodeReservation, StackApproval, StackDependency, StackReceipt,
    StackRollbackRoot, StackRoot, Workload,
};
use crate::launcher::session::{Reader, Wire, Writer, get_roots, malformed, put_roots};
use hirsel_config_schema::pkg_v1::{EdgeField, EdgePolicy};
use std::io;

impl Wire for bool {
    fn put(&self, w: &mut Writer) {
        w.bool(*self);
    }

    fn get(r: &mut Reader<'_>) -> io::Result<Self> {
        r.bool()
    }
}

impl Wire for u8 {
    fn put(&self, w: &mut Writer) {
        w.0.push(*self);
    }

    fn get(r: &mut Reader<'_>) -> io::Result<Self> {
        r.u8()
    }
}

impl Wire for u32 {
    fn put(&self, w: &mut Writer) {
        w.u32(*self);
    }

    fn get(r: &mut Reader<'_>) -> io::Result<Self> {
        r.u32()
    }
}

impl Wire for u64 {
    fn put(&self, w: &mut Writer) {
        w.u64(*self);
    }

    fn get(r: &mut Reader<'_>) -> io::Result<Self> {
        r.u64()
    }
}

impl Wire for String {
    fn put(&self, w: &mut Writer) {
        w.bytes(self.as_bytes());
    }

    fn get(r: &mut Reader<'_>) -> io::Result<Self> {
        r.string()
    }
}

impl Wire for Vec<u8> {
    fn put(&self, w: &mut Writer) {
        w.bytes(self);
    }

    fn get(r: &mut Reader<'_>) -> io::Result<Self> {
        r.bytes()
    }
}

impl Wire for Vec<String> {
    fn put(&self, w: &mut Writer) {
        w.strings(self);
    }

    fn get(r: &mut Reader<'_>) -> io::Result<Self> {
        r.strings()
    }
}

/// A list the reply's own byte bound limits: one row per reservation or assigned group.
macro_rules! list {
    ($element:ty) => {
        impl Wire for Vec<$element> {
            fn put(&self, w: &mut Writer) {
                w.len(self.len());
                for entry in self {
                    entry.put(w);
                }
            }

            fn get(r: &mut Reader<'_>) -> io::Result<Self> {
                (0..r.u32()?).map(|_| <$element>::get(r)).collect()
            }
        }
    };
}
list!(u64);
list!(EdgeField);
list!(EdgePolicy);
list!(super::Front);
list!(EntryLine);
list!(FrontName);
list!(Vec<u8>);
list!(NodeReservation);
list!(NodeAssignment);
list!(super::ReaderGeneration);
list!(ClassCount);
list!(ClassLine);
list!(super::CeilingBinding);
list!(ClassRollout);
list!(AssetFile);
list!(super::Owing);
list!((crate::launcher::session::AwakeWhy, u64));

macro_rules! bounded_list {
    ($element:ty, $limit:expr) => {
        impl Wire for Vec<$element> {
            fn put(&self, w: &mut Writer) {
                w.len(self.len());
                for entry in self {
                    entry.put(w);
                }
            }

            fn get(r: &mut Reader<'_>) -> io::Result<Self> {
                let len = r.u32()?;
                if len > $limit {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "oversized observation page",
                    ));
                }
                (0..len).map(|_| <$element>::get(r)).collect()
            }
        }
    };
}
bounded_list!(LifecycleEvent, 64);
bounded_list!(Workload, 64);
bounded_list!(StackRoot, 64);
bounded_list!(StackReceipt, 64);
bounded_list!(StackRollbackRoot, 64);
bounded_list!(StackApproval, 64);
bounded_list!(StackDependency, 256);

impl Wire for Vec<[u8; 32]> {
    fn put(&self, w: &mut Writer) {
        put_roots(w, self);
    }

    fn get(r: &mut Reader<'_>) -> io::Result<Self> {
        get_roots(r)
    }
}

/// An Inline[u8, N] carries exactly N bytes, without a collection length.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InlineBytes<const N: usize>(pub [u8; N]);

impl<const N: usize> Wire for InlineBytes<N> {
    fn put(&self, w: &mut Writer) {
        w.0.extend_from_slice(&self.0);
    }

    fn get(r: &mut Reader<'_>) -> io::Result<Self> {
        let mut bytes = [0; N];
        for byte in &mut bytes {
            *byte = r.u8()?;
        }
        Ok(Self(bytes))
    }
}

impl Wire for [u8; 32] {
    fn put(&self, w: &mut Writer) {
        w.bytes(self);
    }

    fn get(r: &mut Reader<'_>) -> io::Result<Self> {
        <[u8; 32]>::try_from(r.bytes()?).map_err(|_| malformed("a class template is 32 bytes"))
    }
}

impl<T: Wire> Wire for Option<T> {
    fn put(&self, w: &mut Writer) {
        w.option(self, |w, value| value.put(w));
    }

    fn get(r: &mut Reader<'_>) -> io::Result<Self> {
        r.option(T::get)
    }
}

// A tuple: its components' bytes in order (core/std/api/codec.md).
impl<A: Wire, B: Wire> Wire for (A, B) {
    fn put(&self, w: &mut Writer) {
        self.0.put(w);
        self.1.put(w);
    }

    fn get(r: &mut Reader<'_>) -> io::Result<Self> {
        Ok((A::get(r)?, B::get(r)?))
    }
}

impl<A: Wire, B: Wire, C: Wire> Wire for (A, B, C) {
    fn put(&self, w: &mut Writer) {
        self.0.put(w);
        self.1.put(w);
        self.2.put(w);
    }

    fn get(r: &mut Reader<'_>) -> io::Result<Self> {
        Ok((A::get(r)?, B::get(r)?, C::get(r)?))
    }
}

// A Store head claim (`store.Claim`): its epoch, then its holder bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoreClaim {
    pub epoch: u64,
    pub holder: Vec<u8>,
}

impl Wire for StoreClaim {
    fn put(&self, w: &mut Writer) {
        self.epoch.put(w);
        self.holder.put(w);
    }

    fn get(r: &mut Reader<'_>) -> io::Result<Self> {
        Ok(Self {
            epoch: u64::get(r)?,
            holder: Vec::get(r)?,
        })
    }
}

impl<T: Wire> Wire for Box<T> {
    fn put(&self, w: &mut Writer) {
        self.as_ref().put(w);
    }

    fn get(r: &mut Reader<'_>) -> io::Result<Self> {
        T::get(r).map(Box::new)
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Forward, Front, FrontName};
    use crate::launcher::session::Wire;
    use hirsel_config_schema::pkg_v1::{EdgeField, EdgePeer, EdgePolicy, EdgeRate, Exposure};
    use std::io;

    fn put_u32(out: &mut Vec<u8>, value: u32) {
        out.extend_from_slice(&value.to_le_bytes());
    }

    fn put_u64(out: &mut Vec<u8>, value: u64) {
        out.extend_from_slice(&value.to_le_bytes());
    }

    fn put_str(out: &mut Vec<u8>, text: &str) {
        put_u32(out, text.len() as u32);
        out.extend_from_slice(text.as_bytes());
    }

    fn put_opt<T>(out: &mut Vec<u8>, value: &Option<T>, f: impl FnOnce(&mut Vec<u8>, &T)) {
        match value {
            None => put_u32(out, 0),
            Some(inner) => {
                put_u32(out, 1);
                f(out, inner);
            }
        }
    }

    fn oracle_field(field: &EdgeField) -> Vec<u8> {
        let mut out = Vec::new();
        put_str(&mut out, &field.name);
        put_str(&mut out, &field.value);
        out
    }

    fn oracle_peer(peer: &EdgePeer) -> Vec<u8> {
        let mut out = Vec::new();
        put_u32(&mut out, peer.cidrs.len() as u32);
        for cidr in &peer.cidrs {
            put_str(&mut out, cidr);
        }
        put_str(&mut out, &peer.header);
        out
    }

    fn oracle_rate(rate: &EdgeRate) -> Vec<u8> {
        let mut out = Vec::new();
        put_u64(&mut out, rate.requests);
        put_u64(&mut out, rate.window_ms);
        put_u64(&mut out, rate.burst);
        put_u64(&mut out, rate.clients_max);
        out
    }

    fn oracle_policy(policy: &EdgePolicy) -> Vec<u8> {
        let mut out = Vec::new();
        put_opt(&mut out, &policy.prefix, |w, s| put_str(w, s));
        put_u32(
            &mut out,
            match policy.exposure {
                Exposure::Public => 0,
                Exposure::Private => 1,
            },
        );
        put_u32(&mut out, policy.methods.len() as u32);
        for method in &policy.methods {
            put_str(&mut out, method);
        }
        out.push(u8::from(policy.allow_query));
        put_opt(&mut out, &policy.trusted_peer, |w, peer| {
            w.extend_from_slice(&oracle_peer(peer));
        });
        put_opt(&mut out, &policy.rate, |w, rate| {
            w.extend_from_slice(&oracle_rate(rate));
        });
        put_opt(&mut out, &policy.concurrent_max, |w, &n| put_u64(w, n));
        put_opt(&mut out, &policy.body_max, |w, &n| put_u64(w, n));
        put_opt(&mut out, &policy.body_timeout_ms, |w, &n| put_u64(w, n));
        put_u32(&mut out, policy.headers.len() as u32);
        for field in &policy.headers {
            out.extend_from_slice(&oracle_field(field));
        }
        out.push(u8::from(policy.strip_cookie));
        out
    }

    #[test]
    fn edge_policy_generated_wire_matches_canonical_codec() {
        let field_a = EdgeField {
            name: "x-a".into(),
            value: "12".into(),
        };
        let field_b = EdgeField {
            name: "cache-control".into(),
            value: "no-store".into(),
        };
        let field_a_bytes = field_a.encode();
        assert_eq!(
            field_a_bytes,
            [3, 0, 0, 0, b'x', b'-', b'a', 2, 0, 0, 0, b'1', b'2']
        );
        assert_eq!(EdgeField::decode(&field_a_bytes).unwrap(), field_a);

        let peer = EdgePeer {
            cidrs: vec!["10.0.0.0/8".into(), "fc00::/7".into()],
            header: "x-forwarded-for".into(),
        };
        let peer_bytes = peer.encode();
        assert_eq!(peer_bytes, oracle_peer(&peer));
        assert_eq!(EdgePeer::decode(&peer_bytes).unwrap(), peer);

        let rate = EdgeRate {
            requests: 0x0102_0304_0506_0708,
            window_ms: 0x1112_1314_1516_1718,
            burst: 0x2122_2324_2526_2728,
            clients_max: 0x3132_3334_3536_3738,
        };
        let rate_bytes = rate.encode();
        assert_eq!(rate_bytes, oracle_rate(&rate));
        assert_eq!(EdgeRate::decode(&rate_bytes).unwrap(), rate);

        assert_eq!(Exposure::Public.encode(), [0, 0, 0, 0]);
        assert_eq!(Exposure::Private.encode(), [1, 0, 0, 0]);
        assert_eq!(Exposure::decode(&[0, 0, 0, 0]).unwrap(), Exposure::Public);
        assert_eq!(Exposure::decode(&[1, 0, 0, 0]).unwrap(), Exposure::Private);

        let full = EdgePolicy {
            prefix: Some("/api/v1".into()),
            exposure: Exposure::Private,
            methods: vec!["GET".into(), "POST".into()],
            allow_query: true,
            trusted_peer: Some(peer),
            rate: Some(rate),
            concurrent_max: Some(0x1020_3040_5060_7080),
            body_max: Some(0x1121_3141_5161_7181),
            body_timeout_ms: Some(0x1222_3242_5262_7282),
            headers: vec![field_a, field_b],
            strip_cookie: true,
        };
        let full_bytes = full.encode();
        assert_eq!(full_bytes, oracle_policy(&full));
        assert_eq!(EdgePolicy::decode(&full_bytes).unwrap(), full);

        let minimal = EdgePolicy {
            prefix: None,
            exposure: Exposure::Public,
            methods: Vec::new(),
            allow_query: false,
            trusted_peer: None,
            rate: None,
            concurrent_max: None,
            body_max: None,
            body_timeout_ms: None,
            headers: Vec::new(),
            strip_cookie: false,
        };
        let minimal_bytes = minimal.encode();
        assert_eq!(minimal_bytes, vec![0u8; 38]);
        assert_eq!(EdgePolicy::decode(&minimal_bytes).unwrap(), minimal);

        // Outer operator wire boundary: Front -> Forward::Http(Vec<EdgePolicy>).
        let front = Front {
            names: vec![FrontName {
                name: "app.example".into(),
                challenge: None,
            }],
            forward: Forward::Http(vec![full.clone(), minimal.clone()]),
        };
        let mut expected_front = Vec::new();
        put_u32(&mut expected_front, 1);
        put_str(&mut expected_front, "app.example");
        put_u32(&mut expected_front, 0);
        put_u32(&mut expected_front, 0);
        put_u32(&mut expected_front, 2);
        expected_front.extend_from_slice(&full_bytes);
        expected_front.extend_from_slice(&minimal_bytes);
        assert_eq!(front.encode(), expected_front);
        assert_eq!(Front::decode(&expected_front).unwrap(), front);

        // Adversarial inputs: invalid tags, invalid bools, truncation, and trailing bytes.
        for bad_tag in [2u32, u32::MAX] {
            let err = Exposure::decode(&bad_tag.to_le_bytes()).unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        }
        for offset in [0usize, 4, 13, 17, 21, 25, 29] {
            let mut bad = minimal_bytes.clone();
            bad[offset] = 2;
            assert_eq!(
                EdgePolicy::decode(&bad).unwrap_err().kind(),
                io::ErrorKind::InvalidData,
                "invalid discriminant/option tag at offset {offset}"
            );
        }
        for bool_offset in [12usize, 37] {
            let mut bad = minimal_bytes.clone();
            bad[bool_offset] = 2;
            assert_eq!(
                EdgePolicy::decode(&bad).unwrap_err().kind(),
                io::ErrorKind::InvalidData,
                "invalid bool at offset {bool_offset}"
            );
        }
        for cut in 0..full_bytes.len() {
            assert_eq!(
                EdgePolicy::decode(&full_bytes[..cut]).unwrap_err().kind(),
                io::ErrorKind::InvalidData,
                "truncated at {cut}"
            );
        }
        let mut trailing = full_bytes.clone();
        trailing.push(0);
        assert_eq!(
            EdgePolicy::decode(&trailing).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }
}

impl Wire for hirsel_core_ids::launch::GrantKind {
    fn put(&self, w: &mut Writer) {
        w.u32(*self as u32);
    }

    fn get(r: &mut Reader<'_>) -> io::Result<Self> {
        u8::try_from(r.u32()?)
            .ok()
            .and_then(Self::from_tag)
            .filter(|kind| *kind != Self::Cores)
            .ok_or_else(|| malformed("class ceiling grant kind"))
    }
}
