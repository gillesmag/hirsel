//! Domain-separated PRNG stream derivation and per-seed swarm profiles.
use hirsel_core_ids::ContentHash;
use hirsel_core_net::SplitMix64;

pub const DOMAIN_PROFILE: &str = "hirsel.sim-profile.v1";
pub const DOMAIN_UNIT_SCHED: &str = "hirsel.sim-unit-sched.v1";
pub const DOMAIN_UNIT_TASKS: &str = "hirsel.sim-unit-tasks.v1";
pub const DOMAIN_CLOCK_SKEW: &str = "hirsel.sim-clock-skew.v1";
pub const DOMAIN_NET: &str = "hirsel.sim-net.v1";
pub const DOMAIN_PHC: &str = "hirsel.sim-phc.v1";
pub const DOMAIN_UDP: &str = "hirsel.sim-udp.v1";
pub const DOMAIN_FS: &str = "hirsel.sim-fs.v1";

pub fn derive_seed(domain: &str, parts: &[&[u8]]) -> u64 {
    let digest = ContentHash::of_parts(domain, parts.iter().copied());
    u64::from_le_bytes([
        digest.0[0],
        digest.0[1],
        digest.0[2],
        digest.0[3],
        digest.0[4],
        digest.0[5],
        digest.0[6],
        digest.0[7],
    ])
}

pub fn derive_stream(domain: &str, parts: &[&[u8]]) -> SplitMix64 {
    let digest = ContentHash::of_parts(domain, parts.iter().copied());
    let seed = u64::from_le_bytes([
        digest.0[0],
        digest.0[1],
        digest.0[2],
        digest.0[3],
        digest.0[4],
        digest.0[5],
        digest.0[6],
        digest.0[7],
    ]);
    let stream = u64::from_le_bytes([
        digest.0[8],
        digest.0[9],
        digest.0[10],
        digest.0[11],
        digest.0[12],
        digest.0[13],
        digest.0[14],
        digest.0[15],
    ]);
    SplitMix64::new(seed, stream)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SimStrategy {
    Pct { depth: u8 },
    Uniform,
    AdversarialDelay,
}

impl SimStrategy {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pct { depth: 2 } => "pct2",
            Self::Pct { depth: 3 } => "pct3",
            Self::Pct { depth: 4 } => "pct4",
            Self::Pct { .. } => "pct",
            Self::Uniform => "uniform",
            Self::AdversarialDelay => "adversarial",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "pct" | "pct3" => Some(Self::Pct { depth: 3 }),
            "pct2" => Some(Self::Pct { depth: 2 }),
            "pct4" => Some(Self::Pct { depth: 4 }),
            "uniform" => Some(Self::Uniform),
            "adversarial" => Some(Self::AdversarialDelay),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SkewMode {
    Off,
    Bounded,
    Adversarial,
}

impl SkewMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Bounded => "bounded",
            Self::Adversarial => "adversarial",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "off" => Some(Self::Off),
            "bounded" => Some(Self::Bounded),
            "adversarial" => Some(Self::Adversarial),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SimProfile {
    pub strategy: SimStrategy,
    pub skew_mode: SkewMode,
    pub max_arrival_deferral: u32,
}

impl SimProfile {
    pub fn from_seed(root_seed: u64) -> Self {
        Self::from_seed_with_overrides(root_seed, None, None)
    }

    pub fn from_seed_with_overrides(
        root_seed: u64,
        strategy_override: Option<SimStrategy>,
        skew_override: Option<SkewMode>,
    ) -> Self {
        let mut rng = derive_stream(DOMAIN_PROFILE, &[&root_seed.to_le_bytes()]);
        let default_strategy = match rng.choose(100) {
            0..50 => SimStrategy::Pct {
                depth: (2 + rng.choose(3)) as u8,
            },
            50..80 => SimStrategy::Uniform,
            _ => SimStrategy::AdversarialDelay,
        };
        let default_skew = match rng.choose(100) {
            0..25 => SkewMode::Off,
            25..80 => SkewMode::Bounded,
            _ => SkewMode::Adversarial,
        };
        let strategy = strategy_override.unwrap_or(default_strategy);
        let skew_mode = skew_override.unwrap_or(default_skew);
        let max_arrival_deferral = match strategy {
            SimStrategy::AdversarialDelay => 32 + rng.choose(65) as u32,
            SimStrategy::Pct { .. } | SimStrategy::Uniform => 4 + rng.choose(13) as u32,
        };
        Self {
            strategy,
            skew_mode,
            max_arrival_deferral,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn domain_separation_produces_distinct_deterministic_streams() {
        let seed = 0x0000_0000_0000_002au64;
        let sched_a = derive_seed(DOMAIN_UNIT_SCHED, &[&seed.to_le_bytes()]);
        let sched_b = derive_seed(DOMAIN_UNIT_SCHED, &[&seed.to_le_bytes()]);
        assert_eq!(sched_a, sched_b);

        let net = derive_seed(DOMAIN_NET, &[&seed.to_le_bytes()]);
        let udp = derive_seed(DOMAIN_UDP, &[&seed.to_le_bytes()]);
        let fs = derive_seed(DOMAIN_FS, &[&seed.to_le_bytes()]);
        assert_ne!(sched_a, net);
        assert_ne!(net, udp);
        assert_ne!(udp, fs);

        let unit0 = derive_seed(
            DOMAIN_UNIT_TASKS,
            &[&seed.to_le_bytes(), &0u64.to_le_bytes()],
        );
        let unit1 = derive_seed(
            DOMAIN_UNIT_TASKS,
            &[&seed.to_le_bytes(), &1u64.to_le_bytes()],
        );
        assert_ne!(unit0, unit1);
    }

    #[test]
    fn profile_from_seed_is_deterministic_and_covers_all_variants() {
        let p1 = SimProfile::from_seed(42);
        let p2 = SimProfile::from_seed(42);
        assert_eq!(p1, p2);

        let mut saw_pct = false;
        let mut saw_uniform = false;
        let mut saw_adv = false;
        let mut saw_off = false;
        let mut saw_bounded = false;
        let mut saw_skew_adv = false;
        for seed in 0..256 {
            let p = SimProfile::from_seed(seed);
            match p.strategy {
                SimStrategy::Pct { depth } => {
                    assert!((2..=4).contains(&depth));
                    saw_pct = true;
                }
                SimStrategy::Uniform => saw_uniform = true,
                SimStrategy::AdversarialDelay => saw_adv = true,
            }
            match p.skew_mode {
                SkewMode::Off => saw_off = true,
                SkewMode::Bounded => saw_bounded = true,
                SkewMode::Adversarial => saw_skew_adv = true,
            }
        }
        assert!(saw_pct && saw_uniform && saw_adv);
        assert!(saw_off && saw_bounded && saw_skew_adv);
    }
}
