//! `_analyze` for the mock: simple but plausible. Tokenizers `standard`, `whitespace`, `letter`,
//! `keyword`; token filters `lowercase`, `uppercase`, `asciifolding`, `stop`, `trim`, `reverse`;
//! the character filter `html_strip` (offsets map back to the original text); the built-in
//! analyzers `standard`, `simple`, `whitespace`, `stop`, `keyword`; `explain` in the shape
//! Elasticsearch uses. Indices called `logs-*` define a few analysis components of their own
//! (see [`definitions`]), which `GET {index}/_settings?filter_path=*.settings.index.analysis` shows.
//! Offsets count UTF-16 code units, like Elasticsearch (and JavaScript strings).

use axum::routing::post;

use super::*;
use crate::filter::resolve_indices;

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/_analyze", post(analyze_global).get(analyze_global))
        .route("/{index}/_analyze", post(analyze_index).get(analyze_index))
}

/// Analysis components defined by the `logs-*` indices of the mock, in the shape of
/// `index.analysis`.
pub fn definitions(index: &str) -> Option<Value> {
    index.starts_with("logs-").then(|| {
        json!({
            "analyzer": {
                "ap_text": {"type": "custom", "char_filter": ["ap_html"], "tokenizer": "standard",
                            "filter": ["lowercase", "asciifolding", "ap_stop"]},
                "ap_ws_lower": {"type": "custom", "tokenizer": "ap_whitespace", "filter": ["lowercase"]}
            },
            "normalizer": {"ap_lower": {"type": "custom", "filter": ["lowercase"]}},
            "tokenizer": {"ap_whitespace": {"type": "whitespace"}},
            "filter": {"ap_stop": {"type": "stop", "stopwords": ["the", "a", "an"]}},
            "char_filter": {"ap_html": {"type": "html_strip"}}
        })
    })
}

#[derive(Clone)]
struct Ch {
    c: char,
    start: u32,
    end: u32,
}

#[derive(Clone)]
struct Tok {
    text: String,
    start: u32,
    end: u32,
    kind: &'static str,
    position: u32,
}

fn chars_of(text: &str, base: u32) -> Vec<Ch> {
    let mut at = base;
    text.chars()
        .map(|c| {
            let start = at;
            at += c.len_utf16() as u32;
            Ch { c, start, end: at }
        })
        .collect()
}

fn html_strip(chars: &[Ch]) -> Vec<Ch> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        if chars[i].c == '<'
            && let Some(close) = chars[i..].iter().position(|c| c.c == '>')
        {
            i += close + 1;
            continue;
        }
        if chars[i].c == '&'
            && let Some(semi) = chars[i..].iter().take(8).position(|c| c.c == ';')
        {
            let name: String = chars[i + 1..i + semi].iter().map(|c| c.c).collect();
            let decoded = match name.as_str() {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "nbsp" => Some(' '),
                _ => None,
            };
            if let Some(c) = decoded {
                out.push(Ch {
                    c,
                    start: chars[i].start,
                    end: chars[i + semi].end,
                });
                i += semi + 1;
                continue;
            }
        }
        out.push(chars[i].clone());
        i += 1;
    }
    out
}

fn kind_of(word: &[Ch]) -> &'static str {
    if word.iter().all(|c| c.c.is_ascii_digit()) {
        "<NUM>"
    } else {
        "<ALPHANUM>"
    }
}

