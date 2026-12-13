use crate::{package_content::Root, package_lock};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

mod submission;
pub use submission::Submission;

const RULES: u32 = 1;
pub const MAX_BYTES: usize = 1 << 20;
pub type Hash = [u8; 32];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PinUse {
    NeedsApproval,
    SuppliedPure,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PinRow {
    pub id: String,
    pub root: Root,
    pub usage: PinUse,
}

/// Hashes in the field order of the value codec. `tree` covers the public request
/// body; it is deliberately not the Green manifest digest.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Inputs {
    pub tree: Hash,
    pub lock: Hash,
    pub graph: Hash,
    pub recipe: Hash,
    pub toolchain: Hash,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RootEvidence {
    pub inputs: Inputs,
    pub rows: Vec<PinRow>,
}

#[derive(Default)]
pub struct Graph(BTreeMap<String, (Hash, BTreeMap<String, (String, u32)>)>);

impl Graph {
    pub fn insert(
        &mut self,
        id: String,
        source: Hash,
        bindings: impl IntoIterator<Item = (String, String, u32)>,
    ) -> Result<(), &'static str> {
        let std::collections::btree_map::Entry::Vacant(slot) = self.0.entry(id) else {
            return Err("duplicate evidence graph identity");
        };
        let mut edges = BTreeMap::new();
        for (alias, id, mask) in bindings {
            if edges.insert(alias, (id, mask)).is_some() {
                return Err("duplicate evidence graph alias");
            }
        }
        slot.insert((source, edges));
        Ok(())
    }

    pub fn digest(&self) -> Result<Hash, &'static str> {
        let mut h = Sha256::new();
        h.update(length(self.0.len())?);
        for (id, (identity, bindings)) in &self.0 {
            hash_string(&mut h, id)?;
            h.update(identity);
            h.update(length(bindings.len())?);
            for (alias, (effective, mask)) in bindings {
                if !self.0.contains_key(effective) {
                    return Err("missing effective evidence graph identity");
                }
                hash_string(&mut h, alias)?;
                hash_string(&mut h, effective)?;
                h.update(mask.to_le_bytes());
            }
        }
        Ok(h.finalize().into())
    }
}

fn length(n: usize) -> Result<[u8; 4], &'static str> {
    Ok(u32::try_from(n)
        .map_err(|_| "evidence field exceeds u32")?
        .to_le_bytes())
}

fn hash_string(h: &mut Sha256, text: &str) -> Result<(), &'static str> {
    h.update(length(text.len())?);
    h.update(text.as_bytes());
    Ok(())
}

impl Inputs {
    pub fn from_build(
        tree: Hash,
        lock: &[u8],
        production: &Graph,
        gate: &Graph,
        target: &str,
        options: Hash,
        recipe: Hash,
        green_toolchain: &[u8],
    ) -> Result<Self, &'static str> {
        let mut graph = Sha256::new();
        graph.update(production.digest()?);
        graph.update(gate.digest()?);
        hash_string(&mut graph, target)?;
        graph.update(options);
        Ok(Self {
            tree,
            lock: Sha256::digest(lock).into(),
            graph: graph.finalize().into(),
            recipe,
            toolchain: Sha256::digest(green_toolchain).into(),
        })
    }
}

impl RootEvidence {
    /// Check coverage against the *entire* root lock, including coalesced members.
    /// This check alone cannot promote a row to `SuppliedPure`.
    pub fn check_inputs(&self, expected: &Inputs, lock: &[u8]) -> Result<(), String> {
        if self.inputs != *expected || self.inputs.lock != Hash::from(Sha256::digest(lock)) {
            return Err("publication evidence build identity mismatch".into());
        }
        let mut pins: Vec<_> = package_lock::pinned_roots(lock)?
            .into_iter()
            .map(|(id, root, _)| (id.to_string(), root))
            .collect();
        pins.sort_unstable();
        if !self
            .rows
            .iter()
            .map(|p| (p.id.as_str(), p.root))
            .eq(pins.iter().map(|(id, root)| (id.as_str(), *root)))
        {
            return Err("publication evidence does not cover the exact lock pins".into());
        }
        Ok(())
    }

    pub fn encode(&self) -> Result<Vec<u8>, &'static str> {
        let mut bytes = Vec::new();
        bytes.extend(RULES.to_le_bytes());
        let Inputs {
            tree,
            lock,
            graph,
            recipe,
            toolchain,
        } = &self.inputs;
        for hash in [tree, lock, graph, recipe, toolchain] {
            bytes.extend(hash);
        }
        bytes.extend(length(self.rows.len())?);
        let mut prev = None;
        for row in &self.rows {
            check_id(&mut prev, &row.id, row.root)?;
            if row.id.len() > MAX_BYTES.saturating_sub(bytes.len() + 40)
                || bytes.len() + 40 > MAX_BYTES
            {
                return Err("publication evidence exceeds 1 MiB");
            }
            bytes.extend(length(row.id.len())?);
            bytes.extend(row.id.as_bytes());
            bytes.extend(row.root.0);
            bytes.extend(
                match row.usage {
                    PinUse::NeedsApproval => 0u32,
                    PinUse::SuppliedPure => 1,
                }
                .to_le_bytes(),
            );
        }
        Ok(bytes)
    }

    pub fn decode(mut bytes: &[u8]) -> Result<Self, &'static str> {
        fn take<'a>(b: &mut &'a [u8], n: usize) -> Result<&'a [u8], &'static str> {
            b.split_off(..n).ok_or("truncated publication evidence")
        }
        fn array<const N: usize>(b: &mut &[u8]) -> Result<[u8; N], &'static str> {
            Ok(take(b, N)?.try_into().unwrap())
        }
        fn word(b: &mut &[u8]) -> Result<u32, &'static str> {
            Ok(u32::from_le_bytes(array(b)?))
        }
        if bytes.len() > MAX_BYTES {
            return Err("publication evidence exceeds 1 MiB");
        }
        if word(&mut bytes)? != RULES {
            return Err("unsupported publication evidence rules");
        }
        let inputs = Inputs {
            tree: array(&mut bytes)?,
            lock: array(&mut bytes)?,
            graph: array(&mut bytes)?,
            recipe: array(&mut bytes)?,
            toolchain: array(&mut bytes)?,
        };
        let count = word(&mut bytes)? as usize;
        if count > bytes.len() / 40 {
            return Err("truncated publication evidence");
        }
        let mut rows = Vec::new();
        let mut prev = None;
        for _ in 0..count {
            let n = word(&mut bytes)? as usize;
            let id = std::str::from_utf8(take(&mut bytes, n)?)
                .map_err(|_| "invalid evidence identity")?;
            let root = Root(array(&mut bytes)?);
            check_id(&mut prev, id, root)?;
            let usage = match word(&mut bytes)? {
                0 => PinUse::NeedsApproval,
                1 => PinUse::SuppliedPure,
                _ => return Err("invalid publication pin use"),
            };
            rows.push(PinRow {
                id: id.into(),
                root,
                usage,
            });
        }
        if !bytes.is_empty() {
            return Err("trailing publication evidence");
        }
        Ok(Self { inputs, rows })
    }
}

fn check_id<'a>(
    prev: &mut Option<(&'a str, Root)>,
    id: &'a str,
    root: Root,
) -> Result<(), &'static str> {
    if id.is_empty() || prev.is_some_and(|p| p >= (id, root)) {
        return Err("empty, duplicate or unordered publication pin");
    }
    *prev = Some((id, root));
    Ok(())
}

#[cfg(test)]
mod tests;
