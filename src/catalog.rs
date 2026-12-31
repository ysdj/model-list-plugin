use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeMap, HashSet},
    time::Duration,
};
use url::Url;

#[derive(Clone, Debug, Default)]
pub struct Credential {
    pub value: String,
    pub mode: String,
}
#[derive(Clone, Debug, Default)]
pub struct Provider {
    pub base_url: String,
    pub kind: String,
    pub auth_env: String,
    pub auth_mode: String,
    pub metadata_url: String,
    pub anthropic_version: String,
    pub credentials: Vec<Credential>,
}
impl Provider {
    pub fn auth_mode(&self) -> &str {
        if ["bearer", "none", "anthropic-token", "x-api-key"].contains(&self.auth_mode.as_str()) {
            &self.auth_mode
        } else if self.kind == "anthropic" || self.auth_env.to_lowercase().contains("anthropic") {
            "x-api-key"
        } else {
            "bearer"
        }
    }
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Model {
    pub id: String,
    pub label: String,
    pub description: String,
    pub claude_alias: String,
    pub behaves_as: String,
    pub default_effort: String,
    pub window: i64,
    pub max_window: i64,
    pub effective_percent: i64,
    pub max_output: i64,
    pub efforts: Option<Vec<String>>,
    pub inputs: Option<Vec<String>>,
    pub input_limits: Option<Value>,
    pub pi_compat: Option<Value>,
    pub non_chat: bool,
}
#[derive(Clone, Debug)]
pub struct ModelRow {
    pub id: String,
    pub fields: Value,
}
const EFFORTS: &[&str] = &[
    "none", "minimal", "low", "medium", "high", "xhigh", "max", "ultra",
];
fn s(v: &Value) -> &str {
    v.as_str().unwrap_or("").trim()
}
pub(crate) fn field(v: &Value, names: &[&str]) -> String {
    names
        .iter()
        .map(|n| s(&v[*n]))
        .find(|x| !x.is_empty())
        .unwrap_or("")
        .to_owned()
}
fn number(v: &Value) -> i64 {
    if let Some(n) = v.as_i64() {
        return n.max(0);
    }
    if let Some(x) = v.as_str() {
        return x.replace(',', "").trim().parse::<i64>().unwrap_or(0).max(0);
    }
    0
}
pub(crate) fn intfield(v: &Value, names: &[&str]) -> i64 {
    names
        .iter()
        .map(|n| number(&v[*n]))
        .find(|n| *n > 0)
        .unwrap_or(0)
}
fn values(v: &Value) -> Vec<Value> {
    if let Some(a) = v.as_array() {
        return a.clone();
    }
    s(v).split(|c: char| c == ',' || c.is_whitespace())
        .filter(|x| !x.is_empty())
        .map(|x| Value::String(x.to_owned()))
        .collect()
}
fn objects(v: &Value) -> Vec<&Value> {
    let mut p = vec![v];
    for k in [
        "metadata",
        "model_info",
        "modelInfo",
        "model_context",
        "modelContext",
        "capabilities",
        "context",
        "limit",
        "limits",
        "architecture",
    ] {
        if v[k].is_object() {
            p.push(&v[k])
        }
    }
    p
}
fn canon_effort(x: &str) -> String {
    let x = x.to_lowercase();
    if x == "off" { "none".into() } else { x }
}
fn effort_list(v: &Value) -> Option<Vec<String>> {
    let mut out = vec![];
    for x in values(v) {
        let t = if x.is_string() {
            s(&x).to_owned()
        } else {
            field(&x, &["effort", "level", "name", "value"])
        };
        let t = canon_effort(&t);
        if EFFORTS.contains(&t.as_str()) && !out.contains(&t) {
            out.push(t)
        }
    }
    out.sort_by_key(|x| EFFORTS.iter().position(|e| *e == x).unwrap_or(99));
    if out.is_empty() { None } else { Some(out) }
}
fn non_chat(v: &Value) -> bool {
    if let Some(output) = v["modalities"].get("output")
        && non_chat(&serde_json::json!({"output_modalities":output}))
    {
        return true;
    }
    if v["conversation"] == false || v["image_generation"] == true || v["video_generation"] == true
    {
        return true;
    }
    let mut chat = false;
    let mut special = false;
    for k in [
        "mode",
        "modes",
        "task",
        "type",
        "model_type",
        "modelType",
        "generation_type",
        "output_modalities",
        "outputModalities",
    ] {
        for x in values(&v[k]) {
            let t = s(&x).to_lowercase().replace('-', "_");
            if [
                "text",
                "chat",
                "responses",
                "messages",
                "completion",
                "text_generation",
            ]
            .contains(&t.as_str())
            {
                chat = true
            }
            if [
                "image",
                "video",
                "image_generation",
                "video_generation",
                "embedding",
                "embeddings",
                "rerank",
                "moderation",
                "text_to_speech",
                "transcription",
                "audio_generation",
            ]
            .contains(&t.as_str())
            {
                special = true
            }
        }
    }
    special && !chat
}
pub fn rows(v: &Value) -> Option<Vec<ModelRow>> {
    if let Some(a) = v.as_array() {
        let out = a
            .iter()
            .filter_map(|it| {
                let id = if it.is_object() {
                    field(
                        it,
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
                    )
                } else {
                    s(it).into()
                };
                if id.is_empty() || id.chars().any(char::is_control) {
                    None
                } else {
                    Some(ModelRow {
                        id,
                        fields: it.clone(),
                    })
                }
            })
            .collect();
        return Some(out);
    }
    for k in [
        "data",
        "models",
        "items",
        "results",
        "result",
        "model_catalog",
        "modelCatalog",
        "catalog",
        "modelsById",
    ] {
        let x = &v[k];
        if (x.is_array() || x.is_object())
            && let Some(nested) = rows(x)
        {
            return Some(nested);
        }
        if let Some(m) = x.as_object()
            && !m.is_empty()
        {
            let mut out: Vec<_> = m
                .iter()
                .filter(|(id, v)| {
                    v.is_object() && !id.is_empty() && !id.chars().any(char::is_control)
                })
                .map(|(id, v)| ModelRow {
                    id: id.clone(),
                    fields: v.clone(),
                })
                .collect();
            out.sort_by(|a, b| a.id.cmp(&b.id));
            if !out.is_empty() {
                return Some(out);
            }
        }
    }
    None
}
pub(crate) fn read_model(m: &mut Model, v: &Value) {
    for p in objects(v) {
        if m.pi_compat.is_none() && p["pi_compat"].is_object() {
            m.pi_compat = Some(p["pi_compat"].clone());
        }
        if m.label.is_empty() {
            m.label = field(p, &["display_name", "displayName", "label", "name"])
        }
        if m.description.is_empty() {
            m.description = field(p, &["description"])
        }
        if m.claude_alias.is_empty() {
            m.claude_alias = field(
                p,
                &[
                    "claude_alias",
                    "claudeAlias",
                    "anthropic_alias",
                    "anthropicAlias",
                ],
            )
        }
        if m.behaves_as.is_empty() {
            m.behaves_as = field(p, &["behaves_as", "behavesAs"])
        }
        if m.window == 0 {
            m.window = intfield(
                p,
                &[
                    "context_window",
                    "contextWindow",
                    "context_length",
                    "contextLength",
                    "max_input_tokens",
                    "maxInputTokens",
                    "input_token_limit",
                    "inputTokenLimit",
                    "context",
                    "input",
                ],
            )
        }
        if m.max_window == 0 {
            m.max_window = intfield(
                p,
                &[
                    "max_context_window",
                    "maxContextWindow",
                    "max_context_tokens",
                    "maxContextTokens",
                ],
            )
        }
        if m.max_output == 0 {
            m.max_output = intfield(
                p,
                &[
                    "max_tokens",
                    "maxTokens",
                    "max_output_tokens",
                    "maxOutputTokens",
                    "output_token_limit",
                    "outputTokenLimit",
                ],
            )
        }
        if m.input_limits.is_none() {
            let mut limits = &p["input_limits"];
            if !limits.is_object() {
                limits = &p["inputLimits"];
            }
            let mut images = &limits["images"];
            if !images.is_object() {
                images = &p["image_limits"];
            }
            let per_message =
                intfield(images, &["max_per_message", "maxPerMessage"]).max(intfield(
                    p,
                    &[
                        "max_images_per_message",
                        "maxImagesPerMessage",
                        "max_images",
                        "maxImages",
                    ],
                ));
            let per_request =
                intfield(images, &["max_per_request", "maxPerRequest"]).max(intfield(
                    p,
                    &[
                        "max_images_per_request",
                        "maxImagesPerRequest",
                        "max_images",
                        "maxImages",
                    ],
                ));
            let max_bytes = intfield(limits, &["max_request_bytes", "maxRequestBytes"]);
            if per_message > 0 || per_request > 0 || max_bytes > 0 {
                let mut image = serde_json::Map::new();
                if per_message > 0 {
                    image.insert("maxPerMessage".into(), Value::from(per_message));
                }
                if per_request > 0 {
                    image.insert(
                        "maxPerRequest".into(),
                        Value::from(per_request.max(per_message)),
                    );
                }
                let mut result = serde_json::Map::new();
                if !image.is_empty() {
                    result.insert("images".into(), Value::Object(image));
                }
                if max_bytes > 0 {
                    result.insert("maxRequestBytes".into(), Value::from(max_bytes));
                }
                m.input_limits = Some(Value::Object(result));
            }
        }
        if m.effective_percent == 0 {
            let n = intfield(
                p,
                &[
                    "effective_context_window_percent",
                    "effectiveContextWindowPercent",
                ],
            );
            if n <= 100 {
                m.effective_percent = n
            }
        }
        if m.default_effort.is_empty() {
            m.default_effort = canon_effort(&field(
                p,
                &[
                    "default_reasoning_level",
                    "defaultReasoningLevel",
                    "default_reasoning_effort",
                    "default_effort",
                    "defaultEffort",
                    "reasoning_effort",
                    "reasoningEffort",
                ],
            ));
            if m.default_effort.is_empty() {
                m.default_effort = canon_effort(&field(
                    &p["reasoning"],
                    &["default", "default_effort", "defaultEffort", "effort"],
                ))
            }
        }
        if m.efforts.is_none() {
            for k in [
                "supported_efforts",
                "supportedEfforts",
                "supported_reasoning_levels",
                "supportedReasoningLevels",
                "supported_reasoning_efforts",
                "supportedReasoningEfforts",
                "reasoning_efforts",
                "reasoningEfforts",
                "reasoning_levels",
                "reasoningLevels",
                "reasoning",
            ] {
                if let Some(e) = effort_list(&p[k]) {
                    m.efforts = Some(e);
                    break;
                }
            }
            if m.efforts.is_none() {
                for k in [
                    "supported",
                    "supported_efforts",
                    "supportedEfforts",
                    "efforts",
                    "levels",
                    "supported_levels",
                    "supportedLevels",
                    "effort",
                    "level",
                ] {
                    if let Some(e) = effort_list(&p["reasoning"][k]) {
                        m.efforts = Some(e);
                        break;
                    }
                }
            }
            if m.efforts.is_none() {
                let map = p
                    .get("thinkingLevelMap")
                    .or_else(|| p.get("thinking_level_map"))
                    .and_then(Value::as_object);
                if let Some(map) = map {
                    let levels: Vec<_> = EFFORTS
                        .iter()
                        .filter(|level| {
                            let k = if **level == "none" { "off" } else { level };
                            map.get(k).is_some_and(|v| !s(v).is_empty())
                        })
                        .map(|x| x.to_string())
                        .collect();
                    if !levels.is_empty() {
                        m.efforts = Some(levels)
                    }
                }
            }
            if m.efforts.is_none() && (p["reasoning"] == true || p["supports_reasoning"] == true) {
                m.efforts = Some(vec!["low".into(), "medium".into(), "high".into()])
            }
        }
        if m.inputs.is_none() {
            for k in ["input_modalities", "inputModalities", "modalities", "input"] {
                let mut val = &p[k];
                if k == "modalities" && val.is_object() {
                    val = &val["input"]
                }
                let mut seen = HashSet::new();
                let got: Vec<String> = values(val)
                    .iter()
                    .map(|x| s(x).to_lowercase())
                    .filter(|x| (x == "text" || x == "image") && seen.insert(x.clone()))
                    .collect();
                if !got.is_empty() {
                    m.inputs = Some(got);
                    break;
                }
            }
        }
        m.non_chat |= non_chat(p);
    }
}
pub fn normalize(list: Vec<ModelRow>, meta: Vec<ModelRow>) -> Vec<Model> {
    let by: BTreeMap<_, _> = meta.into_iter().map(|r| (r.id, r.fields)).collect();
    let mut seen = HashSet::new();
    let mut out = vec![];
    for row in list {
        if !seen.insert(row.id.clone()) {
            continue;
        }
        let mut m = Model {
            id: row.id.clone(),
            ..Model::default()
        };
        read_model(&mut m, &row.fields);
        if let Some(f) = by.get(&row.id)
            && !m.non_chat
        {
            let (w, mx, pc) = (m.window, m.max_window, m.effective_percent);
            read_model(&mut m, f);
            if w != 0 || mx != 0 {
                m.window = w;
                m.max_window = mx;
                m.effective_percent = pc
            }
        }
        if m.label.is_empty() {
            m.label = m.id.clone()
        }
        if m.window == 0 {
            m.window = m.max_window
        }
        if m.window == 0 && m.max_output > 0 {
            m.window = m.max_output.saturating_mul(4)
        }
        m.max_window = m.max_window.max(m.window);
        if !m.non_chat {
            out.push(m)
        }
    }
    out
}
pub fn endpoint(raw: &str) -> Result<Url> {
    let u = Url::parse(raw.trim()).context(
        "endpoint must be an absolute HTTP(S) URL without URL credentials or a fragment",
    )?;
    if !["http", "https"].contains(&u.scheme())
        || u.host_str().is_none()
        || !u.username().is_empty()
        || u.password().is_some()
        || u.fragment().is_some()
    {
        bail!("endpoint must be an absolute HTTP(S) URL without URL credentials or a fragment")
    }
    Ok(u)
}
pub fn listing_url(mut u: Url) -> Url {
    let p = u.path().trim_end_matches('/').to_owned();
    let p = if p.ends_with("/models") {
        p
    } else if p.ends_with("/v1") {
        format!("{p}/models")
    } else {
        format!("{p}/v1/models")
    };
    u.set_path(&p);
    u
}
pub fn http_client() -> Result<reqwest::blocking::Client> {
    Ok(reqwest::blocking::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()?)
}

pub fn fetch_json(
    client: &reqwest::blocking::Client,
    url: &Url,
    mode: &str,
    key: &str,
    version: &str,
    timeout: Duration,
) -> std::result::Result<Value, (u16, anyhow::Error)> {
    use std::io::Read;
    let mut req = client
        .get(url.clone())
        .timeout(timeout)
        .header("Accept", "application/json");
    if matches!(mode, "x-api-key" | "anthropic-token") {
        req = req.header(
            "anthropic-version",
            if version.is_empty() {
                "2023-06-01"
            } else {
                version
            },
        );
    }
    if !key.is_empty() {
        if mode == "x-api-key" {
            req = req.header("x-api-key", key);
        } else if mode != "none" {
            req = req.bearer_auth(key);
        }
    }
    let res = req.send().map_err(|err| {
        (
            0,
            if err.is_timeout() {
                anyhow::anyhow!("catalog request timed out")
            } else {
                anyhow::anyhow!(
                    "could not reach catalog host {}",
                    url.host_str().unwrap_or_default()
                )
            },
        )
    })?;
    let status = res.status().as_u16();
    if status != 200 {
        return Err((
            status,
            anyhow::anyhow!("catalog request returned HTTP {status}"),
        ));
    }
    const LIMIT: usize = 16 << 20;
    let mut bytes = Vec::new();
    let invalid = || {
        (
            status,
            anyhow::anyhow!("catalog response is not a valid JSON document within 16 MiB"),
        )
    };
    res.take((LIMIT + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|_| invalid())?;
    if bytes.len() > LIMIT {
        return Err(invalid());
    }
    serde_json::from_slice(&bytes).map_err(|_| invalid())
}

pub fn fetch_catalog(p: &Provider, key: &str, deadline: std::time::Instant) -> Result<Vec<Model>> {
    let catalog_only = p.base_url.trim().is_empty() && !p.metadata_url.is_empty();
    let base = endpoint(if catalog_only {
        &p.metadata_url
    } else {
        &p.base_url
    })
    .context("the client configuration needs a model API URL")?;
    let mut url = listing_url(base.clone());
    let client = http_client()?;
    let request = |url: &Url, mode: &str, key: &str| {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        if left.is_zero() {
            return Err((0, anyhow::anyhow!("catalog request timed out")));
        }
        fetch_json(
            &client,
            url,
            mode,
            key,
            &p.anthropic_version,
            left.min(Duration::from_secs(10)),
        )
    };
    let rejected = |status| matches!(status, 400 | 401 | 403);
    let mut active = Credential {
        mode: p.auth_mode().to_owned(),
        value: key.to_owned(),
    };
    let mut with_key = |url: &Url| {
        let result = request(url, &active.mode, &active.value);
        if result.as_ref().is_err_and(|(status, _)| rejected(*status)) {
            for candidate in &p.credentials {
                if candidate.value == active.value && candidate.mode == active.mode {
                    continue;
                }
                match request(url, &candidate.mode, &candidate.value) {
                    Ok(payload) => {
                        active = candidate.clone();
                        return Ok(payload);
                    }
                    Err((status, _)) if rejected(status) => {}
                    Err(error) => return Err(error),
                }
            }
        }
        result
    };
    let mut list = Vec::new();
    let mut cursors = HashSet::new();
    if !catalog_only {
        loop {
            let payload = match with_key(&url) {
                Ok(payload) => payload,
                Err((404 | 405, _)) if list.is_empty() && !p.metadata_url.is_empty() => break,
                Err((_, error)) => return Err(error.context("/v1/models")),
            };
            list.extend(rows(&payload).context("/v1/models did not return a model list")?);
            if payload["has_more"] != true {
                break;
            }
            let cursor = field(&payload, &["last_id"]);
            if cursor.is_empty() || !cursors.insert(cursor.clone()) {
                bail!("/v1/models returned a missing or repeated pagination cursor");
            }
            let query: Vec<_> = url
                .query_pairs()
                .filter(|(name, _)| name != "after_id")
                .map(|(name, value)| (name.into_owned(), value.into_owned()))
                .collect();
            url.query_pairs_mut()
                .clear()
                .extend_pairs(query)
                .append_pair("after_id", &cursor);
        }
    }
    let mut metadata = Vec::new();
    if !p.metadata_url.is_empty() {
        let url = endpoint(&p.metadata_url).context("client model_catalog_url")?;
        let payload = if !catalog_only && base.origin() == url.origin() {
            with_key(&url)
        } else {
            request(&url, "none", "")
        }
        .map_err(|(_, error)| error)
        .context("client model_catalog_url")?;
        metadata =
            rows(&payload).context("client model_catalog_url did not return a model list")?;
        if list.is_empty() {
            list = std::mem::take(&mut metadata);
        }
    }
    let models = normalize(list, metadata);
    if models.is_empty() {
        bail!("provider returned no conversation models");
    }
    Ok(models)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn list_rows_and_models_normalize() {
        let v = serde_json::json!({"data":[{"id":"m","context_window":120000,"max_tokens":10000,"input_modalities":["text","image"]}]});
        let got = normalize(rows(&v).unwrap(), vec![]);
        assert_eq!(got[0].window, 120000);
        assert_eq!(got[0].inputs.as_ref().unwrap().len(), 2)
    }
    #[test]
    fn endpoint_rejects_credentials() {
        assert!(endpoint("https://u:p@host").is_err())
    }
}

#[cfg(test)]
mod request_tests {
    use super::*;
    use std::{
        io::{Read, Write},
        net::TcpListener,
        thread,
    };
    fn server(replies: Vec<(u16, String)>) -> (String, thread::JoinHandle<Vec<(String, String)>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let join = thread::spawn(move || {
            let mut requests = Vec::new();
            for (status, body) in replies {
                let (mut stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                let mut request = Vec::new();
                let mut buf = [0; 2048];
                loop {
                    let n = stream.read(&mut buf).unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    request.extend_from_slice(&buf[..n]);
                    if request.windows(4).any(|w| w == b"\r\n\r\n") {
                        break;
                    }
                }
                let text = String::from_utf8_lossy(&request);
                let mut lines = text.lines();
                let target = lines
                    .next()
                    .unwrap_or("")
                    .split_whitespace()
                    .nth(1)
                    .unwrap_or("")
                    .to_owned();
                let auth = lines
                    .find(|line| line.to_ascii_lowercase().starts_with("authorization:"))
                    .unwrap_or("")
                    .to_owned();
                requests.push((target, auth));
                let phrase = if status == 200 { "OK" } else { "Unauthorized" };
                write!(stream,"HTTP/1.1 {status} {phrase}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
            }
            requests
        });
        (format!("http://{address}"), join)
    }
    #[test]
    fn fallback_credential_is_reused_across_pages() {
        let (base,server)=server(vec![(401,"{}".into()),(200,r#"{"data":[{"id":"one","context_window":100000}],"has_more":true,"last_id":"one"}"#.into()),(200,r#"{"data":[{"id":"two","context_window":200000}],"has_more":false}"#.into())]);
        let provider = Provider {
            base_url: base,
            auth_mode: "bearer".into(),
            credentials: vec![Credential {
                value: "new".into(),
                mode: "bearer".into(),
            }],
            ..Provider::default()
        };
        let models = fetch_catalog(
            &provider,
            "old",
            std::time::Instant::now() + Duration::from_secs(5),
        )
        .unwrap();
        assert_eq!(
            models.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            vec!["one", "two"]
        );
        let requests = server.join().unwrap();
        assert_eq!(requests.len(), 3);
        assert!(requests[0].1.contains("Bearer old"));
        assert!(requests[1].1.contains("Bearer new"));
        assert!(requests[2].1.contains("Bearer new"));
        assert!(requests[2].0.contains("after_id=one"));
    }
    #[test]
    fn redirect_is_not_followed_or_treated_as_a_listing() {
        let (base, server) = server(vec![(302, "{}".into())]);
        let p = Provider {
            base_url: base,
            ..Provider::default()
        };
        assert!(fetch_catalog(&p, "", std::time::Instant::now() + Duration::from_secs(5)).is_err());
        server.join().unwrap();
    }
}

#[cfg(test)]
mod metadata_tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn output_only_window_and_explicit_context() {
        let list = json!({"data":[{"id":"cap","max_tokens":32000},{"id":"stated","max_tokens":32000,"max_input_tokens":170000},{"id":"none"}]});
        let models = normalize(rows(&list).unwrap(), vec![]);
        let window = |id: &str| models.iter().find(|m| m.id == id).unwrap().window;
        assert_eq!(window("cap"), 128000);
        assert_eq!(window("stated"), 170000);
        assert_eq!(window("none"), 0);
    }
    #[test]
    fn conversation_and_media_metadata_are_distinct() {
        let list = json!({"data":[{"id":"vision","input_modalities":["image","text"],"modalities":{"output":["text"]}},{"id":"generator","type":"image"},{"id":"voice","conversation":false}]});
        let models = normalize(rows(&list).unwrap(), vec![]);
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].id, "vision");
    }
}
