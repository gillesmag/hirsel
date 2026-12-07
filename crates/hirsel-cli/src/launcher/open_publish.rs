//! Additional admission checks for a Hub's source, after the common verifier.
use super::{
    Failure, PublishChild, PublishLimits, RuntimeRelease, Source, Tree, TreeLimits, bounded,
    submitted,
};
use crate::operator::OpenKind;
use hirsel_core_driver::native::recipe_build::ServingExecutor;
use hirsel_core_driver::native::recipe_grants::EntryBinding;
use hirsel_core_driver::{Link, NativeOptions};
use hirsel_core_ids::launch::GrantKind;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::Instant;

pub(super) fn check_tree(tree: &Tree) -> Result<(), Failure> {
    if !tree.dirs.is_empty() || !tree.required_entries.is_empty() {
        return Err(Failure::Invalid(
            "Hub source cannot name directory bindings or required entries".into(),
        ));
    }
    for required in ["hirsel.hcfg", "hirsel.lock"] {
        if !tree.files.iter().any(|(path, _)| path == required) {
            return Err(Failure::Invalid(format!("missing {required}")));
        }
    }
    Ok(())
}

pub(super) struct Hub<'a> {
    pub(super) compiler: hirsel_core_ids::CompilerIdentity,
    pub(super) requested: Vec<String>,
    pub(super) roots: Vec<[u8; 32]>,
    pub(super) image_bytes: u64,
    pub(super) limits: PublishLimits,
    pub(super) cancel: &'a AtomicBool,
    pub(super) deadline: Instant,
}

pub(in crate::launcher) type Image = (u64, u64, Vec<u8>);

pub(in crate::launcher) fn check_grants(
    requested: &[String],
    bindings: &[EntryBinding],
    directories: &[String],
) -> Result<(), Failure> {
    if !directories.is_empty() && directories != ["."] {
        return Err(Failure::Denied(
            "the template may bind only its own Store directory, Dir=.".into(),
        ));
    }
    let allowed = requested
        .iter()
        .map(|name| {
            OpenKind::parse(name)
                .ok_or_else(|| Failure::Invalid(format!("invalid open template grant {name}")))
        })
        .collect::<Result<Vec<_>, _>>()?;
    for bind in bindings {
        if bind.kind == GrantKind::Dir && bind.values.as_slice() == ["."] {
            continue;
        }
        if !OpenKind::for_grant(bind.kind).is_some_and(|kind| allowed.contains(&kind)) {
            return Err(Failure::Denied(format!(
                "the template binds {:?}",
                bind.kind
            )));
        }
    }
    Ok(())
}

impl Hub<'_> {
    pub(super) fn check(
        &self,
        release: &RuntimeRelease,
        bindings: &[EntryBinding],
    ) -> Result<(), Failure> {
        let recipe = release.recipe();
        if recipe.has_foreign() {
            return Err(Failure::Denied("the template declares Foreign".into()));
        }
        if recipe
            .launch
            .grants
            .iter()
            .any(|g| g.kind == GrantKind::Exec)
        {
            return Err(Failure::Denied("the template requests Exec".into()));
        }
        let options = NativeOptions::development(
            self.compiler,
            recipe.launch.target.clone(),
            PathBuf::new(),
            Link::Driver(PathBuf::new()),
            PathBuf::new(),
            PathBuf::new(),
        );
        let (plan, executor) = release
            .serving_plan(&options)
            .map_err(|why| Failure::Denied(crate::toolchain::diagnostic(&why)))?;
        let directories: Vec<String> = plan.directories().map(str::to_owned).collect();
        check_grants(&self.requested, bindings, &directories)?;
        if let Some(param) = plan
            .parameters
            .iter()
            .find(|p| p.kind() == GrantKind::Places)
        {
            return Err(Failure::Denied(format!(
                "the template declares Places parameter `{}`",
                param.name
            )));
        }
        if executor != ServingExecutor::Packed {
            return Err(Failure::Denied(
                "the template selects a dedicated executor".into(),
            ));
        }
        Ok(())
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "packed template describe context"
    )]
    pub(super) fn describe(
        &self,
        pack_host: &Path,
        code: &Path,
        root: hirsel_core_ir::release_recipe::ObjectRef,
        decoded_bytes: u64,
        module: &Path,
        scratch: &Path,
        n_place: u64,
        diagnostics_bytes: u64,
    ) -> Result<(u64, Vec<u8>), Failure> {
        let image_bytes = module
            .metadata()
            .map_err(|why| Failure::Unassembled(why.to_string()))?
            .len();
        if image_bytes > self.image_bytes {
            return Err(Failure::ImageFull(self.image_bytes));
        }
        let mut command = crate::child_env::command(pack_host, crate::child_env::Kind::Inspection);
        command
            .current_dir(scratch)
            .arg("--describe")
            .arg(code)
            .arg(root.hash.to_string())
            .arg(root.len.to_string())
            .arg(decoded_bytes.to_string())
            .arg(module)
            .arg(n_place.to_string());
        let answer_cap = usize::try_from(n_place.min(super::super::session::MAX_FRAME as u64 - 76))
            .expect("frame fits the host");
        let got = bounded::run(
            &mut command,
            PublishChild::Describe,
            self.limits,
            self.cancel,
            self.deadline,
            Some(answer_cap),
            diagnostics_bytes as usize,
            "describe template",
        )
        .ok_or_else(|| Failure::GateLost("describe was cancelled".into()))??;
        if !got.status.success() {
            let mut reason = format!("template describe ended with {}", got.status);
            let stderr = String::from_utf8_lossy(&got.stderr);
            if !stderr.trim().is_empty() {
                reason.push_str(": ");
                reason.push_str(stderr.trim_end());
            }
            bounded::truncate_diagnostic(&mut reason, diagnostics_bytes as usize);
            return Err(Failure::Invalid(reason));
        }
        Ok((image_bytes, got.stdout))
    }
}

/// The source a submitted tree's codec `bytes` admit; a gated one carries the SHA-256 of
/// the tree's manifest, the bytes the operator's Begin named it by, which a green gate names.
pub(in crate::launcher) fn source(
    bytes: &[u8],
    gated: bool,
    image_bytes: Option<u64>,
    limits: TreeLimits,
) -> Result<Source, Failure> {
    use sha2::Digest as _;
    let tree = submitted::tree(bytes, limits)?;
    if image_bytes.is_some() {
        check_tree(&tree)?;
    }
    let digest = gated.then(|| sha2::Sha256::digest(tree.manifest()).into());
    Ok(Source::Tree(tree, digest, image_bytes))
}
