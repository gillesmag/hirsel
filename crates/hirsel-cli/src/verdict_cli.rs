//! Generic CLI hook (`hirsel cache verdict get/put`) for external verifiers
//! (TLC, Lean, Z3, …) to read and publish content-addressed `VerdictRecord`s
//! under any `host:` or `tool:` verify domain while enforcing positive-only
//! outcomes, trust tiers, and `verdict_epochs`.
use hirsel_cli_args::{CacheOption, Request};
use hirsel_core_driver::remote::{
    self, Basis,
    verdict::{self, Blob, Domain, Evidence, Metrics, Outcome, Record, Tier},
};
use hirsel_core_ids::{ContentHash, encoding};
use hirsel_envelope::{
    ContractMode, DiagnosticKind, Effect, Envelope, ExitClass, RefusalCode, RetryPolicy,
};
use hirsel_pkg::package_store::Transport;
use hirsel_store::{Store, collect};
use hirsel_test_runner::test_run::TestCache;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

type Error = Box<dyn std::error::Error>;

fn parse_hash(flag: &str, hex: &str) -> Result<ContentHash, Error> {
    let bad = || format!("{flag} `{hex}` is not 64 hex digits");
    if hex.len() != 64 {
        return Err(bad().into());
    }
    let mut bytes = [0u8; 32];
    for (i, byte) in bytes.iter_mut().enumerate() {
        *byte = u8::from_str_radix(hex.get(2 * i..2 * i + 2).ok_or_else(bad)?, 16)
            .map_err(|_| bad())?;
    }
    Ok(ContentHash(bytes))
}

fn load_blob(
    blob: Blob,
    mem: &BTreeMap<ContentHash, Vec<u8>>,
    store: Option<&Store>,
) -> Result<Option<Vec<u8>>, Error> {
    if let Some(bytes) = mem.get(&blob.hash) {
        return Ok((Blob::of(bytes) == blob).then(|| bytes.clone()));
    }
    if let Some(store) = store {
        return Ok(blob.load(store)?);
    }
    Ok(None)
}

fn encode_record(record: &Record) -> Result<Vec<u8>, Error> {
    let mut out = Vec::new();
    encoding::write_fixed_vec(&mut out, record)?;
    Ok(out)
}

fn write_optional(path: Option<&Path>, bytes: &[u8]) -> Result<(), Error> {
    if let Some(path) = path {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)?;
        }
        fs::write(path, bytes)?;
    }
    Ok(())
}

pub(crate) fn run(request: Request<CacheOption>) -> Result<i32, Error> {
    let mut domain_arg = None;
    let mut key_arg = None;
    let mut config_arg = None;
    let mut outcome_arg = None;
    let mut wall_ms = 0u64;
    let mut stdout_path = None;
    let mut stderr_path = None;
    let mut tier_arg = None;
    let mut test_cache = None;
    let mut offline = false;
    let mut no_write = false;
    let mut signed_only = false;
    let mut json = false;

    for option in request.options {
        match option {
            CacheOption::VerdictDomain(v) => domain_arg = Some(v),
            CacheOption::VerdictKey(v) => key_arg = Some(v),
            CacheOption::VerdictConfig(v) => config_arg = Some(v),
            CacheOption::VerdictOutcome(v) => outcome_arg = Some(v),
            CacheOption::VerdictWallMs(v) => {
                wall_ms = v
                    .parse::<u64>()
                    .map_err(|_| format!("invalid --wall-ms `{v}`"))?;
            }
            CacheOption::VerdictStdout(v) => stdout_path = Some(PathBuf::from(v)),
            CacheOption::VerdictStderr(v) => stderr_path = Some(PathBuf::from(v)),
            CacheOption::VerdictTier(v) => tier_arg = Some(v),
            CacheOption::SignedOnly => {
                signed_only = true;
                no_write = true;
            }
            CacheOption::TestCache(v) => test_cache = Some(PathBuf::from(v)),
            CacheOption::Offline => offline = true,
            CacheOption::NoCacheWrite => no_write = true,
            CacheOption::Json => json = true,
            _ => unreachable!("cache verdict options"),
        }
    }

    let domain: Domain = domain_arg
        .ok_or("cache verdict requires --domain")?
        .parse()?;
    let raw_key = parse_hash("--key", &key_arg.ok_or("cache verdict requires --key")?)?;
    let config_filter = config_arg
        .as_deref()
        .map(|hex| parse_hash("--config", hex))
        .transpose()?;
    let tier = tier_arg.as_deref().map(str::parse::<Tier>).transpose()?;

    let store_root = collect::user()?;
    let pass_root = test_cache.unwrap_or_else(|| store_root.clone());
    let mut cache_config = hirsel_config_schema::user_config::load()?.and_then(|c| c.cache);
    // A mirror supplies signed pack bytes. Only the operator config supplies policy.
    if signed_only
        && let Some(path) = std::env::var_os("HIRSEL_VERDICT_MIRROR")
        && let Some(config) = cache_config.as_mut()
    {
        let path = Path::new(&path);
        if !path.is_absolute() {
            return Err("verdict mirror requires an absolute directory".into());
        }
        config.url = format!("file://{}", path.to_str().ok_or("non-UTF8 verdict mirror")?);
        config.read_auth = None;
    }
    let epochs = remote::verdict_epochs(cache_config.as_ref())?;
    let epoch = epochs.get(&domain.epoch_name()).copied().unwrap_or(0);
    let verdict_key = verdict::key(&domain, raw_key, epoch);

    if no_write && let Some(cfg) = cache_config.as_mut() {
        cfg.signing_key = None;
        cfg.write_auth = None;
    }
    let transport = if offline {
        Transport::offline()
    } else {
        Transport::online()
    };
    let mut remote = remote::for_domain(
        &transport,
        cache_config,
        Default::default(),
        domain.clone(),
        Some(&store_root),
    )?;
    if no_write {
        remote = remote.map(|r| Arc::new(r.without_cache_writes()));
    }

    match request.command.name {
        "cache verdict put" => put(PutArgs {
            domain,
            raw_key,
            verdict_key,
            config_hash: config_filter.unwrap_or(raw_key),
            epoch,
            outcome_json: outcome_arg.ok_or("cache verdict put requires --outcome")?,
            wall_ms,
            stdout_path,
            stderr_path,
            tier,
            pass_root,
            remote,
            json,
        }),
        "cache verdict get" => get(GetArgs {
            domain,
            raw_key,
            verdict_key,
            config_filter,
            epoch,
            min_tier: tier.unwrap_or(Tier::Local),
            signed_only,
            stdout_path,
            stderr_path,
            pass_root,
            remote,
            no_write,
            json,
        }),
        _ => unreachable!("cache verdict subcommand"),
    }
}

