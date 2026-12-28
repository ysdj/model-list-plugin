use crate::{
    catalog::{Model, endpoint, fetch_json, field, http_client, intfield, read_model, rows},
    store::{Locations, read_json, write_json},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const SOURCES: [&str; 3] = [
    "https://pi.dev/api/models",
    "https://raw.githubusercontent.com/openai/codex/main/codex-rs/models-manager/models.json",
    "https://models.dev/models.json",
];
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PublicCache {
    pub fetched_at: u64,
    #[serde(default)]
    pub catalogs: Vec<BTreeMap<String, Model>>,
}
fn add(out: &mut BTreeMap<String, Model>, id: String, fields: &Value) {
    if id.is_empty() || !fields.is_object() {
        return;
    }
    let mut model = Model {
        id: id.to_lowercase(),
        ..Model::default()
    };
    read_model(&mut model, fields);
    let limits = &fields["limit"];
    model.window = intfield(fields, &["context_window", "contextWindow"]);
    if model.window == 0 {
        model.window = intfield(limits, &["context"])
    }
    model.max_window = intfield(fields, &["max_context_window", "max_input_tokens"]);
    if model.max_window == 0 {
        model.max_window = intfield(limits, &["input"])
    }
    if model.window == 0 {
        model.window = model.max_window
    }
    model.max_window = model.max_window.max(model.window);
    if model.effective_percent == 0 {
        model.effective_percent = 95
    }
    if model.window > 0 || model.non_chat {
        out.insert(model.id.clone(), model);
    }
}
fn public_records(v: &Value, source: usize) -> BTreeMap<String, Model> {
    let mut out = BTreeMap::new();
    match source {
        0 => {
            if let Some(providers) = v.as_object() {
                for (provider, models) in providers {
                    if let Some(models) = models.as_object() {
                        for value in models.values() {
                            let id = field(
                                value,
                                &[
                                    "id",
                                    "model",
                                    "slug",
                                    "model_id",
                                    "modelId",
                                    "public_name",
                                    "publicName",
                                    "name",
                                ],
                            );
                            if !id.is_empty() {
                                add(&mut out, format!("{provider}/{id}"), value)
                            }
                        }
                    }
                }
            }
        }
        1 => {
            if let Some(rows) = rows(v) {
                for row in rows {
                    add(&mut out, row.id, &row.fields)
                }
            }
        }
        _ => {
            if let Some(providers) = v.as_object() {
                for (id, value) in providers {
                    if let Some(models) = value["models"].as_object() {
                        for (name, model) in models {
                            let model_id = field(
                                model,
                                &[
                                    "id",
                                    "model",
                                    "slug",
                                    "model_id",
                                    "modelId",
                                    "public_name",
                                    "publicName",
                                    "name",
                                ],
                            );
                            add(
                                &mut out,
                                format!(
                                    "{id}/{}",
                                    if model_id.is_empty() { name } else { &model_id }
                                ),
                                model,
                            )
                        }
                    } else {
                        add(&mut out, id.clone(), value)
                    }
                }
            }
        }
    }
    out
}
fn metadata_ids(raw: &str) -> Vec<String> {
    let mut id = raw.trim().to_lowercase();
    if let Some((base, _)) = id.split_once('@') {
        id = base.into()
    }
    id = id.strip_prefix("models/").unwrap_or(&id).into();
    let mut out = vec![id.clone()];
    if let Some((_, alias)) = id.split_once('.')
        && !id.contains('/')
        && !alias.is_empty()
    {
        out.push(alias.into())
    }
    while let Some((_, suffix)) = id.split_once('/') {
        id = suffix.into();
        out.push(id.clone())
    }
    out
}
impl PublicCache {
    pub fn lookup(&self, id: &str) -> Option<Model> {
        let candidates = metadata_ids(id);
        for catalog in &self.catalogs {
            for key in &candidates {
                if let Some(value) = catalog.get(key) {
                    return Some(value.clone());
                }
            }
        }
        for catalog in &self.catalogs {
            let mut found: Vec<_> = catalog
                .iter()
                .filter(|(key, _)| candidates.iter().any(|id| key.ends_with(&format!("/{id}"))))
                .collect();
            found.sort_by_key(|(key, m)| (m.window, m.max_window, m.effective_percent, *key));
            if let Some((_, value)) = found.first() {
                return Some((*value).clone());
            }
        }
        None
    }
}
pub fn load(loc: &Locations, deadline: std::time::Instant) -> PublicCache {
    let path = loc.data.join("public-contexts.json");
    let mut cache = read_json(&path)
        .ok()
        .and_then(|v| serde_json::from_value::<PublicCache>(v).ok())
        .unwrap_or_default();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |x| x.as_secs());
    if now.saturating_sub(cache.fetched_at) < 21600 && cache.catalogs.len() == 3 {
        return cache;
    }
    let timeout = deadline
        .saturating_duration_since(std::time::Instant::now())
        .min(Duration::from_secs(5));
    if timeout.is_zero() {
        return cache;
    }
    let Ok(client) = http_client() else {
        return cache;
    };
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::scope(|scope| {
        for (index, source) in SOURCES.iter().enumerate() {
            let tx = tx.clone();
            let client = client.clone();
            scope.spawn(move || {
                let rows = endpoint(source)
                    .ok()
                    .and_then(|url| fetch_json(&client, &url, "none", "", "", timeout).ok())
                    .map(|v| public_records(&v, index));
                let _ = tx.send((index, rows));
            });
        }
    });
    drop(tx);
    let mut updated = cache.catalogs.clone();
    updated.resize_with(3, BTreeMap::new);
    for (i, rows) in rx.into_iter() {
        if let Some(rows) = rows.filter(|r| !r.is_empty()) {
            updated[i] = rows;
            cache.fetched_at = now;
        }
    }
    if cache.fetched_at == now {
        cache.catalogs = updated;
        let _ = write_json(&path, &cache);
    }
    cache
}
pub fn fill_windows(models: Vec<Model>, cache: &PublicCache) -> Vec<Model> {
    models
        .into_iter()
        .filter_map(|mut m| {
            if m.window == 0
                && let Some(meta) = cache.lookup(&m.id)
            {
                if meta.non_chat {
                    return None;
                }
                m.window = meta.window;
                m.max_window = meta.max_window;
                m.effective_percent = meta.effective_percent;
                if m.efforts.is_none() {
                    m.efforts = meta.efforts;
                    m.default_effort = if m.default_effort.is_empty() {
                        meta.default_effort
                    } else {
                        m.default_effort
                    }
                }
                if m.inputs.is_none() {
                    m.inputs = meta.inputs
                }
            }
            Some(m)
        })
        .collect()
}
pub fn fill_pi(models: &mut [Model], cache: &PublicCache) {
    let listed: BTreeMap<_, _> = models
        .iter()
        .filter_map(|m| m.inputs.clone().map(|x| (m.id.clone(), x)))
        .collect();
    for model in models.iter_mut() {
        if model.inputs.is_some() && model.efforts.is_some() {
            continue;
        }
        let meta = cache.lookup(&model.id);
        if let Some(meta) = meta {
            if meta.non_chat {
                continue;
            }
            if model.inputs.is_none() && meta.inputs.as_ref().is_some_and(|x| !x.is_empty()) {
                model.inputs = meta.inputs;
            }
            if model.efforts.is_none() && meta.efforts.as_ref().is_some_and(|e| !e.is_empty()) {
                model.efforts = meta.efforts;
                if model.default_effort.is_empty() {
                    model.default_effort = meta.default_effort;
                }
            }
        }
        if model.inputs.is_none() && route_image(&model.id, &listed, cache) {
            model.inputs = Some(vec!["text".into(), "image".into()]);
        }
    }
}
fn route_image(id: &str, listed: &BTreeMap<String, Vec<String>>, cache: &PublicCache) -> bool {
    let Some((base, route)) = id.split_once('(') else {
        return false;
    };
    let Some(route) = route.strip_suffix(')') else {
        return false;
    };
    if base.is_empty() || route.is_empty() || route.contains(['(', ')']) || base.contains(')') {
        return false;
    }
    if let Some(inputs) = listed.get(base) {
        return inputs.iter().any(|i| i == "image");
    }
    cache
        .lookup(base)
        .is_some_and(|m| !m.non_chat && m.inputs.is_some_and(|v| v.iter().any(|i| i == "image")))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fill_missing_window_and_route_image() {
        let mut cache = PublicCache::default();
        cache.catalogs.resize_with(3, BTreeMap::new);
        let mut base = Model {
            id: "core".into(),
            window: 128000,
            inputs: Some(vec!["text".into(), "image".into()]),
            ..Model::default()
        };
        cache.catalogs[0].insert("core".into(), base.clone());
        let route = Model {
            id: "core(pro)".into(),
            ..Model::default()
        };
        let mut models = vec![route];
        fill_pi(&mut models, &cache);
        assert!(models[0].inputs.as_ref().unwrap().contains(&"image".into()));
        base.window = 0;
        cache.catalogs[0].insert("core".into(), base);
        let filled = fill_windows(
            vec![Model {
                id: "core".into(),
                ..Model::default()
            }],
            &cache,
        );
        assert_eq!(filled[0].window, 0)
    }
}