fn tokenize(name: &str, chars: &[Ch], first_position: u32) -> Vec<Tok> {
    let mut words: Vec<(Vec<Ch>, &'static str)> = Vec::new();
    match name {
        "keyword" => {
            if !chars.is_empty() {
                words.push((chars.to_vec(), "word"));
            }
        }
        "whitespace" | "letter" | "standard" => {
            let is_word = |i: usize| -> bool {
                let c = chars[i].c;
                match name {
                    "whitespace" => !c.is_whitespace(),
                    "letter" => c.is_alphabetic(),
                    _ => {
                        c.is_alphanumeric()
                            || c == '_'
                            || (c == '\''
                                && i > 0
                                && chars.get(i + 1).is_some_and(|n| n.c.is_alphanumeric())
                                && chars[i - 1].c.is_alphanumeric())
                    }
                }
            };
            let mut cur: Vec<Ch> = Vec::new();
            #[allow(clippy::needless_range_loop)]
            for i in 0..chars.len() {
                if is_word(i) {
                    cur.push(chars[i].clone());
                } else if !cur.is_empty() {
                    words.push((std::mem::take(&mut cur), "?"));
                }
            }
            if !cur.is_empty() {
                words.push((cur, "?"));
            }
        }
        _ => {}
    }
    words
        .into_iter()
        .enumerate()
        .map(|(n, (w, kind))| Tok {
            text: w.iter().map(|c| c.c).collect(),
            start: w[0].start,
            end: w[w.len() - 1].end,
            kind: match (name, kind) {
                ("standard", _) => kind_of(&w),
                _ => "word",
            },
            position: first_position + n as u32,
        })
        .collect()
}

fn fold(c: char) -> String {
    let s = match c {
        'á' | 'à' | 'â' | 'ä' | 'ã' | 'å' => "a",
        'Á' | 'À' | 'Â' | 'Ä' | 'Ã' | 'Å' => "A",
        'é' | 'è' | 'ê' | 'ë' | 'ě' => "e",
        'É' | 'È' | 'Ê' | 'Ë' | 'Ě' => "E",
        'í' | 'ì' | 'î' | 'ï' => "i",
        'Í' | 'Ì' | 'Î' | 'Ï' => "I",
        'ó' | 'ò' | 'ô' | 'ö' | 'õ' => "o",
        'Ó' | 'Ò' | 'Ô' | 'Ö' | 'Õ' => "O",
        'ú' | 'ù' | 'û' | 'ü' | 'ů' => "u",
        'Ú' | 'Ù' | 'Û' | 'Ü' | 'Ů' => "U",
        'ý' | 'ÿ' => "y",
        'Ý' => "Y",
        'č' | 'ç' => "c",
        'Č' | 'Ç' => "C",
        'ď' => "d",
        'Ď' => "D",
        'ň' | 'ñ' => "n",
        'Ň' | 'Ñ' => "N",
        'ř' => "r",
        'Ř' => "R",
        'š' => "s",
        'Š' => "S",
        'ť' => "t",
        'Ť' => "T",
        'ž' => "z",
        'Ž' => "Z",
        'ß' => "ss",
        'æ' => "ae",
        _ => return c.to_string(),
    };
    s.to_owned()
}

const STOP_WORDS: &[&str] = &[
    "a", "an", "and", "are", "as", "at", "be", "but", "by", "for", "if", "in", "into", "is", "it",
    "no", "not", "of", "on", "or", "such", "that", "the", "their", "then", "there", "these",
    "they", "this", "to", "was", "will", "with",
];

/// A resolved token filter: its display name and what it does.
enum Filter {
    Lower,
    Upper,
    Fold,
    Trim,
    Reverse,
    Stop(Vec<String>),
}

fn bad_component(kind: &str, name: &str, index: Option<&str>) -> ApiError {
    match index {
        Some(i) => ApiError::bad_request(format!(
            "failed to find {kind} under [{name}] in index [{i}]"
        )),
        None => ApiError::bad_request(format!("failed to find global {kind} under [{name}]")),
    }
}

fn resolve_filter(
    spec: &Value,
    defs: Option<&Value>,
    index: Option<&str>,
) -> Result<(String, Filter), ApiError> {
    let (name, def): (String, Value) = match spec {
        Value::String(n) => (
            n.clone(),
            defs.and_then(|d| d.pointer(&format!("/filter/{n}")))
                .cloned()
                .unwrap_or_else(|| json!({"type": n})),
        ),
        Value::Object(o) => (
            o.get("type")
                .and_then(Value::as_str)
                .unwrap_or("_anonymous_tokenfilter")
                .to_owned(),
            spec.clone(),
        ),
        _ => {
            return Err(ApiError::bad_request(
                "token filters must be names or objects",
            ));
        }
    };
    let kind = def.get("type").and_then(Value::as_str).unwrap_or("");
    let filter = match kind {
        "lowercase" => Filter::Lower,
        "uppercase" => Filter::Upper,
        "asciifolding" => Filter::Fold,
        "trim" => Filter::Trim,
        "reverse" => Filter::Reverse,
        "stop" => Filter::Stop(match def.get("stopwords").and_then(Value::as_array) {
            Some(list) => list
                .iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect(),
            None => STOP_WORDS.iter().map(|s| (*s).to_owned()).collect(),
        }),
        _ => {
            return Err(bad_component(
                "token filter",
                spec.as_str().unwrap_or(&name),
                index.filter(|_| defs.is_some()),
            ));
        }
    };
    Ok((name, filter))
}

fn apply(filter: &Filter, tokens: &[Tok]) -> Vec<Tok> {
    tokens
        .iter()
        .filter_map(|t| {
            let mut t = t.clone();
            match filter {
                Filter::Lower => t.text = t.text.to_lowercase(),
                Filter::Upper => t.text = t.text.to_uppercase(),
                Filter::Fold => t.text = t.text.chars().map(fold).collect(),
                Filter::Trim => t.text = t.text.trim().to_owned(),
                Filter::Reverse => t.text = t.text.chars().rev().collect(),
                Filter::Stop(words) => {
                    if words.contains(&t.text) {
                        return None;
                    }
                }
            }
            Some(t)
        })
        .collect()
}

/// What to run: character filters, a tokenizer, token filters, and whether Elasticsearch would
/// call the analyzer custom in an explain answer.
struct Chain {
    char_filters: Vec<String>,
    tokenizer: String,
    filters: Vec<Value>,
    custom: bool,
    name: String,
}

fn builtin_chain(name: &str) -> Option<Chain> {
    let (tokenizer, filters): (&str, Vec<&str>) = match name {
        "standard" => ("standard", vec!["lowercase"]),
        "simple" => ("letter", vec!["lowercase"]),
        "whitespace" => ("whitespace", vec![]),
        "stop" => ("letter", vec!["lowercase", "stop"]),
        "keyword" => ("keyword", vec![]),
        _ => return None,
    };
    Some(Chain {
        char_filters: vec![],
        tokenizer: tokenizer.to_owned(),
        filters: filters.into_iter().map(|f| json!(f)).collect(),
        custom: false,
        name: name.to_owned(),
    })
}

fn string_list(v: Option<&Value>) -> Vec<Value> {
    v.and_then(Value::as_array).cloned().unwrap_or_default()
}

fn chain_for(body: &Value, index: Option<&str>) -> Result<(Chain, Option<Value>), ApiError> {
    let defs = index.and_then(definitions);
    let text_of = |k: &str| body.get(k).and_then(Value::as_str).map(str::to_owned);
    let from_def = |kind: &str, name: &str| -> Option<Value> {
        defs.as_ref()
            .and_then(|d| d.pointer(&format!("/{kind}/{name}")))
            .cloned()
    };
    let chain_of_def = |name: &str, def: &Value| -> Chain {
        let tok = def
            .get("tokenizer")
            .and_then(Value::as_str)
            .unwrap_or("standard");
        let tok_type = from_def("tokenizer", tok)
            .and_then(|d| d.get("type").and_then(Value::as_str).map(str::to_owned))
            .unwrap_or_else(|| tok.to_owned());
        Chain {
            char_filters: string_list(def.get("char_filter"))
                .iter()
                .filter_map(|v| v.as_str())
                .map(|n| {
                    from_def("char_filter", n)
                        .and_then(|d| d.get("type").and_then(Value::as_str).map(str::to_owned))
                        .unwrap_or_else(|| n.to_owned())
                })
                .collect(),
            tokenizer: tok_type,
            filters: string_list(def.get("filter")),
            custom: true,
            name: name.to_owned(),
        }
    };
    if let Some(field) = text_of("field") {
        let index_name = index.ok_or_else(|| ApiError::bad_request("field needs an index"))?;
        let analyzer = match field.as_str() {
            "message" if defs.is_some() => "ap_text",
            "message" => "standard",
            "message.keyword" | "host.name" => "keyword",
            _ => {
                return Err(ApiError::bad_request(format!(
                    "Can't find field [{field}] in index [{index_name}]"
                )));
            }
        };
        let chain = match from_def("analyzer", analyzer) {
            Some(def) => chain_of_def(analyzer, &def),
            None => builtin_chain(analyzer).expect("known"),
        };
        return Ok((chain, defs));
    }
    if let Some(name) = text_of("analyzer") {
        if let Some(def) = from_def("analyzer", &name) {
            return Ok((chain_of_def(&name, &def), defs));
        }
        let chain = builtin_chain(&name).ok_or_else(|| match index {
            Some(i) => {
                ApiError::bad_request(format!("failed to find analyzer [{name}] in index [{i}]"))
            }
            None => ApiError::bad_request(format!("failed to find global analyzer [{name}]")),
        })?;
        return Ok((chain, defs));
    }
    if let Some(name) = text_of("normalizer") {
        let def = from_def("normalizer", &name).ok_or_else(|| {
            ApiError::bad_request(format!("failed to find normalizer under [{name}]"))
        })?;
        let mut chain = chain_of_def(&name, &def);
        chain.tokenizer = "keyword".to_owned();
        return Ok((chain, defs));
    }
    if body.get("tokenizer").is_some()
        || body.get("filter").is_some()
        || body.get("char_filter").is_some()
    {
        let tok = text_of("tokenizer").unwrap_or_else(|| "keyword".to_owned());
        let tok_type = from_def("tokenizer", &tok)
            .and_then(|d| d.get("type").and_then(Value::as_str).map(str::to_owned))
            .unwrap_or(tok);
        let mut char_filters = Vec::new();
        for v in string_list(body.get("char_filter")) {
            let name = match &v {
                Value::String(n) => from_def("char_filter", n)
                    .and_then(|d| d.get("type").and_then(Value::as_str).map(str::to_owned))
                    .unwrap_or_else(|| n.clone()),
                Value::Object(o) => o
                    .get("type")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
                _ => String::new(),
            };
            char_filters.push(name);
        }
        return Ok((
            Chain {
                char_filters,
                tokenizer: tok_type,
                filters: string_list(body.get("filter")),
                custom: true,
                name: "_anonymous_analyzer_1".to_owned(),
            },
            defs,
        ));
    }
    // The index default analyzer, or standard.
    Ok((builtin_chain("standard").expect("known"), defs))
}

fn token_json(t: &Tok, explain: bool, keyword: Option<bool>) -> Value {
    let mut v = json!({
        "token": t.text, "start_offset": t.start, "end_offset": t.end,
        "type": t.kind, "position": t.position,
    });
    if explain {
        let bytes: Vec<String> = t.text.bytes().map(|b| format!("{b:02x}")).collect();
        v["bytes"] = json!(format!("[{}]", bytes.join(" ")));
        v["positionLength"] = json!(1);
        v["termFrequency"] = json!(1);
        if let Some(k) = keyword {
            v["keyword"] = json!(k);
        }
    }
    v
}

fn run(body: &Value, index: Option<&str>) -> Result<Value, ApiError> {
    let texts: Vec<String> = match body.get("text") {
        Some(Value::String(s)) => vec![s.clone()],
        Some(Value::Array(a)) => a
            .iter()
            .filter_map(|v| v.as_str().map(str::to_owned))
            .collect(),
        _ => return Err(ApiError::bad_request("text is missing")),
    };
    let explain = body
        .get("explain")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let (chain, defs) = chain_for(body, index)?;
    if !["standard", "whitespace", "letter", "keyword"].contains(&chain.tokenizer.as_str()) {
        return Err(bad_component(
            "tokenizer",
            &chain.tokenizer,
            index.filter(|_| defs.is_some()),
        ));
    }
    let mut filters = Vec::new();
    for f in &chain.filters {
        filters.push(resolve_filter(f, defs.as_ref(), index)?);
    }
    for cf in &chain.char_filters {
        if cf != "html_strip" {
            return Err(bad_component(
                "char filter",
                cf,
                index.filter(|_| defs.is_some()),
            ));
        }
    }
    let mut filtered_texts: Vec<Vec<String>> = vec![Vec::new(); chain.char_filters.len()];
    let mut stage_tokens: Vec<Vec<Tok>> = vec![Vec::new(); filters.len() + 1];
    let mut offset = 0u32;
    let mut position = 0u32;
    for text in &texts {
        let mut chars = chars_of(text, offset);
        offset = chars.last().map_or(offset, |c| c.end) + 1;
        for (n, _) in chain.char_filters.iter().enumerate() {
            chars = html_strip(&chars);
            filtered_texts[n].push(chars.iter().map(|c| c.c).collect());
        }
        let tokens = tokenize(&chain.tokenizer, &chars, position);
        position = tokens.last().map_or(position, |t| t.position + 1) + 100;
        stage_tokens[0].extend(tokens.clone());
        let mut cur = tokens;
        for (n, (_, f)) in filters.iter().enumerate() {
            cur = apply(f, &cur);
            stage_tokens[n + 1].extend(cur.clone());
        }
    }
    let last = stage_tokens.last().cloned().unwrap_or_default();
    if !explain {
        return Ok(
            json!({"tokens": last.iter().map(|t| token_json(t, false, None)).collect::<Vec<_>>()}),
        );
    }
    let list = |toks: &[Tok], kw: Option<bool>| -> Vec<Value> {
        toks.iter().map(|t| token_json(t, true, kw)).collect()
    };
    if !chain.custom {
        return Ok(json!({"detail": {"custom_analyzer": false,
            "analyzer": {"name": chain.name, "tokens": list(&last, None)}}}));
    }
    Ok(json!({"detail": {
        "custom_analyzer": true,
        "charfilters": chain.char_filters.iter().zip(&filtered_texts)
            .map(|(n, t)| json!({"name": n, "filtered_text": t})).collect::<Vec<_>>(),
        "tokenizer": {"name": chain.tokenizer, "tokens": list(&stage_tokens[0], None)},
        "tokenfilters": filters.iter().enumerate()
            .map(|(n, (name, _))| json!({"name": name, "tokens": list(&stage_tokens[n + 1], Some(false))}))
            .collect::<Vec<_>>(),
    }}))
}

fn parse(body: &Bytes) -> Result<Value, ApiError> {
    serde_json::from_slice(body).map_err(|e| {
        ApiError::new(
            StatusCode::BAD_REQUEST,
            "x_content_parse_exception",
            format!("[1:1] failed to parse: {e}"),
        )
    })
}

async fn analyze_global(q: Params, body: Bytes) -> Result<Response, ApiError> {
    let value = run(&parse(&body)?, None)?;
    Ok(ok_json(value, &q))
}

async fn analyze_index(
    State(st): Shared,
    Path(index): Path<String>,
    q: Params,
    body: Bytes,
) -> Result<Response, ApiError> {
    let parsed = parse(&body)?;
    let name = index.clone();
    let value = blocking(move || -> Result<Value, ApiError> {
        let c = st.snapshot();
        let mask = resolve_indices(&c, &name).map_err(|n| ApiError::index_not_found(&n))?;
        let first = mask
            .iter()
            .position(|m| *m)
            .map(|i| c.indices[i].name.clone())
            .ok_or_else(|| ApiError::index_not_found(&name))?;
        run(&parsed, Some(&first))
    })
    .await??;
    Ok(ok_json(value, &q))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tokens(body: Value, index: Option<&str>) -> Vec<(String, u64, u64, u64)> {
        run(&body, index).ok().unwrap()["tokens"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| {
                (
                    t["token"].as_str().unwrap().to_owned(),
                    t["start_offset"].as_u64().unwrap(),
                    t["end_offset"].as_u64().unwrap(),
                    t["position"].as_u64().unwrap(),
                )
            })
            .collect()
    }

    #[test]
    fn standard_lowercases_and_whitespace_does_not() {
        let t = tokens(
            json!({"text": "The Quick-Fox", "analyzer": "standard"}),
            None,
        );
        assert_eq!(
            t,
            [
                ("the".into(), 0, 3, 0),
                ("quick".into(), 4, 9, 1),
                ("fox".into(), 10, 13, 2)
            ]
        );
        let t = tokens(
            json!({"text": "The Quick-Fox", "analyzer": "whitespace"}),
            None,
        );
        assert_eq!(t[1].0, "Quick-Fox");
    }

    #[test]
    fn html_strip_maps_offsets_back_and_explain_has_every_stage() {
        let body = json!({"text": "<b>Caf\u{e9}</b>", "tokenizer": "standard",
            "char_filter": ["html_strip"], "filter": ["lowercase", "asciifolding"], "explain": true});
        let d = &run(&body, None).ok().unwrap()["detail"];
        assert_eq!(d["custom_analyzer"], true);
        assert_eq!(d["charfilters"][0]["filtered_text"][0], "Caf\u{e9}");
        assert_eq!(d["tokenizer"]["tokens"][0]["start_offset"], 3);
        assert_eq!(d["tokenizer"]["tokens"][0]["end_offset"], 7);
        assert_eq!(d["tokenfilters"][1]["tokens"][0]["token"], "cafe");
        assert_eq!(d["tokenfilters"][1]["tokens"][0]["keyword"], false);
    }

    #[test]
    fn stop_keeps_the_position_gap_and_unknown_names_fail() {
        let t = tokens(json!({"text": "a cat", "analyzer": "stop"}), None);
        assert_eq!(t, [("cat".into(), 2, 5, 1)]);
        assert!(run(&json!({"text": "x", "analyzer": "nope"}), None).is_err());
        assert!(
            run(
                &json!({"text": "x", "tokenizer": "standard", "filter": ["nope"]}),
                None
            )
            .is_err()
        );
    }
}
