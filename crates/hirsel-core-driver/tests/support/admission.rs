use crate::{
    code_admission::{AdmissionLimits, ObjectKey},
    code_store::{CodeStore, ObjectKind},
};
use hirsel_core_ids::{ContentHash, DefPath};
use hirsel_core_ir::{
    FuncId, Identity,
    address::{Binding, Group, Member},
    normal,
    release_recipe::{Backend, BodyRef, Export, Launch, ObjectRef, Recipe},
};
use std::{
    collections::BTreeMap,
    io::{self, Read, Write},
    os::unix::net::UnixStream,
    time::Duration,
};
pub const TARGET: &str = "x86_64-unknown-linux-gnu";
pub const LARGE: u64 = 1 << 20;

pub fn limits() -> AdmissionLimits {
    AdmissionLimits {
        recipe_bytes: LARGE as usize,
        closure_objects: 64,
        object_bytes: LARGE,
        decoded_bytes: LARGE as usize,
        members: 64,
        edges: 64,
        nesting: 32,
        outstanding: 64,
        timeout: Some(Duration::from_secs(10)),
    }
}

pub struct Fixture {
    pub recipe: Recipe,
    pub objects: BTreeMap<ObjectKey, Vec<u8>>,
}

impl Fixture {
    pub fn new(entry: &str) -> Self {
        Self {
            recipe: Recipe {
                exports: vec![Export::serve(
                    identity(entry),
                    ContentHash::default(),
                    ContentHash::default(),
                    hirsel_core_ir::release_recipe::Serve::Program,
                )],
                groups: vec![],
                inline_groups: vec![],
                packs: vec![],
                bodies: vec![],
                foreign_modules: vec![],
                foreign_archives: vec![],
                root_reaches_native: false,
                opaque_spawns: vec![],
                toolchain: vec![],
                prepared: vec![],
                sources: Vec::new(),
                values: vec![],
                launch: Launch {
                    backend: Backend::Cranelift,
                    target: TARGET.into(),
                    root_limit: 1024,
                    n_place: 0,
                    exit_status: false,
                    accepts_place_links: false,
                    sizing: None,
                    grants: vec![],
                },
            },
            objects: BTreeMap::new(),
        }
    }

    pub fn leaf() -> Self {
        let mut fixture = Self::new("entry");
        let entry = fixture.body("entry", "()", "", "return");
        fixture.recipe.exports[0].address = fixture.group(&[(entry, vec![])], 0);
        fixture
    }

    pub fn object(&mut self, kind: ObjectKind, bytes: Vec<u8>) -> ObjectRef {
        let hash = kind.hash(&bytes);
        let len = bytes.len() as u64;
        self.objects.insert(ObjectKey { kind, hash }, bytes);
        ObjectRef { hash, len }
    }

    pub fn group(&mut self, rows: &[(BodyRef, Vec<Binding>)], ordinal: u32) -> ContentHash {
        let group = Group {
            members: rows
                .iter()
                .map(|(body, slots)| Member {
                    body: body.body.hash,
                    slots: slots.clone(),
                })
                .collect(),
        };
        let object = self.object(ObjectKind::Group, group.encode());
        self.recipe.groups.push(object);
        self.recipe.groups.sort_by_key(|row| row.hash);
        Group::member_address(object.hash, ordinal)
    }

    pub fn publish_object(&self, code: &CodeStore, kind: ObjectKind, object: ObjectRef) {
        let key = ObjectKey {
            kind,
            hash: object.hash,
        };
        assert_eq!(code.put(kind, &self.objects[&key]).unwrap(), object);
    }

    pub fn send(&self, peer: &mut UnixStream) {
        let bytes = self.recipe.encode();
        request(peer, Recipe::hash(&bytes), &bytes);
        if let Some(need) = read_need(peer) {
            self.send_objects(peer, &need);
        }
    }

    pub fn request(&self) -> (ContentHash, Vec<u8>) {
        let bytes = self.recipe.encode();
        let root = Recipe::hash(&bytes);
        let mut frame = root.0.to_vec();
        frame.extend_from_slice(&(bytes.len() as u64).to_le_bytes());
        frame.extend_from_slice(&bytes);
        (root, frame)
    }

    pub fn objects(&self, need: &[ObjectKey]) -> Vec<u8> {
        let mut frames = Vec::new();
        for key in need {
            frames.extend(object_header(*key));
            frames.extend_from_slice(&(self.objects[key].len() as u64).to_le_bytes());
            frames.extend_from_slice(&self.objects[key]);
        }
        frames.push(0);
        frames
    }

    pub fn send_objects(&self, peer: &mut UnixStream, need: &[ObjectKey]) {
        for key in need {
            send_object(peer, *key, &self.objects[key]);
        }
        peer.write_all(&[0]).unwrap();
    }
}

pub fn identity(name: &str) -> Identity {
    Identity::plain(DefPath::from_full(&format!("app@1/main/{name}")).unwrap())
}

pub fn request(peer: &mut UnixStream, root: ContentHash, recipe: &[u8]) {
    let mut frame = root.0.to_vec();
    frame.extend_from_slice(&(recipe.len() as u64).to_le_bytes());
    frame.extend_from_slice(recipe);
    peer.write_all(&frame).unwrap();
}

