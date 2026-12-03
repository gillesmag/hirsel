//! A saved reply names an operation and the exact plan its operator reviewed.
use super::finite::{Envelope, Failure};
use hirsel_cli_args::{InspectOption, Request};
use hirsel_core_ids::hex;
use serde_json::{Value, json};
use std::{fs::File, io::BufReader};

pub(super) fn read(path: &str) -> Result<Value, Failure> {
    let file = File::open(path).map_err(|e| Failure::input("plan", e))?;
    serde_json::from_reader(BufReader::new(file)).map_err(|e| Failure::input("plan", e))
}

pub(super) struct SavedPlan<'a> {
    pub id: &'a str,
    pub digest: &'a str,
    pub authority: Option<&'a str>,
    kind: &'a str,
    result: &'a Value,
}

impl<'a> SavedPlan<'a> {
    pub fn parse(reply: &'a Value) -> Result<Self, Failure> {
        if reply["v"] != 1 {
            return Err(Failure::input("v", "expected a v1 plan reply"));
        }
        if reply["exit"] != 0 {
            return Err(Failure::input("exit", "the plan must have succeeded"));
        }
        if reply["outcome"]["effect"] != "none" {
            return Err(Failure::input(
                "outcome.effect",
                "the plan must have no effect",
            ));
        }
        if reply["contract"] != "plan" {
            return Err(Failure::input("contract", "expected a plan reply"));
        }
        let kind = reply["command"].as_str().unwrap_or_default();
        let store = match kind {
            "store restore" | "store archive expire" => true,
            "host adopt" | "host retire" | "deploy" | "rollback" => false,
            _ => return Err(Failure::input("command", "expected a host or Store plan")),
        };
        let outcome = if store { "AwaitDecision" } else { "Planned" };
        if reply["outcome"]["kind"] != outcome {
            return Err(Failure::input(
                "outcome.kind",
                "expected a plan awaiting decision",
            ));
        }
        let id = reply["operation"]["id"].as_str().unwrap_or_default();
        if store {
            hirsel_cli_args::store_request_id(id).map_err(|e| Failure::input("operation.id", e))?;
        } else {
            hirsel_cli_args::operation_id(Some(id))
                .map_err(|e| Failure::input("operation.id", e))?;
        }
        let result = &reply["result"];
        let digest = result["plan_digest"]
            .as_str()
            .filter(|s| s.len() == 64 && hex::decode(s).is_some())
            .ok_or_else(|| {
                Failure::input("result.plan_digest", "expected a SHA-256 plan digest")
            })?;
        let shape = match kind {
            "store restore" => result["point"].is_object(),
            "store archive expire" => result["plan"].is_object() && result["archive"].is_object(),
            "host adopt" => result["recovery"].is_object(),
            "host retire" => result["facts"]["stage"] == "retirement",
            _ => result["domain"] == "hirsel.host.deploy.plan.v1" && result["recovery"].is_null(),
        };
        if !shape {
            return Err(Failure::input(
                "result",
                "review facts do not match the plan kind",
            ));
        }
        Ok(Self {
            kind,
            id,
            digest,
            authority: reply["operation"]["authority"].as_str(),
            result,
        })
    }

    pub fn held_paths(&self) -> Vec<String> {
        let mut held = std::collections::BTreeSet::new();
        if let Some(rows) = self.result["facts"]["triggers"]["rows"].as_array() {
            for row in rows {
                if row["class"] == "held"
                    && let Some(path) = row["path"].as_str()
                {
                    held.insert(path.to_owned());
                }
            }
        }
        held.into_iter().collect()
    }

    pub fn check(&self, held: &Value) -> Result<(), Failure> {
        if held["plan_digest"] != self.digest {
            return Err(Failure::input(
                "result.plan_digest",
                "the saved digest differs from the held plan",
            ));
        }
        if held != self.result {
            return Err(Failure::input(
                "result",
                "the saved review facts differ from the held plan",
            ));
        }
        Ok(())
    }

    fn review(&self) -> Value {
        let r = self.result;
        let mut facts = match self.kind {
            "store restore" => {
                let mut facts = r["point"].clone();
                facts["destination"] = r["destination"].clone();
                facts["source"] = r["source"].clone();
                facts
            }
            "store archive expire" => json!({
                "destination":r["archive"], "parent":r["archive"]["parent"],
                "cutoff_kind":r["cutoff_kind"], "cutoff":r["cutoff"], "floor_plan":r["plan"],
            }),
            _ => r.clone(),
        };
        facts["kind"] = json!(self.kind);
        facts["plan_digest"] = json!(self.digest);
        facts
    }
}

pub(crate) fn inspect(req: Request<InspectOption>) -> i32 {
    let mut env = Envelope::read("op inspect");
    let result = (|| -> Result<(), Failure> {
        let path = req
            .positional
            .as_deref()
            .and_then(|s| s.strip_prefix('@'))
            .filter(|s| !s.is_empty())
            .ok_or_else(|| Failure::input("plan", "expected @PLAN.json"))?;
        let reply = read(path)?;
        let plan = SavedPlan::parse(&reply)?;
        env.operation = json!({"id":plan.id});
        env.target = json!({"file":path});
        env.result = plan.review();
        Ok(())
    })();
    if let Err(f) = result {
        env.fail(f);
    }
    env.render(req.options.contains(&InspectOption::Json))
}
