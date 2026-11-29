use crate::ContentHash;
use crate::code_admission::AdmissionLimits;
use hirsel_pkg::publication_closure::Key;

pub(crate) struct Request {
    pub root: Key,
    pub room: u64,
    pub limits: AdmissionLimits,
    pub create: bool,
}

pub(crate) fn arguments(
    root: Key,
    room: u64,
    limits: &AdmissionLimits,
    create: bool,
) -> [String; 11] {
    [
        root.kind.to_string(),
        ContentHash(root.digest).to_string(),
        room.to_string(),
        u8::from(create).to_string(),
        limits.recipe_bytes.to_string(),
        limits.closure_objects.to_string(),
        limits.object_bytes.to_string(),
        limits.decoded_bytes.to_string(),
        limits.members.to_string(),
        limits.edges.to_string(),
        limits.nesting.to_string(),
    ]
}

impl Request {
    pub(crate) fn parse(args: &[&str]) -> Option<Self> {
        let [
            kind,
            digest,
            room,
            create,
            recipe,
            objects,
            bytes,
            decoded,
            members,
            edges,
            nesting,
        ] = args
        else {
            return None;
        };
        Some(Self {
            root: Key {
                kind: kind.parse().ok()?,
                digest: hirsel_pkg::package_content::parse_digest(digest)?,
            },
            room: room.parse().ok()?,
            create: match *create {
                "0" => false,
                "1" => true,
                _ => return None,
            },
            limits: AdmissionLimits {
                recipe_bytes: recipe.parse().ok()?,
                closure_objects: objects.parse().ok()?,
                object_bytes: bytes.parse().ok()?,
                decoded_bytes: decoded.parse().ok()?,
                members: members.parse().ok()?,
                edges: edges.parse().ok()?,
                nesting: nesting.parse().ok()?,
                outstanding: 0,
                timeout: None,
            },
        })
    }
}
