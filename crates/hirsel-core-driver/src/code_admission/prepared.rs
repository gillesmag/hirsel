//! Resolve recipe inputs against the host's selected installation before Need.
use super::*;
use crate::installation::Installed;
use std::sync::Arc;

#[derive(Clone, Eq, PartialEq)]
struct PreparedStamp {
    compiler: CompilerIdentity,
    target: String,
    root: PathBuf,
    files: Vec<(
        ContentHash,
        Option<ContentHash>,
        crate::store::hpack::verified::FileId,
    )>,
}

pub(super) struct CachedPrepared {
    stamp: PreparedStamp,
    objects: Arc<PreparedObjects>,
    index_bytes: usize,
}

pub(super) enum HostInstallation<'a> {
    Current(CompilerIdentity),
    Selected(&'a Installed, CompilerIdentity),
}

impl HostInstallation<'_> {
    pub(super) fn resolve(
        self,
        recipe: &Recipe,
        budget: &Debit<'_>,
    ) -> Result<Option<PreparedObjects>, AdmissionError> {
        if recipe.prepared.is_empty() {
            return Ok(None);
        }
        let refusal = || AdmissionError::Binding("prepared library digest");
        let current;
        let (installed, compiler) = match self {
            Self::Current(compiler) => {
                current = Installed::discover(&hirsel_host_tools::compiler_executable()?)?;
                (current.as_ref().ok_or_else(refusal)?, compiler)
            }
            Self::Selected(installed, compiler) => (installed, compiler),
        };
        let libraries = installed.prepared_objects_multi(
            compiler,
            &recipe.launch.target,
            &recipe.prepared,
            budget,
        )?;
        hirsel_code_admission::prepared::check_used(recipe, &libraries.libraries, budget)?;
        Ok(Some(libraries))
    }

    fn resolve_cached(
        self,
        recipe: &Recipe,
        budget: &Debit<'_>,
        cache: Option<&mut Option<CachedPrepared>>,
    ) -> Result<Option<Arc<PreparedObjects>>, AdmissionError> {
        if recipe.prepared.is_empty() {
            return Ok(None);
        }
        let Some(cache) = cache else {
            return Ok(self.resolve(recipe, budget)?.map(Arc::new));
        };
        let refusal = || AdmissionError::Binding("prepared library digest");
        let current;
        let (installed, compiler) = match self {
            Self::Current(compiler) => {
                current = Installed::discover(&hirsel_host_tools::compiler_executable()?)?;
                (current.as_ref().ok_or_else(refusal)?, compiler)
            }
            Self::Selected(installed, compiler) => (installed, compiler),
        };
        let digests = installed.prepared_digests(&recipe.launch.target);
        let stamp = recipe
            .prepared
            .iter()
            .map(|&record| {
                let image = digests
                    .iter()
                    .find(|(_, r)| *r == record)
                    .map(|(img, _)| *img);
                let meta = std::fs::metadata(hirsel_code_admission_host::prepared::path(
                    &installed.root,
                    record,
                ))
                .ok()?;
                Some((
                    record,
                    image,
                    crate::store::hpack::verified::FileId::of(&meta),
                ))
            })
            .collect::<Option<Vec<_>>>()
            .map(|files| PreparedStamp {
                compiler,
                target: recipe.launch.target.clone(),
                root: installed.root.clone(),
                files,
            });
        if let Some(stamp) = &stamp
            && let Some(cached) = cache.as_ref()
            && cached.stamp == *stamp
        {
            budget.charge_bytes(cached.index_bytes)?;
            hirsel_code_admission::prepared::check_used(recipe, &cached.objects.libraries, budget)?;
            return Ok(Some(Arc::clone(&cached.objects)));
        }
        let libraries = installed.prepared_objects_multi(
            compiler,
            &recipe.launch.target,
            &recipe.prepared,
            budget,
        )?;
        hirsel_code_admission::prepared::check_used(recipe, &libraries.libraries, budget)?;
        let index_bytes = libraries.libraries.iter().map(|l| l.index_len()).sum();
        let objects = Arc::new(libraries);
        if let Some(stamp) = stamp {
            *cache = Some(CachedPrepared {
                stamp,
                objects: Arc::clone(&objects),
                index_bytes,
            });
        }
        Ok(Some(objects))
    }
}

/// Verify the closure of a recipe explicitly selected by a local build caller.
/// A local build reads no socket and owns the verified inputs it assembles.
pub fn admit_local(
    compiler: CompilerIdentity,
    store: &CodeStore,
    root: ContentHash,
    limits: &AdmissionLimits,
    semantics: &impl BackendSemantics,
) -> Result<VerifiedRelease, AdmissionError> {
    admit_local_with_verifier::<true>(
        store,
        root,
        limits,
        semantics,
        HostInstallation::Current(compiler),
        VerifyCore::Admission,
    )
}

/// Verify an assembled serving closure. A pack host has no authority to
/// compile or inspect foreign binaries, so refuse them before resolving inputs.
pub fn admit_local_serving(
    compiler: CompilerIdentity,
    store: &CodeStore,
    root: ContentHash,
    limits: &AdmissionLimits,
    semantics: &impl BackendSemantics,
) -> Result<VerifiedRelease, AdmissionError> {
    admit_local_with_verifier::<false>(
        store,
        root,
        limits,
        semantics,
        HostInstallation::Current(compiler),
        VerifyCore::Admission,
    )
}

