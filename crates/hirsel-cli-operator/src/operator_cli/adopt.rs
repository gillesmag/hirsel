//! Submit the external restore receipt as a fresh host registration. The
//! launcher verifies the claimed cut and retained image before exercising it.
use super::{
    config,
    context::Target,
    conversation::{Exchange, locate},
    finite::{Envelope, Failure},
    receipt::{Inputs, Location, Receipt, digest},
    wait::Wait,
};
use crate::{
    launcher::session::Wire,
    operator::{
        Answer, Ask, BucketCoordinates, CatalogStore, Input, Recovery, RestoreCode, RestoredBucket,
    },
};
use hirsel_cli_args::{AdoptOption as O, Request};
use hirsel_core_ids::hex;
use serde_json::{Value, json};
use std::{fs::File, path::Path};

fn id(raw: &str) -> Result<CatalogStore, Failure> {
    if raw.len() != 32 || !raw.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(Failure::input("receipt", "expected a 16-byte Store ID"));
    }
    let n = u128::from_str_radix(raw, 16).map_err(|e| Failure::input("receipt", e))?;
    Ok(CatalogStore {
        hi: (n >> 64) as u64,
        lo: n as u64,
    })
}
// A Directory child's destination is its group's directory, which the plan's group names.
/// A recovery's review facts. A Directory recovery restored into the adopted group's own
/// directory, which the evidence names relative to the host's state.
pub(super) fn evidence(p: &Recovery, group: &str) -> Value {
    let destination = match &p.bucket {
        Some(restored) => {
            let b = &restored.location;
            json!({"endpoint":b.endpoint, "region":b.aws_region, "bucket":b.name, "prefix":b.prefix})
        }
        None => crate::launcher::group_dir::leaf(group)
            .map_or(Value::Null, |leaf| json!(format!("groups/{leaf}/"))),
    };
    json!({"destination":destination,"child":format!("{:016x}{:016x}",p.child.hi,p.child.lo),"parent":format!("{:016x}{:016x}",p.parent.hi,p.parent.lo),
        "boundary":p.boundary,"branch":p.branch.to_string(),"version":p.cut.to_string(),"at_ms":p.at_ms.to_string(),
        "main_version":p.main_version.to_string(),"main_at_ms":p.main_at_ms.to_string(),"activation":p.activation.to_string(),
        "release_binding":p.release_binding,"attempt":p.attempt,"assembly":p.assembly.as_ref().map(|a|hex::encode(a)),
        "code":p.code.as_ref().map(|c|json!({"recipe":hex::encode(&c.recipe),"profile":c.profile}))})
}
// The receipt's recovery facts, and the Directory it restored into when it names one; a Bucket
// receipt's location waits for the profile `deploy.store` names.
fn read(
    path: &Path,
    assembly: Option<Vec<u8>>,
    code_source: Option<String>,
) -> Result<(Recovery, Result<String, BucketCoordinates>), Failure> {
    let doc: Value = serde_json::from_reader(File::open(path).map_err(Failure::io)?)
        .map_err(|e| Failure::input("receipt", e))?;
    let r = &doc["result"];
    if doc["v"] != hirsel_envelope::SCHEMA_VERSION {
        return Err(Failure::unsupported_version(format!(
            "expected a v{} restore receipt",
            hirsel_envelope::SCHEMA_VERSION
        )));
    }
    if doc["exit"] != 0 || r["publication"] != "Published" || r["verification"] != "store_graph" {
        return Err(Failure::input(
            "receipt",
            "expected a published restore receipt",
        ));
    }
    let field = |k: &str| {
        r[k].as_str()
            .ok_or_else(|| Failure::input("receipt", format!("missing {k}")))
    };
    let counter = |k| {
        field(k)?
            .parse::<u64>()
            .map_err(|e| Failure::input("receipt", e))
    };
    let child = id(field("child")?)?;
    let parent = id(field("parent")?)?;
    let attempt = field("attempt")?;
    if child == parent
        || !hex::decode(attempt).is_some_and(|v| v.len() == 16)
        || doc["operation"]["id"] != format!("store/{attempt}")
    {
        return Err(Failure::input(
            "receipt",
            "invalid fresh-child identity or attempt",
        ));
    }
    let activation = counter("activation")?;
    let code = if let Some(profile) = code_source {
        if !Path::new(&profile).is_absolute() || activation == 0 {
            return Err(Failure::input(
                "code-source",
                "expected an absolute Place source profile and an activated child",
            ));
        }
        let recipe = hex::decode(field("recipe")?)
            .filter(|root| root.len() == 32 && root.iter().any(|byte| *byte != 0))
            .ok_or_else(|| Failure::input("receipt", "expected a selected recipe digest"))?;
        Some(RestoreCode { recipe, profile })
    } else {
        None
    };
    let destination = if r["destination"].is_object() {
        let location: super::bucket::Coordinates = serde_json::from_value(r["destination"].clone())
            .map_err(|error| Failure::input("destination", error))?;
        location.validate()?;
        if location.prefix.is_empty() || assembly.is_none() || activation == 0 {
            return Err(Failure::input(
                "receipt",
                "Bucket adoption requires an activated child, a prefix and --assembly",
            ));
        }
        Err(BucketCoordinates {
            endpoint: location.endpoint,
            aws_region: location.region,
            name: location.bucket,
            prefix: location.prefix,
        })
    } else {
        let directory = field("destination")?;
        if !Path::new(directory).is_absolute() {
            return Err(Failure::input(
                "receipt",
                "expected an absolute Directory destination",
            ));
        }
        Ok(directory.to_owned())
    };
    let recovery = Recovery {
        parent,
        child,
        boundary: field("boundary")?.to_owned(),
        branch: counter("branch")?,
        cut: counter("version")?,
        at_ms: counter("at_ms")?,
        main_version: counter("main_version")?,
        main_at_ms: counter("main_at_ms")?,
        activation,
        release_binding: field("release_binding")?.to_owned(),
        attempt: attempt.to_owned(),
        assembly,
        bucket: None,
        code,
    };
    Ok((recovery, destination))
}

