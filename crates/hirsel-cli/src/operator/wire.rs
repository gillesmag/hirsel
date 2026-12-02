//! Value codec field types used by the generated operator bindings.
use super::{
    ClassCount, ClassLine, ClassRollout, EntryLine, FrontName, LifecycleEvent, NodeAssignment,
    NodeReservation, StackApproval, StackDependency, StackReceipt, StackRoot, Workload,
};
use crate::launcher::session::{Reader, Wire, Writer, get_roots, malformed, put_roots};
use hirsel_config_schema::pkg_v1::{EdgeField, EdgePeer, EdgePolicy, EdgeRate};
use std::io;

impl Wire for bool {
    fn put(&self, w: &mut Writer) {
        w.bool(*self);
    }

    fn get(r: &mut Reader<'_>) -> io::Result<Self> {
        r.bool()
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
// These fields use the same value codec as the catalog's EdgePolicy.
macro_rules! policy_record {
    ($record:ident { $($field:ident),+ }) => {
        impl Wire for $record {
            fn put(&self, w: &mut Writer) {
                $(self.$field.put(w);)+
            }
            fn get(r: &mut Reader<'_>) -> io::Result<Self> {
                Ok(Self { $($field: Wire::get(r)?),+ })
            }
        }
    };
}
impl Wire for hirsel_config_schema::pkg_v1::Exposure {
    fn put(&self, w: &mut Writer) {
        w.u32(match self {
            Self::Public => 0,
            Self::Private => 1,
        });
    }
    fn get(r: &mut Reader<'_>) -> io::Result<Self> {
        match r.u32()? {
            0 => Ok(Self::Public),
            1 => Ok(Self::Private),
            _ => Err(malformed("invalid route exposure")),
        }
    }
}
policy_record!(EdgeField { name, value });
policy_record!(EdgePeer { cidrs, header });
policy_record!(EdgeRate {
    requests,
    window_ms,
    burst,
    clients_max
});
policy_record!(EdgePolicy {
    prefix,
    exposure,
    methods,
    allow_query,
    trusted_peer,
    rate,
    concurrent_max,
    body_max,
    body_timeout_ms,
    headers,
    strip_cookie
});
list!(u64);
list!(EdgeField);
list!(EdgePolicy);
list!(super::Front);
list!(EntryLine);
list!(FrontName);
list!(super::BucketSource);
list!(NodeReservation);
list!(NodeAssignment);
list!(ClassCount);
list!(ClassLine);
list!(ClassRollout);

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

impl<T: Wire> Wire for Box<T> {
    fn put(&self, w: &mut Writer) {
        self.as_ref().put(w);
    }

    fn get(r: &mut Reader<'_>) -> io::Result<Self> {
        T::get(r).map(Box::new)
    }
}
