//! A release's closure as the Fleet's code prefix holds it: the code objects a recipe lists,
//! and the job `code_publish` reads on standard input to put them there (launch.md "Durable
//! publication").
use super::objects::Records;
use super::session::{Writer, put_object_key};
use hirsel_core_driver::AssemblyRecord;
use hirsel_core_driver::code_admission::ObjectKey;
use hirsel_core_driver::code_store::{CodeStore, ObjectKind};
use hirsel_core_ids::ContentHash;
use hirsel_core_ir::release_recipe::{ObjectRef, Recipe};
use std::collections::BTreeSet;
use std::io;

/// Every code object `recipe` lists besides itself, once each: what `Stores::collect` keeps
/// for a kept assembly and what `code_publish` puts at the prefix. A packed body is its
/// pack's; a loose body brings its annex.
pub(crate) fn members(recipe: &Recipe) -> Vec<(ObjectKind, ObjectRef)> {
    let mut seen = BTreeSet::new();
    let listed = (recipe.groups.iter().map(|g| (ObjectKind::Group, *g)))
        .chain(recipe.packs.iter().map(|p| (ObjectKind::Body, *p)))
        .chain(
            recipe
                .bodies
                .iter()
                .filter(|pair| pair.pack.is_none())
                .flat_map(|pair| {
                    [
                        (ObjectKind::Body, pair.body),
                        (ObjectKind::Annex, pair.annex),
                    ]
                }),
        )
        .chain(recipe.values.iter().map(|v| (ObjectKind::Value, *v)))
        .chain(
            recipe
                .foreign_archives
                .iter()
                .map(|a| (ObjectKind::ForeignArchive, *a)),
        );
    listed
        .filter(|(kind, object)| seen.insert((*kind, object.hash)))
        .collect()
}

/// The `code_publish` job for `record`'s release: its recipe, each member with the indexes
/// of the `prior` assemblies whose recipes list it, those recipes, and what is left of the
/// attempt's deadline. A prior assembly this host has no readable record or recipe for is
/// left out: its members then cost a HEAD each, never a missed object.
pub(crate) fn job(
    records: &Records,
    code: &CodeStore,
    record: &AssemblyRecord,
    prior: &[Vec<u8>],
    deadline_ms: u64,
) -> io::Result<Vec<u8>> {
    let listed = members(&record.read_recipe(code)?);
    let mut covers = Vec::new();
    for identity in prior {
        let Ok(identity) = <[u8; 32]>::try_from(identity.as_slice()) else {
            continue;
        };
        let Ok(old) = records.assembly(ContentHash(identity)) else {
            continue;
        };
        let Ok(recipe) = old.read_recipe(code) else {
            continue;
        };
        let keys: BTreeSet<ObjectKey> = members(&recipe)
            .into_iter()
            .map(|(kind, object)| ObjectKey {
                kind,
                hash: object.hash,
            })
            .collect();
        covers.push((old.recipe, keys));
    }
    let mut w = Writer::default();
    w.bytes(&record.recipe.0);
    w.u64(record.recipe_len);
    w.len(listed.len());
    for (kind, object) in listed {
        let key = ObjectKey {
            kind,
            hash: object.hash,
        };
        put_object_key(&mut w, &key);
        w.u64(object.len);
        let of: Vec<u64> = (0u64..)
            .zip(&covers)
            .filter(|(_, (_, keys))| keys.contains(&key))
            .map(|(i, _)| i)
            .collect();
        w.len(of.len());
        for i in of {
            w.u64(i);
        }
    }
    w.len(covers.len());
    for (recipe, _) in &covers {
        w.bytes(&recipe.0);
    }
    w.u64(deadline_ms);
    Ok(w.0)
}