struct PutArgs {
    domain: Domain,
    raw_key: ContentHash,
    verdict_key: ContentHash,
    config_hash: ContentHash,
    epoch: u64,
    outcome_json: String,
    wall_ms: u64,
    stdout_path: Option<PathBuf>,
    stderr_path: Option<PathBuf>,
    tier: Option<Tier>,
    pass_root: PathBuf,
    remote: Option<Arc<remote::Remote>>,
    json: bool,
}

fn put(args: PutArgs) -> Result<i32, Error> {
    let outcome: Outcome = serde_json::from_str(&args.outcome_json)
        .map_err(|e| format!("invalid positive --outcome JSON: {e}"))?;
    if !outcome.valid() {
        return Err("invalid verdict --outcome: violates positive outcome constraints".into());
    }
    let signing_remote = args
        .remote
        .as_deref()
        .filter(|remote| remote.has_tester_signer());
    let (effective_tier, publish) = match args.tier {
        Some(Tier::Local) => (Tier::Local, false),
        Some(requested) => {
            let remote = signing_remote.ok_or_else(|| {
                format!(
                    "tier {} requires a configured signing tester remote",
                    requested.name()
                )
            })?;
            if requested != remote.tier() {
                return Err(format!(
                    "cannot put tier {} verdict on a {} remote session",
                    requested.name(),
                    remote.tier().name()
                )
                .into());
            }
            (requested, true)
        }
        None => match signing_remote {
            Some(remote) => (remote.tier(), true),
            None => (Tier::Local, false),
        },
    };

    TestCache::open(&args.pass_root)
        .ok_or("test cache directory must be a private directory owned by this user")?;
    let store = Store::cas(&args.pass_root)?;
    let stdout_bytes = match &args.stdout_path {
        Some(path) => fs::read(path)?,
        None => Vec::new(),
    };
    let stderr_bytes = match &args.stderr_path {
        Some(path) => fs::read(path)?,
        None => Vec::new(),
    };
    let evidence = Evidence {
        stdout: Blob::save(&stdout_bytes, &store)?,
        stderr: Blob::save(&stderr_bytes, &store)?,
        laws: Blob::save(&[], &store)?,
        coverage: Blob::save(&[], &store)?,
    };
    let metrics = Metrics {
        original_wall_ms: args.wall_ms,
    };
    let record = Record::new(
        args.verdict_key,
        args.config_hash,
        args.domain.clone(),
        args.epoch,
        Basis::default(),
        outcome.clone(),
        metrics,
        evidence,
    );
    let encoded = encode_record(&record)?;
    store.put_keyed(args.verdict_key, &encoded)?;
    store.commit()?;
    if publish && let Some(remote) = signing_remote {
        remote.publish_test_verdicts(&store, std::iter::once(args.verdict_key));
    }
    if args.json {
        let mut reply = Envelope::ok(
            "cache verdict put",
            ContractMode::Execute,
            Some(serde_json::json!({
                "stored": true,
                "published": publish,
                "key": args.raw_key.to_string(),
                "verdict_key": args.verdict_key.to_string(),
                "config": args.config_hash.to_string(),
                "domain": args.domain.to_string(),
                "tier": effective_tier.name(),
                "epoch": args.epoch,
                "outcome": outcome,
                "metrics": metrics,
            })),
        );
        reply.outcome = hirsel_envelope::Outcome::new("Stored", Effect::Committed);
        return Ok(hirsel_cli_args::render::emit_json(&mut reply));
    } else {
        println!(
            "stored {} {} {}",
            args.domain,
            effective_tier.name(),
            args.verdict_key
        );
    }
    Ok(0)
}

