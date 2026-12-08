use super::*;

pub(super) fn check_signatures(
    m: &Module,
    scratch: &Debit<'_>,
    specialized: bool,
) -> Result<(), Error> {
    scratch.allocation::<(&Signature, usize)>(m.signatures.len().saturating_mul(2))?;
    let mut seen_sigs = std::collections::HashMap::new();
    for (i, s) in m.signatures.iter().enumerate() {
        scratch.check()?;
        if let Some(first) = seen_sigs.insert(s, i) {
            return Err(Error::Invalid(format!(
                "duplicate signature rows: g{first}/g{i}"
            )));
        }
        let types_ok = s.params.iter().all(|p| match p {
            Param::Address {
                place: PlaceTy::Declared(ty),
                ..
            } => ty.index() < m.types.len(),
            Param::Address { .. } | Param::Value(_) => true,
        }) && s.dest.is_none_or(|t| t.index() < m.types.len());
        need(types_ok, || format!("g{i}: unknown type")).map_err(Error::Invalid)?;
        need(
            !s.never || (s.results.is_empty() && s.dest.is_none()),
            || format!("g{i}: a never signature has results"),
        )
        .map_err(Error::Invalid)?;
        own::anchors(s, specialized).map_err(|e| Error::Invalid(format!("g{i}: {e}")))?;
    }
    Ok(())
}
