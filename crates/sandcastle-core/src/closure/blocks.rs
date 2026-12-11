//! The \`module\` and declaration blocks of a module file, in its HCL or its
//! JSON syntax.

use super::{Block, Source};

/// The `variable` and `output` blocks of a file, `(kind, label)`.
pub(super) fn declarations(text: &str, json: bool) -> anyhow::Result<Vec<(String, String)>> {
    const KINDS: [&str; 2] = ["variable", "output"];
    let mut out = Vec::new();
    if json {
        let root: Json = serde_json::from_str(text)?;
        for body in bodies(&root, "the file")? {
            for kind in KINDS {
                for blocks in all(body, kind) {
                    for labels in bodies(blocks, kind)? {
                        // a label declares a block only with a body: `[]` is none
                        let declared = labels
                            .iter()
                            .filter(|(_, v)| matches!(bodies(v, kind), Ok(b) if !b.is_empty()));
                        out.extend(declared.map(|(name, _)| (kind.into(), name.clone())));
                    }
                }
            }
        }
    } else {
        for b in hcl::parse(text)?.blocks() {
            let kind = b.identifier.as_str();
            if let (true, Some(label)) = (KINDS.contains(&kind), b.labels.first()) {
                out.push((kind.into(), label.as_str().into()));
            }
        }
    }
    Ok(out)
}

/// The one `source` of a block among `sources`; two are refused, as
/// `OpenTofu` refuses a duplicate argument.
pub(super) fn one_source(
    name: &str,
    mut sources: impl Iterator<Item = Source>,
) -> anyhow::Result<Source> {
    let source = sources.next().unwrap_or(Source::Missing);
    anyhow::ensure!(
        sources.next().is_none(),
        "{name} has the argument source more than once"
    );
    Ok(source)
}

pub(super) fn hcl_blocks(content: &str, test: bool) -> anyhow::Result<Vec<Block>> {
    let body = hcl::parse(content)?;
    let module = |b: &hcl::Block, name: String, label: Option<String>| {
        let sources = b
            .body
            .attributes()
            .filter(|a| a.key.as_str() == "source")
            .map(|a| match &a.expr {
                hcl::Expression::String(s) => Source::Plain(s.clone()),
                e => Source::Expression(e.to_string()),
            });
        Ok::<_, anyhow::Error>(Block {
            source: one_source(&name, sources)?,
            module: name,
            label,
        })
    };
    let label = |b: &hcl::Block| b.labels.first().map(|l| l.as_str().to_owned());
    let mut blocks = Vec::new();
    for b in body.blocks() {
        match b.identifier.as_str() {
            "module" => {
                let label = label(b).unwrap_or_default();
                blocks.push(module(b, format!("module \"{label}\""), Some(label))?);
            }
            "run" if test => {
                let run = label(b).unwrap_or_default();
                for m in b
                    .body
                    .blocks()
                    .filter(|m| m.identifier.as_str() == "module")
                {
                    blocks.push(module(m, format!("the module of run \"{run}\""), None)?);
                }
            }
            _ => {}
        }
    }
    Ok(blocks)
}

/// A JSON value as HCL's JSON syntax reads it: an object keeps every
/// member in order, a repeated name included (a block type given twice
/// declares the blocks of both), where `serde_json::Value` keeps the last.
pub(super) enum Json {
    Object(Vec<(String, Self)>),
    Array(Vec<Self>),
    String(String),
    Other(serde_json::Value),
}

