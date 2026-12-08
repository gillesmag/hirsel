use super::{
    context::Target,
    finite::{Effect, Envelope, Failure, RetryPolicy},
};
use crate::operator::{Answer, Ask, ForkBudget, QuotaLimits, QuotaRate};
use hirsel_cli_args::{QuotaOption as O, Request};
use serde_json::json;

pub fn run(req: Request<O>) -> i32 {
    let json = req.options.contains(&O::Json);
    let mut env = Envelope::read(req.command.name);
    env.contract = hirsel_cli_args::default_contract(req.command.name);
    if let Err(mut failure) = exchange(req, &mut env) {
        if env.outcome.effect == Effect::Possible {
            failure.refusal.retry = RetryPolicy::Read;
        }
        env.fail(failure);
    }
    env.render(json)
}

fn count(field: &'static str, text: &str) -> Result<u64, Failure> {
    if !text.is_empty()
        && text.bytes().all(|byte| byte.is_ascii_digit())
        && let Ok(n) = text.parse::<u64>()
    {
        return Ok(n);
    }
    Err(Failure::input(field, "expected a decimal u64"))
}

#[derive(Default)]
struct ForkOptions {
    capture_bytes: Option<u64>,
    reseal_bytes: Option<u64>,
    workers: Option<u64>,
    job_capture_bytes: Option<u64>,
    job_reseal_bytes: Option<u64>,
}

impl ForkOptions {
    fn budget(self) -> Result<Option<ForkBudget>, Failure> {
        match (
            self.capture_bytes,
            self.reseal_bytes,
            self.workers,
            self.job_capture_bytes,
            self.job_reseal_bytes,
        ) {
            (None, None, None, None, None) => Ok(None),
            (
                Some(capture_bytes),
                Some(reseal_bytes),
                Some(workers),
                Some(job_capture_bytes),
                Some(job_reseal_bytes),
            ) => Ok(Some(ForkBudget {
                capture_bytes,
                reseal_bytes,
                workers,
                job_capture_bytes,
                job_reseal_bytes,
            })),
            _ => Err(Failure::input(
                "fork",
                "supply the tenant capture, reseal and worker limits and both per-job byte limits together",
            )),
        }
    }
}

fn exchange(req: Request<O>, env: &mut Envelope) -> Result<(), Failure> {
    let tenant = req
        .positional
        .filter(|tenant| !tenant.is_empty())
        .ok_or_else(|| Failure::input("tenant", "expected a tenant key"))?;
    let (mut context, mut groups, mut live, mut template_bytes, mut calls, mut window) =
        (None, None, None, None, None, None);
    let mut fork = ForkOptions::default();
    for opt in req.options {
        match opt {
            O::Context(name) => context = Some(name),
            O::Json => {}
            O::QuotaGroups(n) => groups = Some(count("groups", &n)?),
            O::QuotaLive(n) => live = Some(count("live", &n)?),
            O::QuotaTemplateBytes(n) => template_bytes = Some(count("template-bytes", &n)?),
            O::ForkCaptureBytes(n) => fork.capture_bytes = Some(count("fork-capture-bytes", &n)?),
            O::ForkResealBytes(n) => fork.reseal_bytes = Some(count("fork-reseal-bytes", &n)?),
            O::ForkWorkers(n) => fork.workers = Some(count("fork-workers", &n)?),
            O::ForkJobCaptureBytes(n) => {
                fork.job_capture_bytes = Some(count("fork-job-capture-bytes", &n)?)
            }
            O::ForkJobResealBytes(n) => {
                fork.job_reseal_bytes = Some(count("fork-job-reseal-bytes", &n)?)
            }
            O::QuotaDeployCalls(n) => calls = Some(count("deploy-calls", &n)?),
            O::QuotaWindowMs(n) => window = Some(count("window-ms", &n)?),
        }
    }
    let ask = match req.command.name {
        "host quota get" => Ask::QuotaGet(tenant.clone()),
        "host quota clear" => Ask::QuotaClear(tenant.clone()),
        "host quota set" => {
            let groups = groups.ok_or_else(|| Failure::input("groups", "supply --groups N"))?;
            let live = live.ok_or_else(|| Failure::input("live", "supply --live N"))?;
            let deploy_rate = match (calls, window) {
                (None, None) => None,
                (Some(_), Some(0)) => {
                    return Err(Failure::input("window-ms", "expected a positive duration"));
                }
                (Some(calls), Some(window_ms)) => Some(QuotaRate { calls, window_ms }),
                _ => {
                    return Err(Failure::input(
                        "deploy rate",
                        "supply --deploy-calls and --window-ms together",
                    ));
                }
            };
            Ask::QuotaSet(
                tenant.clone(),
                QuotaLimits {
                    groups,
                    live,
                    template_bytes,
                    deploy_rate,
                    fork: fork.budget()?,
                },
            )
        }
        _ => unreachable!("host quota command"),
    };
    let target = Target::resolve(context.as_deref())?;
    let authority = target.authority()?;
    env.set_target(json!(target));
    let mut conn = target.open(authority, None)?;
    let mutation = !matches!(ask, Ask::QuotaGet(_));
    if mutation {
        env.outcome.effect = Effect::Possible;
    }
    target.send(&mut conn, authority, &ask)?;
    let (limits, usage) = match conn
        .recv()
        .map_err(Failure::io)?
        .ok_or_else(Failure::disconnected)?
    {
        Answer::Quota(answer_tenant, limits, usage) if answer_tenant == tenant => (limits, usage),
        Answer::Error(class, detail) => {
            env.outcome.effect = Effect::None;
            return Err(Failure::authority(class, detail));
        }
        _ => {
            return Err(Failure::damaged(
                "expected quota and usage for the requested tenant",
            ));
        }
    };
    env.set_result(json!({
        "tenant": tenant,
        "limits": limits.map(|limits| json!({
            "groups": limits.groups.to_string(),
            "live": limits.live.to_string(),
            "template_bytes": limits.template_bytes.map(|n| n.to_string()),
            "fork": limits.fork.map(|fork| json!({
                "capture_bytes": fork.capture_bytes.to_string(),
                "reseal_bytes": fork.reseal_bytes.to_string(),
                "workers": fork.workers.to_string(),
                "job_capture_bytes": fork.job_capture_bytes.to_string(),
                "job_reseal_bytes": fork.job_reseal_bytes.to_string(),
            })),
            "deploy_rate": limits.deploy_rate.map(|rate| json!({
                "calls": rate.calls.to_string(),
                "window_ms": rate.window_ms.to_string(),
            })),
        })),
        "usage": {
            "groups": usage.groups.to_string(),
            "live": usage.live.to_string(),
            "template_bytes": usage.template_bytes.to_string(),
            "deploy_until_ms": usage.deploy_until_ms.to_string(),
            "deploy_calls": usage.deploy_calls.to_string(),
            "fork_capture_bytes": usage.fork_capture_bytes.to_string(),
            "fork_reseal_bytes": usage.fork_reseal_bytes.to_string(),
            "fork_workers": usage.fork_workers.to_string(),
        },
    }));
    if mutation {
        env.set_outcome("Committed", Effect::Committed);
    }
    Ok(())
}
