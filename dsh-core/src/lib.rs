//! Pure DSH listing and Settings operations. Cordis owns all I/O and revisions.
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};
use wasm_bindgen::prelude::*;

const PROTOCOLS: [&str; 3] = [
    "openai-completions",
    "openai-responses",
    "anthropic-messages",
];
const LEVELS: [&str; 7] = ["off", "minimal", "low", "medium", "high", "xhigh", "max"];
fn list(v: &Value) -> &[Value] {
    v.as_array().map_or(&[], Vec::as_slice)
}
fn text(v: &Value) -> Option<&str> {
    v.as_str().filter(|s| !s.is_empty())
}
fn options(config: &Value) -> Value {
    let mut opts = json!({"enabled":true,"providers":[],"protocol":PROTOCOLS,"replace":true,"intervalMinutes":30,"timeoutMs":20_000,"includeOffLevel":true,"newModelInput":["text","image"]});
    if let Some(obj) = config.as_object() {
        opts.as_object_mut().unwrap().extend(obj.clone());
    }
    if !opts["providers"].is_array() {
        opts["providers"] = json!([]);
    }
    if list(&opts["protocol"]).is_empty() {
        opts["protocol"] = json!(PROTOCOLS);
    }
    opts
}
fn api(profile: &Value) -> &str {
    profile["api"].as_str().unwrap_or(PROTOCOLS[0])
}
fn url(profile: &Value) -> Option<String> {
    let base = profile["baseURL"].as_str()?.trim_end_matches('/');
    if base.is_empty() || !PROTOCOLS.contains(&api(profile)) {
        return None;
    }
    if api(profile) == "anthropic-messages" {
        Some(format!(
            "{}/v1/models?limit=1000",
            base.strip_suffix("/v1").unwrap_or(base)
        ))
    } else {
        Some(format!("{base}/models"))
    }
}
fn eligible(profile: &Value, opts: &Value) -> bool {
    list(&opts["protocol"]).iter().any(|v| v == api(profile)) && url(profile).is_some()
}
fn routes<'a>(providers: &'a Value, opts: &Value) -> Vec<&'a str> {
    let allowed = list(&opts["providers"]);
    providers
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(k, p)| {
            eligible(p, opts) && (allowed.is_empty() || allowed.iter().any(|id| id == *k))
        })
        .map(|(k, _)| k.as_str())
        .collect()
}
fn parse(body: &Value) -> Result<Value, &'static str> {
    let rows: Vec<_> = if let Some(data) = body["data"].as_array() {
        data.iter()
            .filter_map(|raw| Some(json!({"id":text(&raw["id"])?,"raw":raw})))
            .collect()
    } else {
        let models = body["models"]
            .as_object()
            .ok_or("listing has neither a data array nor a models object")?;
        models
            .iter()
            .filter(|(_, r)| r.is_object())
            .filter_map(|(key, raw)| {
                let id = if key.is_empty() {
                    text(&raw["id"])?
                } else {
                    key
                };
                Some(json!({"id":id,"raw":raw}))
            })
            .collect()
    };
    Ok(Value::Array(rows))
}
fn chat(raw: &Value) -> bool {
    raw["conversation"] != false && text(&raw["mode"]).is_none_or(|mode| mode == "chat")
}
fn filter(known: &[&str], declared: &Value) -> Value {
    let selected: Vec<_> = known
        .iter()
        .filter(|s| list(declared).iter().any(|v| v == **s))
        .copied()
        .collect();
    if selected.is_empty() {
        Value::Null
    } else {
        json!(selected)
    }
}
fn levels(raw: &Value, off: bool) -> Value {
    filter(&LEVELS[usize::from(!off)..], &raw["supported_efforts"])
}
fn ladder(levels: &Value, previous: &Value) -> Value {
    if levels.is_null() {
        return previous.clone();
    }
    let values: Map<_, _> = LEVELS
        .iter()
        .filter(|l| list(levels).iter().any(|v| v == **l))
        .map(|&l| (l.into(), if l == "off" { Value::Null } else { json!(l) }))
        .collect();
    Value::Object(values)
}
fn inputs(raw: &Value) -> Value {
    let declared = [
        &raw["modalities"]["input"],
        &raw["input_modalities"],
        &raw["input"],
    ]
    .into_iter()
    .find(|v| !v.is_null())
    .unwrap_or(&Value::Null);
    filter(&["text", "image"], declared)
}
fn positive(fields: &[&Value]) -> Option<u64> {
    fields.iter().find_map(|v| v.as_u64().filter(|n| *n > 0))
}
fn map_route(rows: &Value, previous: &Value, opts: &Value) -> Vec<Value> {
    let prior: HashMap<_, _> = list(previous)
        .iter()
        .filter_map(|old| Some((old["id"].as_str()?, old)))
        .collect();
    let mut seen = HashSet::new();
    let mut next = Vec::new();
    for row in list(rows) {
        let Some(id) = text(&row["id"]) else { continue };
        let raw = &row["raw"];
        if !chat(raw) || !seen.insert(id) {
            continue;
        }
        let old = prior.get(id).copied().unwrap_or(&Value::Null);
        let mut entry = old.clone();
        entry["id"] = json!(id);
        if let Some(name) = text(&old["name"])
            .or_else(|| text(&raw["name"]))
            .or_else(|| text(&raw["display_name"]))
        {
            entry["name"] = json!(name);
        }
        if let Some(window) = positive(&[
            &raw["context_window"],
            &raw["contextWindow"],
            &raw["max_input_tokens"],
            &raw["context_length"],
            &raw["limit"]["context"],
        ]) {
            entry["contextWindow"] = json!(window);
        }
        if let Some(cap) = positive(&[
            &raw["max_output_tokens"],
            &raw["maxOutputTokens"],
            &raw["max_tokens"],
            &raw["maxTokens"],
            &raw["limit"]["output"],
            &raw["top_provider"]["max_completion_tokens"],
        ]) {
            entry["maxTokens"] = json!(cap);
        }
        let input = inputs(raw);
        entry["input"] = if !input.is_null() {
            input
        } else if !list(&old["input"]).is_empty() {
            old["input"].clone()
        } else {
            opts["newModelInput"].clone()
        };
        let efforts = ladder(
            &levels(raw, opts["includeOffLevel"] != false),
            &old["reasoningEfforts"],
        );
        if !efforts.is_null() {
            entry["reasoningEfforts"] = if efforts
                .as_object()
                .is_some_and(|e| e.keys().all(|k| k == "off"))
            {
                json!(false)
            } else {
                efforts
            };
        }
        next.push(entry);
    }
    if opts["replace"] == false {
        for old in list(previous) {
            if let Some(id) = old["id"].as_str()
                && seen.insert(id)
            {
                next.push(prior[id].clone());
            }
        }
    }
    next
}
fn plan(providers: &Value, listings: &Value, opts: &Value) -> Value {
    let mut ops = Vec::new();
    let mut report = Vec::new();
    let mut suspect = Vec::new();
    for id in routes(providers, opts) {
        let Some(rows) = listings.get(id) else {
            continue;
        };
        let previous = &providers[id]["models"];
        let current = list(previous);
        let next = map_route(rows, previous, opts);
        let old_ids: HashSet<_> = current.iter().filter_map(|m| m["id"].as_str()).collect();
        let new_ids: HashSet<_> = next.iter().filter_map(|m| m["id"].as_str()).collect();
        let added: Vec<_> = next
            .iter()
            .filter_map(|m| m["id"].as_str())
            .filter(|key| !old_ids.contains(key))
            .collect();
        let removed: Vec<_> = current
            .iter()
            .filter_map(|m| m["id"].as_str())
            .filter(|key| !new_ids.contains(key))
            .collect();
        let changed = current != next;
        if next.len() * 2 < current.len() {
            suspect.push(id);
        }
        report.push(json!({"providerId":id,"total":next.len(),"added":added,"removed":removed,"changed":changed}));
        if changed {
            ops.push(json!({"op":"set","path":["providers",id,"models"],"value":next}));
        }
    }
    let mut result = json!({"ops":ops,"report":report});
    if !suspect.is_empty() {
        result["suspect"] = json!(suspect);
        result["ops"] = json!([]);
    }
    result
}

// A single JSON boundary keeps Node objects and the Settings service outside WASM.
#[wasm_bindgen]
pub fn invoke(method: &str, request: &str) -> Result<String, String> {
    let args: Vec<Value> = serde_json::from_str(request).map_err(|e| e.to_string())?;
    let mut args = args.iter().chain(std::iter::repeat(&Value::Null));
    let (a, b, c) = (
        args.next().unwrap(),
        args.next().unwrap(),
        args.next().unwrap(),
    );
    let result = match method {
        "protocols" => json!(PROTOCOLS),
        "options" => options(a),
        "url" => json!(url(a)),
        "routes" => json!(routes(a, b)),
        "eligible" => json!(eligible(a, b)),
        "parse" => parse(a)?,
        "chat" => json!(chat(a)),
        "levels" => levels(a, b != false),
        "ladder" => ladder(a, b),
        "input" => inputs(a),
        "equal" => json!(a == b),
        "map" => Value::Array(map_route(a, b, c)),
        "plan" => plan(a, b, c),
        _ => return Err("unknown DSH method".into()),
    };
    Ok(result.to_string())
}
