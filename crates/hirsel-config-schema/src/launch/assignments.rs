use super::{Number, RECORDING};
use std::collections::BTreeMap;

#[derive(Clone, Default)]
pub struct Assignments(BTreeMap<String, String>);

impl Assignments {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn insert(&mut self, assignment: &str) -> Result<(), String> {
        let (key, value) = assignment
            .split_once('=')
            .ok_or("--set requires KEY=VALUE")?;
        if self.0.insert(key.into(), value.into()).is_some() {
            return Err(format!("{key}: repeated setting"));
        }
        Ok(())
    }

    pub fn number(&mut self, field: Number) -> Result<Option<u64>, String> {
        self.0
            .remove(field.key)
            .map(|value| field.parse(&value))
            .transpose()
    }

    pub fn take(&mut self, key: &str) -> Option<String> {
        self.0.remove(key)
    }

    pub fn take_scoped(&mut self, base: &str, scope: &str) -> Option<String> {
        let scoped = self.0.remove(&format!("{base}.{scope}"));
        let fallback = self.0.remove(base);
        scoped.or(fallback)
    }

    pub fn keys(&self) -> impl Iterator<Item = &str> {
        self.0.keys().map(String::as_str)
    }

    pub fn recording(&mut self) -> Result<Option<bool>, String> {
        self.take(RECORDING)
            .map(|value| {
                value
                    .parse()
                    .map_err(|_| format!("{RECORDING} requires true or false"))
            })
            .transpose()
    }

    pub fn finish(self) -> Result<(), String> {
        if let Some((key, _)) = self.0.into_iter().next() {
            return Err(format!("unknown setting for this command: {key}"));
        }
        Ok(())
    }
}

pub fn merge<T>(key: &str, cli: Option<T>, manifest: Option<T>) -> Result<Option<T>, String> {
    match (cli, manifest) {
        (Some(_), Some(_)) => Err(format!(
            "{key}: set on the command line and in the configuration file"
        )),
        (cli, manifest) => Ok(cli.or(manifest)),
    }
}