pub fn read_need(peer: &mut UnixStream) -> Option<Vec<ObjectKey>> {
    fn read<const N: usize>(peer: &mut UnixStream) -> [u8; N] {
        let mut bytes = [0; N];
        peer.read_exact(&mut bytes).unwrap();
        bytes
    }
    let mut count = [0; 8];
    match peer.read(&mut count[..1]) {
        Ok(0) => return None,
        Err(error) if error.kind() == io::ErrorKind::ConnectionReset => return None,
        result => {
            result.unwrap();
        }
    }
    peer.read_exact(&mut count[1..]).unwrap();
    Some(
        (0..u64::from_le_bytes(count))
            .map(|_| ObjectKey {
                kind: match read::<1>(peer)[0] {
                    1 => ObjectKind::Group,
                    2 => ObjectKind::Body,
                    3 => ObjectKind::Annex,
                    4 => ObjectKind::ForeignArchive,
                    5 => ObjectKind::Value,
                    tag => panic!("unexpected Need tag {tag}"),
                },
                hash: ContentHash(read(peer)),
            })
            .collect(),
    )
}

pub fn object_header(key: ObjectKey) -> Vec<u8> {
    let mut bytes = vec![match key.kind {
        ObjectKind::Group => 1,
        ObjectKind::Body => 2,
        ObjectKind::Annex => 3,
        ObjectKind::ForeignArchive => 4,
        ObjectKind::Value => 5,
        ObjectKind::Recipe => panic!("recipe object frame"),
    }];
    bytes.extend_from_slice(&key.hash.0);
    bytes
}

pub fn send_object(peer: &mut UnixStream, key: ObjectKey, bytes: &[u8]) {
    let mut frame = object_header(key);
    frame.extend_from_slice(&(bytes.len() as u64).to_le_bytes());
    frame.extend_from_slice(bytes);
    peer.write_all(&frame).unwrap();
}

use hirsel_core_ir::normal::EntryParameter;

const U8_ERROR_DESCRIPTION: &[u8] = &[0, 0, 0, 0, 1, 6];

impl Fixture {
    pub fn body(&mut self, name: &str, params: &str, externs: &str, code: &str) -> BodyRef {
        self.body_with_entry_parameters(name, params, externs, code, vec![])
    }

    pub fn body_with_entry_parameters(
        &mut self,
        name: &str,
        params: &str,
        externs: &str,
        code: &str,
        entry_parameters: Vec<EntryParameter>,
    ) -> BodyRef {
        let block_params = if params == "(u64)" { "(v0: u64)" } else { "" };
        let module = hirsel_core_ir::text::parse(&format!(
            "core v1\nsig g0 = {params} -> ()\ninst n0 = app@1/main/{name} [] []\n             fn f0 = n0 g0 {{\nb0{block_params}:\n{code}\n}}\n{externs}"
        ))
        .unwrap();
        self.module_body(name, module, entry_parameters)
    }

    pub fn module_body(
        &mut self,
        name: &str,
        module: hirsel_core_ir::Module,
        entry_parameters: Vec<EntryParameter>,
    ) -> BodyRef {
        let sources = hirsel_core_ir::source::SourceMap::default();
        let (body, mut annex) = normal::encode_with_annex(&module, FuncId(0), &sources.positions());
        if identity(name) == self.recipe.exports[0].identity {
            self.recipe.exports[0].signature = normal::signature(&module, FuncId(0));
            annex.1 = Some(entry_parameters);
            annex.2 = Some(U8_ERROR_DESCRIPTION.to_vec());
        }
        let row = BodyRef::loose(
            self.object(ObjectKind::Body, body.bytes),
            self.object(ObjectKind::Annex, annex.encode()),
        );
        self.recipe.bodies.push(row);
        self.recipe.bodies.sort_by_key(|row| row.body.hash);
        row
    }

    pub fn add_factory(
        &mut self,
        role: hirsel_core_ir::release_recipe::Role,
        declaration: normal::ExportDeclaration,
        grants: bool,
    ) {
        let module = hirsel_core_ir::text::parse(
            r#"core v1
type t0 = own "runner@1/runner/ReplayEntry[(), ()]" { bytes: u64 }
sig g0 = () -> () dest t0
inst n0 = app@1/main/factory [] []
fn f0 = n0 g0 {
b0(v0: ptr(place t0)):
  return
}
"#,
        )
        .unwrap();
        let sources = hirsel_core_ir::source::SourceMap::default();
        let (body, mut annex) = normal::encode_with_annex(&module, FuncId(0), &sources.positions());
        let signature =
            Export::signature(normal::signature(&module, FuncId(0)), Some(&declaration));
        annex.3 = Some(declaration);
        annex.1 = grants.then(Vec::new);
        let row = BodyRef::loose(
            self.object(ObjectKind::Body, body.bytes),
            self.object(ObjectKind::Annex, annex.encode()),
        );
        self.recipe.bodies.push(row);
        self.recipe.bodies.sort_unstable_by_key(|row| row.body.hash);
        let address = self.group(&[(row, vec![])], 0);
        self.recipe.exports.insert(
            0,
            Export {
                name: "factory".into(),
                role,
                identity: identity("factory"),
                address,
                signature,
            },
        );
        self.recipe.toolchain.push(crate::package("runner"));
    }
}

impl Fixture {
    pub fn foreign_entry(&mut self, interface: &str, externs: &str, code: &str) -> BodyRef {
        self.body_with_entry_parameters(
            "entry",
            "(u64)",
            externs,
            code,
            vec![EntryParameter {
                hub: None,
                ty: format!("core@1/core/Foreign[{interface}]"),
                name: "f".into(),
            }],
        )
    }
}
