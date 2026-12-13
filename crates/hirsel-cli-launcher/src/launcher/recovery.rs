use super::{
    objects::Records,
    session::{Wire, Writer},
};
use crate::{
    operator::{Recovery, RestoreCode},
    operator_cli::{bucket::Destination, store_process},
};
use hirsel_core_driver::AssemblyRecord;
use hirsel_core_ids::{ContentHash, hex};
use std::{fs::File, io, os::fd::OwnedFd, path::Path, time::Instant};

#[path = "recovery_code.rs"]
pub(super) mod code;

pub(super) enum Release {
    Retained(AssemblyRecord),
    Archived {
        recipe: ContentHash,
        profile: String,
    },
}

impl Release {
    pub(super) fn retained_link(&self) -> Option<ContentHash> {
        match self {
            Self::Retained(record) => Some(record.link_closure),
            Self::Archived { .. } => None,
        }
    }
}

pub(super) struct Verified {
    pub release: Release,
    pin: Option<ContentHash>,
    digest: Option<ContentHash>,
    bucket_claim: Option<Vec<u8>>,
}

impl Verified {
    pub(super) fn recipe(&self) -> ContentHash {
        match &self.release {
            Release::Retained(record) => record.recipe,
            Release::Archived { recipe, .. } => *recipe,
        }
    }

    pub(super) fn check(&self, record: &AssemblyRecord) -> io::Result<()> {
        if self.pin.is_some_and(|pin| pin != record.identity)
            || self.digest.is_some_and(|digest| digest != record.digest)
        {
            return Err(invalid("assembly differs from the restored release"));
        }
        if self.bucket_claim.is_some() && record.packed {
            return Err(invalid(
                "standalone Bucket adoption requires a dedicated release: adopt a restore bound to a dedicated assembly",
            ));
        }
        Ok(())
    }
}

fn retained(
    found: io::Result<AssemblyRecord>,
    source: Option<&RestoreCode>,
) -> io::Result<Release> {
    match found {
        Ok(record) => Ok(Release::Retained(record)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            let source = source.ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::NotFound,
                    "no retained assembly for the restored release: supply --code-source \
                     with the restore's Place source profile to fetch its code",
                )
            })?;
            let recipe = source
                .recipe
                .as_slice()
                .try_into()
                .map(ContentHash)
                .ok()
                .filter(|root| *root != ContentHash::default())
                .ok_or_else(|| invalid("expected a selected recipe digest"))?;
            Ok(Release::Archived {
                recipe,
                profile: source.profile.clone(),
            })
        }
        Err(error) => Err(error),
    }
}

fn invalid(detail: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, detail)
}
pub(super) fn decode(bytes: &[u8]) -> io::Result<Recovery> {
    Recovery::decode(bytes)
}

fn image(bytes: &[u8]) -> io::Result<ContentHash> {
    let description = hirsel_sdk::Describe::read(bytes).map_err(|e| invalid(&e.to_string()))?;
    description
        .digest
        .try_into()
        .map(ContentHash)
        .map_err(|_| invalid("Describe executable digest must be 32 bytes"))
}