pub(super) fn admit_local_with_verifier<const ASSEMBLY: bool>(
    store: &CodeStore,
    root: ContentHash,
    limits: &AdmissionLimits,
    semantics: &impl BackendSemantics,
    host: HostInstallation,
    verify_core: VerifyCore<'_>,
) -> Result<VerifiedRelease, AdmissionError> {
    admit_local_with_verifier_cached::<ASSEMBLY>(
        store,
        root,
        limits,
        semantics,
        host,
        verify_core,
        None,
    )
}

pub(super) fn admit_local_with_verifier_cached<const ASSEMBLY: bool>(
    store: &CodeStore,
    root: ContentHash,
    limits: &AdmissionLimits,
    semantics: &impl BackendSemantics,
    host: HostInstallation,
    verify_core: VerifyCore<'_>,
    prepared_cache: Option<&mut Option<CachedPrepared>>,
) -> Result<VerifiedRelease, AdmissionError> {
    let budget = budget(limits, None);
    let held = budget.debit();
    let phase = crate::meter::trace::span("admission recipe read");
    let bytes = read_recipe(store, root, limits.recipe_bytes, &held)?;
    let recipe = Recipe::decode(&bytes, &held).map_err(|e| {
        AdmissionError::from(e).with_limit_context(Some(root), Some(ObjectKind::Recipe), Some(root))
    })?;
    drop(phase);
    if !ASSEMBLY && recipe.has_foreign() {
        return Err(AdmissionError::Unsupported(
            "foreign input in a serving pack",
        ));
    }
    let phase = crate::meter::trace::span("admission prepared libraries");
    let prepared = host
        .resolve_cached(&recipe, &held, prepared_cache)
        .map_err(|e| e.with_limit_context(Some(root), None, None))?;
    drop(phase);
    let phase = crate::meter::trace::span("admission listing");
    let listing = listed_objects(root, &recipe, limits, &held)?;
    drop(phase);
    let source = std::sync::Arc::new(
        if matches!(verify_core, VerifyCore::Dev { hold: true, .. }) {
            BodySource::store_request(
                store.clone(),
                prepared.as_ref().map(|p| p.objects.clone()),
                &recipe.packs,
            )
        } else {
            BodySource::store(
                store.clone(),
                prepared.as_ref().map(|p| p.objects.clone()),
                &recipe.packs,
            )
        },
    );
    let request = std::sync::Arc::clone(&source);
    verify_release::<ASSEMBLY>(
        root,
        bytes,
        recipe,
        &listing,
        &held,
        semantics,
        verify_core,
        prepared.as_deref(),
        source,
        |kind, object, budget| {
            request.read_held(
                kind,
                object,
                budget,
                |kind, object, budget| match read_stored_object(store, kind, object, budget) {
                    Ok(bytes) => Ok(bytes),
                    Err(AdmissionError::Missing(_))
                        if prepared
                            .as_ref()
                            .is_some_and(|p| p.contains(kind, object.hash)) =>
                    {
                        read_stored_object(
                            &prepared.as_ref().unwrap().objects,
                            kind,
                            object,
                            budget,
                        )
                    }
                    Err(err) => Err(err),
                },
            )
        },
    )
}

/// Admit disk objects with the installation selected by an embedding host.
pub fn admit_local_installed(
    compiler: CompilerIdentity,
    store: &CodeStore,
    root: ContentHash,
    limits: &AdmissionLimits,
    semantics: &impl BackendSemantics,
    installed: &Installed,
) -> Result<VerifiedRelease, AdmissionError> {
    admit_local_with_verifier::<true>(
        store,
        root,
        limits,
        semantics,
        HostInstallation::Selected(installed, compiler),
        VerifyCore::Admission,
    )
}

impl AdmissionStore {
    /// Admit the complete recipe attested by the caller on the host control
    /// socket. The returned release can proceed to assembly.
    pub fn admit(
        &self,
        compiler: CompilerIdentity,
        connection: &mut ControlConnection,
        limits: &AdmissionLimits,
        semantics: &impl BackendSemantics,
    ) -> Result<AdmittedRelease<'_>, AdmissionError> {
        self.admit_from(
            connection,
            limits,
            semantics,
            HostInstallation::Current(compiler),
        )
    }

    pub(super) fn admit_from(
        &self,
        connection: &mut ControlConnection,
        limits: &AdmissionLimits,
        semantics: &impl BackendSemantics,
        host: HostInstallation<'_>,
    ) -> Result<AdmittedRelease<'_>, AdmissionError> {
        self.admit_exchange(
            connection,
            host,
            limits,
            deadline(limits)?,
            false,
            None,
            None,
            None,
            |_| Ok(()),
            |root, bytes, recipe, reservation, held| {
                let source = std::sync::Arc::new(reservation.body_source(&recipe.packs));
                verify_release::<true>(
                    root,
                    bytes,
                    recipe,
                    &reservation.objects,
                    held,
                    semantics,
                    VerifyCore::Admission,
                    reservation.prepared.as_ref(),
                    source,
                    |kind, object, budget| reservation.read(kind, object, budget),
                )
            },
        )
    }
}
