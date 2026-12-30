//! Where the ILM policy of a data stream comes from, and the edit that points it to another
//! policy (ARCHITECTURE 5.22). A bulk policy change rewrites `index.lifecycle.name` of the
//! existing backing indices only; the index template keeps handing the old policy to the next
//! ones. This module finds the template that wins for the setting and builds the edited body;
//! the write itself is the ordinary template write (`PUT templates/{kind}/{name}`), reviewed in
//! the UI like every other template write.
//!
//! Elasticsearch merges the component templates in `composed_of` order (a later one wins), and
//! the template's own `template` part wins over all of them.

use std::collections::HashSet;

use ap_api::{IlmTemplatePlan, IlmTemplatePlanRequest};
use serde_json::{Map, Value, json};

use crate::client::{BasicAuth, EsClient};
use crate::create::flatten_settings;
use crate::datastreams::DataStreamTable;
use crate::error::EsError;
use crate::templates::{Kind, TemplateTables, simulate, template_detail};

const KEY: &str = "index.lifecycle.name";
const MAX_SHARED: usize = 50;

#[derive(Debug, thiserror::Error)]
pub enum TemplatePlanError {
    #[error("{0}")]
    NotFound(String),
    #[error(transparent)]
    Es(#[from] EsError),
}

/// The policy a template body sets in its own `template.settings`, if any.
pub fn policy_in(body: &Value) -> Option<String> {
    let settings = body.pointer("/template/settings")?;
    flatten_settings(settings)
        .get(KEY)
        .and_then(Value::as_str)
        .map(str::to_owned)
}

/// A copy of `body` whose `template.settings` carry `policy`: the existing key is changed where
/// it is (flat or nested), a missing one is added as a flat key. `Err` names a form that cannot
/// be edited in place.
pub fn with_policy(body: &Value, policy: &str) -> Result<Value, String> {
    let mut out = body.clone();
    let root = out
        .as_object_mut()
        .ok_or_else(|| "the template body is not an object".to_owned())?;
    let template = root
        .entry("template")
        .or_insert_with(|| Value::Object(Map::new()));
    let template = template
        .as_object_mut()
        .ok_or_else(|| "template is not an object".to_owned())?;
    let settings = template
        .entry("settings")
        .or_insert_with(|| Value::Object(Map::new()));
    let settings = settings
        .as_object_mut()
        .ok_or_else(|| "template.settings is not an object".to_owned())?;
    let present = flatten_settings(&Value::Object(settings.clone())).contains_key(KEY);
    if !present || settings.contains_key(KEY) {
        settings.insert(KEY.to_owned(), json!(policy));
        return Ok(out);
    }
    // Nested: settings.index.lifecycle.name
    if let Some(name) = settings
        .get_mut("index")
        .and_then(Value::as_object_mut)
        .and_then(|i| i.get_mut("lifecycle"))
        .and_then(Value::as_object_mut)
        .and_then(|l| l.get_mut("name"))
    {
        *name = json!(policy);
        return Ok(out);
    }
    Err("index.lifecycle.name is written in a form that cannot be edited in place; edit the template in the Templates screen".to_owned())
}

/// Plans the template edit for one data stream.
pub async fn plan_template(
    client: &EsClient,
    auth: &BasicAuth,
    tables: &TemplateTables,
    streams: &DataStreamTable,
    request: &IlmTemplatePlanRequest,
) -> Result<IlmTemplatePlan, TemplatePlanError> {
    crate::dsactions::validate_stream_name(&request.data_stream)
        .map_err(|e| TemplatePlanError::NotFound(e.to_string()))?;
    crate::ilm::validate_policy_name(&request.policy)
        .map_err(|e| TemplatePlanError::NotFound(e.to_string()))?;
    let Some(template) = streams.template_of(&request.data_stream) else {
        return Err(TemplatePlanError::NotFound(format!(
            "no data stream named {:?}",
            request.data_stream
        )));
    };
    let mut plan = IlmTemplatePlan {
        data_stream: request.data_stream.clone(),
        template: template.map(str::to_owned),
        current_policy: None,
        source_kind: None,
        source_name: None,
        adds_setting: false,
        before: None,
        after: None,
        shared_with: Vec::new(),
        shared_total: 0,
        unsupported: None,
    };
    let Some(template) = template else {
        plan.unsupported = Some(
            "Elasticsearch names no index template for this data stream (a legacy template, or one that was deleted), so there is nothing to edit here."
                .to_owned(),
        );
        return Ok(plan);
    };

    let own = template_detail(client, auth, Kind::Composable, template, Vec::new()).await?;
    plan.current_policy = simulate(client, auth, Some(template), None)
        .await
        .ok()
        .and_then(|s| {
            s.settings
                .get(KEY)
                .and_then(Value::as_str)
                .map(str::to_owned)
        });

    // The winner: the template itself, else the last component that sets the policy.
    let mut source: (Kind, String, Value) =
        (Kind::Composable, template.to_owned(), own.body.clone());
    let mut adds = false;
    if policy_in(&own.body).is_none() {
        let composed: Vec<String> = own
            .body
            .get("composed_of")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        let mut found = None;
        for name in composed.iter().rev() {
            let c = template_detail(client, auth, Kind::Component, name, Vec::new()).await?;
            if policy_in(&c.body).is_some() {
                found = Some((Kind::Component, name.clone(), c.body));
                break;
            }
        }
        match found {
            Some(f) => source = f,
            None => adds = true,
        }
    }

    let (kind, name, body) = source;
    match with_policy(&body, &request.policy) {
        Ok(after) => {
            plan.after = Some(after);
            plan.before = Some(body);
            plan.source_kind = Some(kind.as_str().to_owned());
            plan.adds_setting = adds;
            let users: HashSet<String> = match kind {
                Kind::Component => tables.used_by(&name).into_iter().collect(),
                _ => HashSet::from([name.clone()]),
            };
            let set: HashSet<&str> = users.iter().map(String::as_str).collect();
            let all = streams.streams_of_templates(&set);
            plan.shared_total = all.len() as u32;
            plan.shared_with = all
                .into_iter()
                .take(MAX_SHARED)
                .map(str::to_owned)
                .collect();
            plan.source_name = Some(name);
        }
        Err(why) => {
            plan.source_kind = Some(kind.as_str().to_owned());
            plan.source_name = Some(name);
            plan.unsupported = Some(why);
        }
    }
    Ok(plan)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_policy_is_found_in_flat_and_nested_settings() {
        let flat = json!({"template": {"settings": {"index.lifecycle.name": "a"}}});
        let nested = json!({"template": {"settings": {"index": {"lifecycle": {"name": "b"}}}}});
        let none = json!({"template": {"settings": {"index.number_of_shards": 1}}});
        assert_eq!(policy_in(&flat).as_deref(), Some("a"));
        assert_eq!(policy_in(&nested).as_deref(), Some("b"));
        assert_eq!(policy_in(&none), None);
        assert_eq!(policy_in(&json!({})), None);
    }

    #[test]
    fn the_edit_keeps_the_form_of_the_setting() {
        let flat = json!({"index_patterns": ["x*"], "template": {"settings": {"index.lifecycle.name": "a", "index.number_of_shards": 1}}});
        let out = with_policy(&flat, "z").unwrap();
        assert_eq!(out["template"]["settings"]["index.lifecycle.name"], "z");
        assert_eq!(out["template"]["settings"]["index.number_of_shards"], 1);
        assert_eq!(out["index_patterns"], flat["index_patterns"]);

        let nested = json!({"template": {"settings": {"index": {"lifecycle": {"name": "b"}, "number_of_shards": 1}}}});
        let out = with_policy(&nested, "z").unwrap();
        assert_eq!(
            out["template"]["settings"]["index"]["lifecycle"]["name"],
            "z"
        );
        assert_eq!(out["template"]["settings"]["index"]["number_of_shards"], 1);

        // Nothing set yet: the key is added, and a missing template part is created.
        let out = with_policy(&json!({"index_patterns": ["x*"]}), "z").unwrap();
        assert_eq!(out["template"]["settings"]["index.lifecycle.name"], "z");
        // The input is never changed.
        assert_eq!(flat["template"]["settings"]["index.lifecycle.name"], "a");
    }

    #[test]
    fn odd_forms_are_refused_not_guessed() {
        let odd = json!({"template": {"settings": {"index.lifecycle": {"name": "a"}}}});
        assert!(with_policy(&odd, "z").is_err());
        assert!(with_policy(&json!([]), "z").is_err());
        assert!(with_policy(&json!({"template": 5}), "z").is_err());
    }
}