pub fn run(req: Request<O>) -> i32 {
    let json = req.options.contains(&O::Json);
    let mut env = Envelope::read("host adopt");
    if let Err(e) = propose(req, &mut env) {
        env.fail(e)
    }
    env.render(json)
}
fn propose(req: Request<O>, env: &mut Envelope) -> Result<(), Failure> {
    let (mut spec, mut context, mut request, mut wait, mut assembly) =
        (None, None, None, None, None);
    let mut code_source = None;
    let mut plan = false;
    let mut assignments = Vec::new();
    for opt in req.options {
        match opt {
            O::Setting(v) => assignments.push(v),
            O::AdoptSpec(v) => spec = Some(v),
            O::Context(v) => context = Some(v),
            O::RequestId(v) => request = Some(v),
            O::Wait(w) => wait = Some(Wait::start(w)?),
            O::AdoptAssembly(v) => {
                assembly = Some(hex::decode(&v).filter(|b| b.len() == 32).ok_or_else(|| {
                    Failure::input("assembly", "expected a 32-byte assembly identity")
                })?)
            }
            O::AdoptCodeSource(v) => code_source = Some(v),
            O::Plan => plan = true,
            O::Json => (),
        }
    }
    env.contract = if plan {
        super::finite::ContractMode::Plan
    } else if wait.is_some() {
        super::finite::ContractMode::Wait
    } else {
        super::finite::ContractMode::Submit
    };
    let spec = spec.ok_or_else(|| Failure::input("as", "a deployable manifest is required"))?;
    let path = req
        .positional
        .as_deref()
        .and_then(|p| p.strip_prefix('@'))
        .ok_or_else(|| Failure::input("receipt", "expected @RESTORE.json"))?;
    let (mut proof, destination) = read(Path::new(path), assembly, code_source)?;
    // A standalone Bucket child names its Bucket profile with `deploy.store=@PROFILE`; this is
    // adoption's own option, not a deploy setting, so it leaves the assignments here.
    let at = assignments
        .iter()
        .position(|value| value.starts_with("deploy.store="));
    let destination = match (destination, at) {
        (Err(location), Some(at)) => {
            let binding = assignments.remove(at);
            let profile = binding
                .strip_prefix("deploy.store=@")
                .filter(|value| Path::new(value).is_absolute())
                .ok_or_else(|| Failure::input("store", "expected an absolute Bucket profile"))?
                .to_owned();
            Err(RestoredBucket { location, profile })
        }
        (Ok(_), Some(_)) => {
            return Err(Failure::input(
                "store",
                "a Directory child keeps its Store in its group directory; restore into it and drop deploy.store",
            ));
        }
        (Err(_), None) => {
            return Err(Failure::input(
                "store",
                "expected --set deploy.store=@/absolute/bucket.json",
            ));
        }
        (Ok(directory), None) => Ok(directory),
    };
    let target = Target::resolve(context.as_deref())?;
    let authority = target.authority()?;
    let bounds = target.bounds(authority, wait.as_ref().map(Wait::observer))?;
    let declaration = config::group(Path::new(&spec), None, &assignments)?;
    let reg = declaration.registration;
    match destination {
        Err(bucket) => {
            if reg.record.is_some() || !reg.classes.is_empty() {
                return Err(Failure::input(
                    "as",
                    "a standalone Bucket Group requires no recording or child classes",
                ));
            }
            proof.bucket = Some(bucket);
        }
        Ok(directory) => {
            // The launcher serves a group from its group directory (launch.md "Group
            // directories"), so a Directory restored anywhere else would never be served.
            let group = Path::new(&bounds.state).join("groups").join(
                crate::launcher::group_dir::leaf(&reg.name).map_err(|e| Failure::input("as", e))?,
            );
            if Path::new(&directory) != group {
                return Err(Failure::input(
                    "store",
                    format!(
                        "the restored Directory {directory} is not the group's directory {}; restore into the group's directory",
                        group.display()
                    ),
                ));
            }
        }
    }
    let lines = declaration.approvals;
    let mut grants = hirsel_pkg::package_dir::Grants::default();
    for line in lines {
        if line.starts_with("Foreign=") || line.starts_with("Exec=") {
            grants
                .grant(&line)
                .map_err(|e| Failure::input("grants", e))?;
        }
    }
    let approvals = super::approvals(grants);
    let selection = super::observe::selection(Some(&reg.name))?;
    let id = super::request_id(request).map_err(|e| Failure::input("request-id", e))?;
    let loc = Location::new(authority, &id)?;
    let subject = if let Some(r) = loc.read()? {
        r.precondition()?
    } else {
        match target.query(
            authority,
            &Ask::ObserveGroup(reg.name.clone()),
            wait.as_ref(),
        )? {
            Answer::Precondition(p) => p,
            Answer::Error(c, e) => return Err(Failure::authority(c, e)),
            _ => return Err(Failure::damaged("expected group precondition")),
        }
    };
    if subject.name != reg.name
        || subject.predecessor.is_some()
        || selection
            .and_then(|(_, i)| i)
            .is_some_and(|i| i != subject.generation)
    {
        return Err(Failure::input(
            "as",
            "adoption requires a fresh group at the selected name",
        ));
    }
    let pre = hex::encode(&subject.encode());
    let input = Input::Recovered(proof);
    let input_digest = digest(&input);
    let ask = Ask::Register(
        id.clone(),
        Box::new(reg),
        input,
        approvals.foreign,
        approvals.exec,
        subject,
        plan,
    );
    loc.save(&Receipt {
        id: loc.id.clone(),
        intent_digest: digest(&ask),
        input_digest,
        subject: pre,
        inputs: Inputs {
            manifest: spec.into(),
            ..Default::default()
        },
    })?;
    loc.announce()?;
    locate(env, &target, &loc, authority, &id);
    Exchange {
        target: &target,
        authority,
        d: &id,
        upload: None,
        source: None,
        assets: None,
        location: &loc,
        wait: wait.as_ref(),
        plan,
    }
    .run(&ask, env)
}
