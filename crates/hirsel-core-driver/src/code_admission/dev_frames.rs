use super::*;

/// The last successful admission's frame facts in this compiler session.
#[derive(Default)]
pub struct DevFrames {
    compiler: Option<CompilerIdentity>,
    frames: hirsel_code_admission::DevFrames,
    prepared: Option<super::prepared::CachedPrepared>,
}

impl DevFrames {
    /// Verify a serving closure using this session's previous facts.
    /// The serving verifier still refuses foreign input before resolving it.
    pub fn admit_serving(
        &mut self,
        compiler: CompilerIdentity,
        store: &CodeStore,
        root: ContentHash,
        limits: &super::AdmissionLimits,
    ) -> Result<VerifiedRelease, AdmissionError> {
        self.checked_by(compiler);
        let verified = super::prepared::admit_local_with_verifier_cached::<false>(
            store,
            root,
            limits,
            &NativeSemantics,
            HostInstallation::Current(compiler),
            VerifyCore::Dev {
                frames: &mut self.frames,
                reread: !store.is_cache(),
                hold: false,
            },
            Some(&mut self.prepared),
        );
        self.compiler = Some(compiler);
        verified
    }

    fn checked_by(&mut self, compiler: CompilerIdentity) {
        if self.compiler != Some(compiler) {
            *self = Self {
                compiler: Some(compiler),
                ..Self::default()
            };
        }
    }

    pub(crate) fn admit(
        &mut self,
        compiler: CompilerIdentity,
        store: &CodeStore,
        root: ContentHash,
    ) -> Result<VerifiedRelease, AdmissionError> {
        self.checked_by(compiler);
        let verified = super::prepared::admit_local_with_verifier_cached::<true>(
            store,
            root,
            &limits::local_admission_limits(),
            &NativeSemantics,
            HostInstallation::Current(compiler),
            VerifyCore::Dev {
                frames: &mut self.frames,
                reread: !store.is_cache(),
                hold: true,
            },
            Some(&mut self.prepared),
        );
        self.compiler = Some(compiler);
        verified
    }
}
