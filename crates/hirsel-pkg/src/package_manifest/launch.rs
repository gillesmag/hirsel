use super::cfg;

#[derive(Clone, Default)]
pub struct ManifestLaunch {
    pub deploy: Option<cfg::Deploy>,
    pub root_limit: Option<u64>,
    pub sizing: Option<hirsel_core_ids::DefPath>,
    pub n_place: Option<u64>,
    pub recording: Option<bool>,
    pub workers: Option<u32>,
    pub compute: Option<cfg::Compute>,
}

impl ManifestLaunch {
    pub(super) fn read(
        deploy: Option<cfg::Deploy>,
        build: Option<cfg::Build>,
        place: Option<cfg::Place>,
        compute: Option<cfg::Compute>,
    ) -> Result<Self, String> {
        use hirsel_config_schema::launch::{BUILD_ROOT, BUILD_WORKERS, PLACE_BYTES};
        let root_limit = build
            .as_ref()
            .and_then(|b| b.root_limit)
            .map(|value| BUILD_ROOT.check(value))
            .transpose()?;
        let workers = build
            .as_ref()
            .and_then(|b| b.workers)
            .map(|value| BUILD_WORKERS.check(u64::from(value)).map(|v| v as u32))
            .transpose()?;
        let n_place = place
            .and_then(|p| p.n_place)
            .map(|value| PLACE_BYTES.check(value))
            .transpose()?;
        if let Some(compute) = &compute
            && !(1..=hirsel_config_schema::COMPUTE_WIRE_BYTES_MAX).contains(&compute.wire_bytes)
        {
            return Err(format!(
                "compute.wire_bytes: {} is outside 1 through {}",
                compute.wire_bytes,
                hirsel_config_schema::COMPUTE_WIRE_BYTES_MAX
            ));
        }
        Ok(Self {
            deploy,
            root_limit,
            sizing: None,
            n_place,
            recording: build.and_then(|b| b.recording),
            workers,
            compute,
        })
    }
}