pub(super) fn inspect(
    plan: &Recovery,
    records: &Records,
    group: Option<&OwnedFd>,
) -> io::Result<Verified> {
    let args = [
        "selected".into(),
        plan.branch.to_string(),
        plan.boundary.clone(),
        plan.attempt.clone(),
        plan.cut.to_string(),
        plan.at_ms.to_string(),
        plan.main_version.to_string(),
        plan.main_at_ms.to_string(),
        plan.activation.to_string(),
        plan.release_binding.clone(),
        plan.generation.clone(),
        format!("{:016x}{:016x}", plan.child.hi, plan.child.lo),
    ];
    if let Some(restored) = &plan.bucket {
        let profile = Path::new(&restored.profile);
        if !profile.is_absolute() {
            return Err(invalid("expected an absolute Bucket profile"));
        }
        let pin = plan
            .assembly
            .as_ref()
            .and_then(|pin| pin.as_slice().try_into().ok())
            .map(ContentHash)
            .ok_or_else(|| invalid("Bucket adoption requires an assembly identity"))?;
        let dest = Destination::read(profile).map_err(io::Error::other)?;
        let output = dest
            .inspect_adoption(&restored.location, &args)
            .map_err(io::Error::other)?;
        let claim = std::str::from_utf8(&output)
            .ok()
            .and_then(|text| hex::decode(text.trim()))
            .ok_or_else(|| invalid("invalid Bucket claim evidence"))?;
        let verified = Verified {
            release: retained(
                records.assembly(pin),
                plan.code.as_ref().filter(|_| plan.activation != 0),
            )?,
            pin: Some(pin),
            digest: None,
            bucket_claim: Some(claim),
        };
        if let Release::Retained(record) = &verified.release {
            verified.check(record)?;
        }
        return Ok(verified);
    }
    let source = File::from(
        group
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::NotFound,
                    "the group has no directory: restore the child into its group's directory",
                )
            })?
            .try_clone()?,
    );
    let tmp = tempfile::tempdir()?;
    let scratch = File::open(tmp.path())?;
    let check = store_process::command("store_tool", &source, &scratch)
        .map_err(|e| io::Error::other(e.to_string()))?
        .arg("inspect-restored")
        .args(args)
        .output()?;
    if !check.status.success() {
        return Err(io::Error::other(
            String::from_utf8_lossy(&check.stderr).into_owned(),
        ));
    }
    let text = std::str::from_utf8(&check.stdout)
        .map_err(|_| invalid("invalid Store evidence"))?
        .trim();
    let saved = if text == "unactivated" {
        None
    } else {
        Some(hex::decode(text).ok_or_else(|| invalid("invalid saved Describe"))?)
    };
    let digest = saved.as_deref().map(image).transpose()?;
    let pin = plan
        .assembly
        .as_deref()
        .map(|pin| {
            pin.try_into()
                .map(ContentHash)
                .map_err(|_| invalid("assembly identity length"))
        })
        .transpose()?;
    let found = if let Some(pin) = pin {
        records.assembly(pin)
    } else {
        records
            .for_image(digest.ok_or_else(|| invalid("an unactivated child requires --assembly"))?)
    };
    let verified = Verified {
        release: retained(found, plan.code.as_ref().filter(|_| digest.is_some()))?,
        pin,
        digest,
        bucket_claim: None,
    };
    if let Release::Retained(record) = &verified.release {
        verified.check(record)?;
    }
    Ok(verified)
}

pub(super) fn confirm(
    proof: &Verified,
    record: &AssemblyRecord,
    records: &Records,
    code: &std::path::Path,
    workdir: Option<&std::path::Path>,
    n_place: u64,
    deadline: Instant,
) -> io::Result<Vec<u8>> {
    proof.check(record)?;
    let record = records.assembly(record.identity)?;
    let actual = if record.packed {
        let module = records.open_module(record.identity, record.digest)?;
        crate::describe::describe_packed_module(
            code,
            hirsel_core_ir::release_recipe::ObjectRef {
                hash: record.recipe,
                len: record.recipe_len,
            },
            record.decoded_bytes,
            &module,
            n_place,
            deadline.saturating_duration_since(Instant::now()),
        )
        .map_err(|e| io::Error::other(e.to_string()))?
    } else {
        records.open_image(record.digest)?;
        let exec: Vec<String> = if record.recipe == ContentHash::default() {
            Vec::new()
        } else {
            let recipe =
                record.read_recipe(&hirsel_core_driver::code_store::CodeStore::new(code))?;
            hirsel_core_driver::exec_launch::arguments(&recipe).collect()
        };
        crate::describe::describe_child_at(
            &records.image_path(record.digest),
            n_place,
            deadline.saturating_duration_since(Instant::now()),
            workdir,
            &exec,
        )
        .map_err(|e| io::Error::other(e.to_string()))?
    };
    if image(&actual)? != record.digest {
        return Err(invalid(
            "retained assembly Describe differs from the restored release",
        ));
    }
    if let Some(claim) = &proof.bucket_claim {
        let mut witness = Writer(Vec::new());
        witness.bytes(&actual);
        witness.0.extend_from_slice(claim);
        return Ok(witness.0);
    }
    Ok(actual)
}
