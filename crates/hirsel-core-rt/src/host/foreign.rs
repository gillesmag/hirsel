//! Foreign execution resources owned by one native run.
use crate::foreign::{handles, helpers};

pub(crate) struct Run {
    pub(crate) handles: handles::Handles,
    pub(crate) helpers: Option<helpers::Helpers>,
    #[cfg(target_os = "linux")]
    pub(crate) wasm_stack: usize,
    #[cfg(target_os = "linux")]
    pub(crate) engine: std::sync::OnceLock<Box<dyn std::any::Any + Send + Sync>>,
}

impl Run {
    pub(crate) fn new(
        waits: bool,
        settings: hirsel_core_ids::foreign_settings::ForeignSettings,
    ) -> std::io::Result<Self> {
        let settings = settings.check().map_err(std::io::Error::other)?;
        Ok(Self {
            handles: handles::Handles::default(),
            helpers: waits
                .then(|| helpers::Helpers::start(settings))
                .transpose()?,
            #[cfg(target_os = "linux")]
            engine: Default::default(),
            #[cfg(target_os = "linux")]
            wasm_stack: settings.wasm_stack as usize,
        })
    }
}