impl<'de> serde::Deserialize<'de> for Json {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl<'de> serde::de::Visitor<'de> for Visitor {
            type Value = Json;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("JSON")
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<Json, A::Error> {
                let mut members = Vec::new();
                while let Some(member) = map.next_entry()? {
                    members.push(member);
                }
                Ok(Json::Object(members))
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<Json, A::Error> {
                let mut items = Vec::new();
                while let Some(item) = seq.next_element()? {
                    items.push(item);
                }
                Ok(Json::Array(items))
            }
            fn visit_str<E>(self, s: &str) -> Result<Json, E> {
                Ok(Json::String(s.to_owned()))
            }
            fn visit_bool<E>(self, b: bool) -> Result<Json, E> {
                Ok(Json::Other(b.into()))
            }
            fn visit_i64<E>(self, n: i64) -> Result<Json, E> {
                Ok(Json::Other(n.into()))
            }
            fn visit_u64<E>(self, n: u64) -> Result<Json, E> {
                Ok(Json::Other(n.into()))
            }
            fn visit_f64<E>(self, n: f64) -> Result<Json, E> {
                Ok(Json::Other(n.into()))
            }
            fn visit_unit<E>(self) -> Result<Json, E> {
                Ok(Json::Other(serde_json::Value::Null))
            }
        }
        d.deserialize_any(Visitor)
    }
}

impl std::fmt::Display for Json {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let string = |s: &str| serde_json::Value::from(s);
        match self {
            Self::Object(members) => {
                f.write_str("{")?;
                for (i, (k, v)) in members.iter().enumerate() {
                    write!(f, "{}{}:{v}", if i > 0 { "," } else { "" }, string(k))?;
                }
                f.write_str("}")
            }
            Self::Array(items) => {
                f.write_str("[")?;
                for (i, v) in items.iter().enumerate() {
                    write!(f, "{}{v}", if i > 0 { "," } else { "" })?;
                }
                f.write_str("]")
            }
            Self::String(s) => write!(f, "{}", string(s)),
            Self::Other(v) => write!(f, "{v}"),
        }
    }
}

pub(super) type Members = [(String, Json)];

/// HCL's JSON syntax: a body is an object or an array of objects, and so
/// is each level of a block's labels. Any other form is refused.
pub(super) fn bodies<'v>(value: &'v Json, at: &str) -> anyhow::Result<Vec<&'v Members>> {
    let not = || anyhow::anyhow!("{at} is not a JSON object or an array of objects: {value}");
    match value {
        Json::Object(o) => Ok(vec![o]),
        Json::Array(items) => items
            .iter()
            .map(|i| match i {
                Json::Object(o) => Ok(&o[..]),
                _ => Err(not()),
            })
            .collect(),
        _ => Err(not()),
    }
}

/// Every member named `key`, in order.
pub(super) fn all<'v>(body: &'v Members, key: &'v str) -> impl Iterator<Item = &'v Json> {
    body.iter().filter(move |(k, _)| k == key).map(|(_, v)| v)
}

pub(super) fn json_blocks(root: &Json, test: bool) -> anyhow::Result<Vec<Block>> {
    let module = |body: &Members, name: String, label: Option<&str>| {
        let sources = all(body, "source").map(|v| match v {
            Json::String(s) => Source::Plain(s.clone()),
            e => Source::Expression(e.to_string()),
        });
        Ok::<_, anyhow::Error>(Block {
            source: one_source(&name, sources)?,
            module: name,
            label: label.map(str::to_owned),
        })
    };
    let mut blocks = Vec::new();
    for body in bodies(root, "the file")? {
        for modules in all(body, "module") {
            for labels in bodies(modules, "\"module\"")? {
                for (name, value) in labels {
                    for b in bodies(value, &format!("module \"{name}\""))? {
                        blocks.push(module(b, format!("module \"{name}\""), Some(name))?);
                    }
                }
            }
        }
        for runs in all(body, "run").filter(|_| test) {
            for labels in bodies(runs, "\"run\"")? {
                for (run, value) in labels {
                    for b in bodies(value, &format!("run \"{run}\""))? {
                        let name = format!("the module of run \"{run}\"");
                        for modules in all(b, "module") {
                            for m in bodies(modules, &name)? {
                                blocks.push(module(m, name.clone(), None)?);
                            }
                        }
                    }
                }
            }
        }
    }
    Ok(blocks)
}
