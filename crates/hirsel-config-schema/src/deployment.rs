//! Desired catalog rows hashed before a host allocates listeners or directories.
use crate::{Config, Limits, pkg_v1};
use hirsel_core_layout::{OutputKind, Target};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

#[derive(Default)]
pub struct Settings {
    pub target: Option<String>,
    /// Group release allowance keyed by stack member or standalone package name.
    pub memory_bytes: BTreeMap<String, u64>,
}

pub struct DesiredPlan {
    pub is_stack: bool,
    pub rows: BTreeMap<String, Value>,
    pub digest: [u8; 32],
    pub canonical: Vec<u8>,
}

/// Recover the declaring package from the checked desired rows retained by a registration.
/// A standalone row is keyed by package name, a stack row by its exact member name.
pub fn member_package(canonical: &[u8], group: &str) -> Result<pkg_v1::Package, String> {
    let (_, rows): (String, BTreeMap<String, Value>) =
        serde_json::from_slice(canonical).map_err(|e| e.to_string())?;
    rows.into_iter()
        .find(|(key, _)| key.rsplit('/').next() == Some(group))
        .and_then(|(_, row)| pkg_v1::Package::from_value(&row["package"]))
        .ok_or_else(|| format!("missing deployment package for {group}"))
}

fn some(value: &Value) -> Option<&Value> {
    (value["case"] == "Some").then(|| &value["fields"][0])
}

/// Lower a checked declaration using only its bytes and explicit settings.
pub fn lower(bytes: &[u8], settings: &Settings) -> Result<DesiredPlan, String> {
    let checked = hirsel_data::decode(
        bytes,
        &[pkg_v1::Package::schema(), pkg_v1::Stack::schema()],
        Limits::default(),
    )
    .map_err(|report| report.render(None, bytes))?;
    let value = &checked.value;
    let mut rows = BTreeMap::new();
    let is_stack = checked.schema.root() == "Stack";
    if is_stack {
        for entry in value["members"].as_array().expect("checked stack members") {
            let name = entry[0].as_str().expect("member name");
            let member = &entry[1];
            let row = row(
                name,
                &member["package"],
                member["role"]["case"].as_str().expect("member role"),
                some(&member["recipe"]),
                some(&member["target"]).or_else(|| some(&value["target"])),
                some(&member["secrets"]),
                some(&member["tenant"]),
                some(&member["trusted"]),
                some(&member["assets"]),
                settings,
            )?;
            rows.insert(name.to_owned(), row);
        }
    } else {
        let name = value["name"].as_str().expect("package name");
        let row = row(
            name, value, "Root", None, None, None, None, None, None, settings,
        )?;
        let deploy = &row["package"]["deploy"]["fields"][0];
        if ["jobs", "readiness"].iter().any(|key| {
            some(&deploy[key])
                .and_then(Value::as_array)
                .is_some_and(|v| !v.is_empty())
        }) || !deploy["places"]
            .as_array()
            .expect("checked classes")
            .is_empty()
        {
            return Err(format!("{name}: member references require a Stack"));
        }
        rows.insert(name.to_owned(), row);
    }
    if let Some(name) = settings
        .memory_bytes
        .keys()
        .find(|name| !rows.contains_key(*name))
    {
        return Err(format!("memory setting refers to unknown Place {name}"));
    }
    let bytes = serde_json::to_vec(&("hirsel.deploy.desired.v1", &rows))
        .expect("catalog values encode as JSON");
    Ok(DesiredPlan {
        is_stack,
        rows,
        digest: Sha256::digest(&bytes).into(),
        canonical: bytes,
    })
}

#[allow(clippy::too_many_arguments)]
fn row(
    name: &str,
    package: &Value,
    role: &str,
    recipe: Option<&Value>,
    target: Option<&Value>,
    secrets: Option<&Value>,
    tenant: Option<&Value>,
    trusted: Option<&Value>,
    assets: Option<&Value>,
    settings: &Settings,
) -> Result<Value, String> {
    let mut package = package.clone();
    if some(&package["program"]).is_none() || some(&package["deploy"]).is_none() {
        return Err(format!(
            "{name}: a deployable member requires Program and Deploy"
        ));
    }
    if let Some(tenant) = tenant
        && some(&package["deploy"]["fields"][0]["tenant"]).is_none()
    {
        package["deploy"]["fields"][0]["tenant"] = json!({"case":"Some","fields":[tenant]});
    }
    if let Some(trusted) = trusted
        && some(&package["deploy"]["fields"][0]["trusted"]).is_none()
    {
        package["deploy"]["fields"][0]["trusted"] = json!({"case":"Some","fields":[trusted]});
    }
    if let Some(assets) = assets {
        package["deploy"]["fields"][0]["assets"] = json!({"case":"Some","fields":[assets]});
    }
    if let Some(bytes) = settings.memory_bytes.get(name) {
        if *bytes == 0 {
            return Err(format!("{name}: memory_bytes must be positive"));
        }
        package["deploy"]["fields"][0]["memory_bytes"] =
            json!({"case":"Some","fields":[bytes.to_string()]});
    }
    let target = target.and_then(Value::as_str);
    if let (Some(declared), Some(selected)) = (target, &settings.target)
        && declared != selected
    {
        return Err(format!(
            "{name}: incompatible target {declared} for {selected}"
        ));
    }
    let target = target.or(settings.target.as_deref());
    if let Some(triple) = target {
        Target::from_triple(triple)
            .ok_or_else(|| format!("{name}: unknown target {triple}"))?
            .admits(OutputKind::Executable)
            .map_err(str::to_owned)?;
    }
    Ok(json!({"package":package, "role":role, "recipe":recipe, "target":target, "secrets":secrets}))
}
