use crate::reachability::authority::card::{Card, carried_names, names};
use hirsel_core_ids::PackageId;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Condition {
    Source,
    UncheckedPackage,
    ForeignInput,
    DependencyAuthority,
    DefinitionUnavailable,
    FunctionBoundary,
    ConstantBoundary,
    TypeBoundary,
    BodyBoundary,
    CrossPackageBoundary,
    IncomingFunctionReference,
    ExecutableMember,
    AuthorityCard,
    AuthorityFacts,
    MissingGatePin,
    GateOnlyPin,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Failure {
    pub(super) condition: Condition,
    pub(super) member: String,
    pub(super) detail: String,
}

pub(crate) type Proof = Result<(), Failure>;

impl Failure {
    pub(super) fn new(
        condition: Condition,
        member: impl ToString,
        detail: impl Into<String>,
    ) -> Self {
        Self {
            condition,
            member: member.to_string(),
            detail: detail.into(),
        }
    }

    pub(super) fn package(
        condition: Condition,
        package: &PackageId,
        detail: impl Into<String>,
    ) -> Self {
        Self::new(
            condition,
            format_args!("{}@{}", package.name, package.version),
            detail,
        )
    }
}

pub(super) fn authority(package: &PackageId, card: Option<&Card>) -> Proof {
    let failed = |detail| Failure::package(Condition::AuthorityCard, package, detail);
    let card = card.ok_or_else(|| failed("missing checked authority card".into()))?;
    let reached = &card.reached;
    if reached.kinds != 0 {
        return Err(failed(format!(
            "reaches {}",
            names(reached.kinds).join(", ")
        )));
    }
    if reached.provided != 0 {
        return Err(failed(format!(
            "provides {}",
            names(reached.provided).join(", ")
        )));
    }
    if let Some(why) = &reached.unresolved {
        return Err(failed(format!("unresolved reach: {why}")));
    }
    if let Some(path) = reached.contained.first() {
        return Err(failed(format!("reaches contained code {path}")));
    }
    if let Some(operation) = reached.operations.first() {
        return Err(failed(format!("reaches operation {operation}")));
    }
    for (export, e) in &card.exports {
        let failed = |detail| {
            Failure::new(
                Condition::AuthorityCard,
                format_args!("{}@{}/{export}", package.name, package.version),
                detail,
            )
        };
        if e.carried.takes != 0 {
            return Err(failed(format!(
                "takes {}",
                carried_names(e.carried.takes).join(", ")
            )));
        }
        if e.carried.returns != 0 {
            return Err(failed(format!(
                "returns {}",
                carried_names(e.carried.returns).join(", ")
            )));
        }
        if let Some(why) = &e.reached.unresolved {
            return Err(failed(format!("unresolved reach: {why}")));
        }
    }
    Ok(())
}
