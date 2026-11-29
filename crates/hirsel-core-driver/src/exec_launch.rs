//! Immutable build binding and the separate launch approval for Exec.
use crate::{NativeOptions, NativeStop};
use hirsel_core_net::exec::Request;
use std::borrow::Cow;
use std::path::Path;

impl NativeOptions {
    pub(crate) fn with_bound_exec(&self) -> Result<Cow<'_, Self>, NativeStop> {
        if self.exec_grants.iter().any(|grant| grant.policy.is_none()) {
            let mut bound = self.clone();
            bound.bind_exec()?;
            Ok(Cow::Owned(bound))
        } else {
            Ok(Cow::Borrowed(self))
        }
    }
}

use hirsel_core_ir::release_recipe::{GrantKind, Recipe};
use std::collections::BTreeSet;

fn configured(recipe: &Recipe) -> impl Iterator<Item = (String, [u8; 32])> + '_ {
    recipe
        .launch
        .grants
        .iter()
        .filter(|grant| grant.kind == GrantKind::Exec)
        .filter_map(|grant| {
            let [file, names @ ..] = grant.values.as_slice() else {
                return None;
            };
            Some((format!("{file} {}", names.join(",")), grant.policy?.0))
        })
}

pub(crate) fn arguments(recipe: &Recipe) -> impl Iterator<Item = String> + '_ {
    configured(recipe).map(|(request, _)| format!("--hirsel-exec={request}"))
}

pub(crate) fn refuse_missing(recipe: &Recipe, approved: &BTreeSet<String>) -> Option<String> {
    let (request, _) = configured(recipe).find(|(request, _)| !approved.contains(request))?;
    Some(format!(
        "the recipe grants Exec={request}; pass --grant 'Exec={request}'"
    ))
}

pub(crate) fn approval_lines(recipe: &Recipe, workdir: &Path) -> Result<String, String> {
    let mut lines = String::new();
    for (request, expected) in configured(recipe) {
        let request = Request::parse(&request)?;
        let policy = request.load_from(workdir)?;
        if policy.digest != expected {
            return Err(format!(
                "Exec[{}]: launch policy digest differs from the build binding",
                request.names.join(",")
            ));
        }
        let (_, approved) = policy.pin_images()?;
        lines.extend(approved);
    }
    Ok(lines)
}
