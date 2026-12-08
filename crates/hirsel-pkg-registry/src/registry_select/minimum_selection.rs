use super::*;

impl Registry {
    pub fn select<'a>(
        &mut self,
        query: &Query,
        pin: Option<(&Origin, Root, &str)>,
        bound: impl Fn(&Id) -> Option<&'a MinimumBound>,
        mut accepts: impl FnMut(Root, &Version) -> bool,
    ) -> Result<Selection, Failure> {
        let name = &query.name;
        let origin = self.open(name, pin.map(|p| p.0))?;
        self.candidates(name, &origin)?;
        let versions = &self.names[name];
        let statuses = &self.logs[&origin].statuses;
        let client = self.store.registry().package(name, Some(&origin))?;
        let before = pin
            .map(|(_, root, alias)| {
                versions
                    .iter()
                    .find(|(v, c)| {
                        c.leaf.root() == root && query.major.is_none_or(|major| v.major == major)
                    })
                    .map(|(v, _)| (v, statuses.state(root), alias))
                    .ok_or_else(|| format!("{name} {root} lacks verified release inclusion"))
            })
            .transpose()?;
        let wait = self.store.registry().routes()?.policy.age;
        let mut young = Vec::new();
        let retired = before.is_some_and(|(_, status, _)| {
            matches!(
                status.map(|s| &s.disposition),
                Some(Disposition::Retired { .. })
            )
        });
        let mut held = Vec::new();
        let mut lowest = None;
        let mut selected = None;
        for (v, candidate) in versions.iter().rev() {
            let current = pin.is_some_and(|(_, root, _)| candidate.leaf.root() == root);
            if query.major.is_some_and(|major| major != v.major)
                || query
                    .exact
                    .as_ref()
                    .map_or(!current && !v.pre.is_empty(), |exact| exact != v)
                || before
                    .is_some_and(|(old, _, _)| v < old || (old.major == 0 && old.minor != v.minor))
                || self.denied.contains(&candidate.leaf.root())
                || statuses
                    .state(candidate.leaf.root())
                    .is_some_and(|s| s.disposition != Disposition::Active)
                || !accepts(candidate.leaf.root(), v)
            {
                continue;
            }
            if candidate.leaf.time() > self.now {
                return Err("registry publication is in the future".into());
            }
            let age = if query.exact.is_none() && !current {
                let published = client
                    .publication_time(&candidate.leaf, Some(candidate.covering), self.now)
                    .map_err(boxed)?;
                let age = self
                    .now
                    .checked_sub(published)
                    .ok_or("registry publication is in the future")?;
                (age < wait).then_some(age)
            } else {
                None
            };
            let required = candidate.leaf.min_hirsel();
            if let Some(bound) = bound(candidate.leaf.id()).filter(|bound| required > bound.minimum)
            {
                if age.is_none() || retired {
                    if held.len() < 3 {
                        held.push((v, required, bound, age.is_none()));
                    }
                    if lowest.is_none_or(|(_, previous, _)| required < previous) {
                        lowest = Some((v, required, bound));
                    }
                }
                continue;
            }
            if let Some(age) = age {
                young.push((candidate, age));
                continue;
            }
            selected = Some(candidate);
            break;
        }
        let reason = if selected.is_none()
            && let Some((
                old,
                Some(Status {
                    disposition: Disposition::Retired { reason, message },
                    ..
                }),
                alias,
            )) = before
            && let Some((candidate, age)) = young.first()
        {
            selected = Some(candidate);
            Some(RetiredRelease {
                alias: alias.to_owned(),
                previous: old.clone(),
                reason: reason.clone(),
                message: message.clone(),
                wait_seconds: wait,
                only_replacement: (young.len() == 1)
                    .then(|| (candidate.leaf.version().clone(), *age)),
            })
        } else {
            None
        };
        if selected.is_none()
            && let Some((version, required, bound)) = lowest
        {
            let mut text = String::new();
            if let Some((
                old,
                Some(Status {
                    disposition: Disposition::Retired { reason, message },
                    ..
                }),
                alias,
            )) = before
            {
                text.push_str(&format!("{alias} {old} is retired ({reason}): {message}\n"));
            }
            text.push_str(&format!(
                "no release of {name} fits min_hirsel {} of {}",
                bound.minimum,
                bound_owner(bound)
            ));
            for (version, requires, _, _) in &held {
                text.push_str(&format!("\n  {version} requires Hirsel {requires}"));
            }
            text.push_str(&format!(
                "\n  to take {version}, {}",
                minimum_edit(bound, required)
            ));
            return Err(text.into());
        }
        if selected.is_none()
            && pin.is_none()
            && let Some((candidate, age)) = young.first()
        {
            return Err(RegistryCooldown {
                origin,
                package: name.clone(),
                wait_seconds: wait,
                youngest: (candidate.leaf.version().clone(), *age),
            }
            .into());
        }
        let candidate = selected.ok_or_else(|| NoEligible(name.clone()))?;
        let root = candidate.leaf.root();
        let library = match self.store.cache.read(root)? {
            Entry::Present(lib) => lib,
            _ => client
                .frame(statuses, candidate.leaf.id(), root, |_| Ok(()))
                .map_err(boxed)?,
        };
        if library.content.id != *candidate.leaf.id()
            || library.content.version != *candidate.leaf.version()
            || library.content.min_hirsel != candidate.leaf.min_hirsel()
        {
            return Err(format!("{name} {root}: registry release differs from its content").into());
        }
        let id = candidate.leaf.id();
        if let Some((held, required, bound, _)) =
            held.into_iter().find(|(version, _, _, old_enough)| {
                *version > candidate.leaf.version() && (*old_enough || reason.is_some())
            })
        {
            self.held.insert(
                (id.clone(), root),
                HeldRelease {
                    id: id.to_string(),
                    selected: candidate.leaf.version().to_string(),
                    held: held.to_string(),
                    requires: required.to_string(),
                    declared_by: bound.member.as_ref().map(ToString::to_string),
                    bound: bound.clone(),
                    required,
                },
            );
        } else {
            self.held.remove(&(id.clone(), root));
        }
        let trial = Selected {
            root,
            library,
            origin,
        };
        Ok(match reason {
            Some(reason) => Selection::YoungOnly { trial, reason },
            None => Selection::Eligible(trial),
        })
    }

    pub fn held(&self, resolution: &Resolution) -> Vec<HeldRelease> {
        self.held.iter().filter(|((id, root), _)| {
            resolution.published.get(id) == Some(root) || resolution.workspace.workspace_dependencies.values().any(|row| {
                matches!(row, crate::package_manifest::Dependency::Published(named, selected, ..) if named == id && selected == root)
            })
        }).map(|(_, held)| held.clone()).collect()
    }
}