struct GetArgs {
    domain: Domain,
    raw_key: ContentHash,
    verdict_key: ContentHash,
    config_filter: Option<ContentHash>,
    epoch: u64,
    min_tier: Tier,
    signed_only: bool,
    stdout_path: Option<PathBuf>,
    stderr_path: Option<PathBuf>,
    pass_root: PathBuf,
    remote: Option<Arc<remote::Remote>>,
    no_write: bool,
    json: bool,
}

fn get(args: GetArgs) -> Result<i32, Error> {
    let matches_claim = |record: &Record| {
        record.key == args.verdict_key
            && record.domain == args.domain
            && record.epoch == args.epoch
            && args
                .config_filter
                .is_none_or(|expected| record.config == expected)
            && record.tier >= args.min_tier
    };

    let mut found: Option<(Record, String, Vec<u8>, Vec<u8>)> = None;

    if !args.signed_only
        && args.min_tier == Tier::Local
        && TestCache::read_only(&args.pass_root).is_some()
        && !args
            .pass_root
            .join("disputes")
            .join(args.verdict_key.to_string())
            .is_file()
    {
        let store = Store::flat_reader(&args.pass_root);
        if let Some(bytes) = store.get(args.verdict_key)?
            && let Some(record) = Record::parse(&bytes)
            && matches_claim(&record)
            && remote::trusts(args.remote.as_deref(), &record.basis, record.tier)
            && let Some(stdout) = load_blob(record.evidence.stdout, &BTreeMap::new(), Some(&store))?
            && let Some(stderr) = load_blob(record.evidence.stderr, &BTreeMap::new(), Some(&store))?
        {
            found = Some((record, "local".to_owned(), stdout, stderr));
        }
    }

    if found.is_none()
        && let Some(remote) = args.remote.as_deref()
    {
        // An authoritative read reopens the signed pack, including its blobs.
        // Keep consulting the configured pass root for tester-specific disputes.
        let store = if args.signed_only {
            None
        } else if args.no_write {
            TestCache::read_only(&args.pass_root).map(|_| Store::flat_reader(&args.pass_root))
        } else if TestCache::open(&args.pass_root).is_some() {
            Some(Store::cas(&args.pass_root)?)
        } else {
            None
        };
        let disputed = |tester: ContentHash| {
            args.pass_root
                .join("disputes/remote")
                .join(tester.to_string())
                .join(args.verdict_key.to_string())
                .is_file()
        };
        for received in remote.verdicts(
            store.as_ref(),
            args.verdict_key,
            true,
            !args.no_write,
            disputed,
        )? {
            if !matches_claim(&received.record) {
                continue;
            }
            let Some(stdout) = load_blob(
                received.record.evidence.stdout,
                &received.blobs,
                store.as_ref(),
            )?
            else {
                continue;
            };
            let Some(stderr) = load_blob(
                received.record.evidence.stderr,
                &received.blobs,
                store.as_ref(),
            )?
            else {
                continue;
            };
            if load_blob(
                received.record.evidence.laws,
                &received.blobs,
                store.as_ref(),
            )?
            .is_none()
                || load_blob(
                    received.record.evidence.coverage,
                    &received.blobs,
                    store.as_ref(),
                )?
                .is_none()
            {
                continue;
            }
            found = Some((received.record, received.origin.to_string(), stdout, stderr));
            break;
        }
    }

    let Some((record, origin, stdout, stderr)) = found else {
        if args.json {
            let mut reply = Envelope::read("cache verdict get");
            reply.result = Some(serde_json::json!({
                "hit": false,
                "key": args.raw_key.to_string(),
                "verdict_key": args.verdict_key.to_string(),
                "domain": args.domain.to_string(),
                "epoch": args.epoch,
            }));
            reply.fail_simple(
                RefusalCode::VerdictMissing,
                ExitClass::Negative,
                DiagnosticKind::Refusal,
                "no admitted verdict matched the request",
                RetryPolicy::None,
                None,
            );
            return Ok(hirsel_cli_args::render::emit_json(&mut reply));
        }
        return Ok(1);
    };

    write_optional(args.stdout_path.as_deref(), &stdout)?;
    write_optional(args.stderr_path.as_deref(), &stderr)?;
    if args.json {
        let mut reply = Envelope::read("cache verdict get");
        reply.result = Some(serde_json::json!({
            "hit": true,
            "key": args.raw_key.to_string(),
            "verdict_key": args.verdict_key.to_string(),
            "config": record.config.to_string(),
            "domain": record.domain.to_string(),
            "tier": record.tier.name(),
            "epoch": record.epoch,
            "outcome": record.outcome,
            "metrics": record.metrics,
            "origin": origin,
            "basis": record.basis,
            "evidence": record.evidence,
        }));
        return Ok(hirsel_cli_args::render::emit_json(&mut reply));
    } else {
        println!(
            "hit {} {} {} ({})",
            record.domain,
            record.tier.name(),
            args.verdict_key,
            origin
        );
    }
    Ok(0)
}
