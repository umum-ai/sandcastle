//! The configuration reference, held to the keys the code takes: read from the structs `Config` and
//! `Settings` are parsed into, never from a list of their own.

use std::collections::BTreeMap;

use sandcastle_core::config::{Config, PROVIDER_CREDENTIALS, Settings};
use serde_yaml::Value;

use super::read;

const REFERENCE: &str = "docs/reference/configuration.md";

/// A key the code takes, and whether it must be given.
type Keys = BTreeMap<String, bool>;

/// Adds the keys of the struct `name` of `code`, those of its fields' structs too, each under `at`.
fn keys_of(code: &str, name: &str, at: &str, keys: &mut Keys) {
    let body = code
        .split_once(&format!("pub struct {name} {{\n"))
        .unwrap_or_else(|| panic!("{name} is no struct of the config's code"))
        .1;
    let mut attributes = String::new();
    for line in body.lines().take_while(|line| *line != "}") {
        let line = line.trim();
        if line.starts_with("//") {
            continue;
        }
        let Some((field, kind)) = line.strip_prefix("pub ").and_then(|l| l.split_once(": ")) else {
            attributes.push_str(line);
            continue;
        };
        // the roots are read entry by entry, through a type of their own
        let kind = match kind.trim_end_matches(',') {
            "Roots" => "Vec<Root>",
            kind => kind,
        };
        let within = |open: &str| Some(kind.strip_prefix(open)?.strip_suffix('>').unwrap());
        for renaming in ["rename", "flatten", "alias"] {
            assert!(!attributes.contains(renaming), "{name}.{field}: {renaming}");
        }
        let key = format!("{at}{field}");
        let given = within("Option<").is_none() && !attributes.contains("default");
        let (inner, under) = [
            ("Vec<", "[]."),
            ("BTreeMap<String, ", ".<name>."),
            ("Option<", "."),
        ]
        .into_iter()
        .find_map(|(open, under)| Some((within(open)?, under)))
        .unwrap_or((kind, "."));
        // Heap allocation does not introduce a level in the settings file.
        let inner = inner
            .strip_prefix("Box<")
            .and_then(|s| s.strip_suffix('>'))
            .unwrap_or(inner);
        keys.insert(key.clone(), given);
        if code.contains(&format!("pub struct {inner} {{\n")) {
            keys_of(code, inner, &format!("{key}{under}"), keys);
        }
        attributes.clear();
    }
    assert!(attributes.is_empty(), "{name}: what is {attributes}");
}

/// The keys of the file that `root` (`Config` or `Settings`) is parsed from.
fn keys(root: &str) -> Keys {
    let code: String = ["config.rs", "config/settings.rs", "config/roots.rs"]
        .map(|file| read(&format!("crates/sandcastle-core/src/{file}")))
        .concat();
    let mut keys = Keys::new();
    keys_of(&code, root, "", &mut keys);
    keys
}

/// The text within `cell`'s backticks.
fn literal(cell: &str) -> Option<&str> {
    let text = cell.strip_prefix('`')?.strip_suffix('`')?;
    (!text.is_empty()).then_some(text)
}

/// The rows of the tables of `section`: key, default and example.
fn rows(section: &str) -> Vec<[&str; 3]> {
    (section.lines())
        .filter(|line| line.starts_with("| `"))
        .map(|line| {
            let cells: Vec<&str> = line.trim_matches('|').split(" | ").map(str::trim).collect();
            let [key, default, example, what] = cells[..] else {
                panic!("not four cells: {line}");
            };
            assert!(!what.is_empty(), "{line}");
            [literal(key).unwrap(), default, example]
        })
        .collect()
}

/// The place of the key `path` in `file`, made on the way: a map's entry is `api`, a list's the last.
fn place<'a>(file: &'a mut Value, path: &str) -> (&'a mut Value, String) {
    let (parents, key) = path.rsplit_once('.').unwrap_or(("", path));
    let mut at = file;
    for part in parents.split('.').filter(|part| !part.is_empty()) {
        let name = part.trim_end_matches("[]").replace("<name>", "api");
        at = &mut at[name.as_str()];
        if part.ends_with("[]") {
            at = at.as_sequence_mut().unwrap().last_mut().unwrap();
        }
    }
    (at, key.to_owned())
}

/// `file` with `value` at `path`, or (`None`) without the key.
fn with(file: &Value, path: &str, value: Option<Value>) -> String {
    let mut file = file.clone();
    let (parent, key) = place(&mut file, path);
    match value {
        Some(value) => parent[key.as_str()] = value,
        None => drop(parent.as_mapping_mut().unwrap().remove(key.as_str())),
    }
    serde_yaml::to_string(&file).unwrap()
}

/// What is wrong with `section` as the reference of `keys`, whose file `parsed` reads (what it reads
/// as text, or why it does not).
fn wrong(section: &str, keys: &Keys, parsed: fn(&str) -> Result<String, String>) -> Vec<String> {
    let rows = rows(section);
    let mut wrong = Vec::new();
    let mut whole = Value::Mapping(serde_yaml::Mapping::new());
    for key in keys.keys() {
        match rows.iter().filter(|[named, ..]| named == key).count() {
            0 => wrong.push(format!("{key}: not in the reference")),
            1 => {}
            _ => wrong.push(format!("{key}: duplicate rows")),
        }
    }
    for [key, default, example] in &rows {
        let Some(&given) = keys.get(*key) else {
            wrong.push(format!("{key}: the code takes no such key"));
            continue;
        };
        match *default {
            "required" if given => {}
            "required" => wrong.push(format!("{key}: is not required")),
            _ if given => wrong.push(format!("{key}: is required")),
            "none" => {}
            other if literal(other).is_some() => {}
            _ => wrong.push(format!("{key}: no default")),
        }
        match literal(example).map(serde_yaml::from_str::<Value>) {
            Some(Ok(value)) => {
                let (parent, name) = place(&mut whole, key);
                parent[name.as_str()] = value;
            }
            _ => wrong.push(format!("{key}: no example")),
        }
    }
    if !wrong.is_empty() {
        return wrong;
    }
    // the examples together are one file the code takes, and a key left out reads as its default
    if let Err(e) = parsed(&serde_yaml::to_string(&whole).unwrap()) {
        return vec![format!("the examples: {e}")];
    }
    for [key, default, _] in &rows {
        let Some(default) = literal(default) else {
            continue;
        };
        let default = serde_yaml::from_str(default).unwrap();
        let (absent, given) = (with(&whole, key, None), with(&whole, key, Some(default)));
        if parsed(&absent).unwrap() != parsed(&given).unwrap() {
            wrong.push(format!("{key}: another default"));
        }
    }
    wrong
}

/// The reference's sections: the config's, the instance settings' and the environment variables'.
fn sections(reference: &str) -> [&str; 3] {
    let (_, config) = reference.split_once("\n## The config\n").unwrap();
    let (config, settings) = config.split_once("\n## The instance settings\n").unwrap();
    let (settings, variables) = settings.split_once("\n## Environment variables\n").unwrap();
    [config, settings, variables]
}

fn config(text: &str) -> Result<String, String> {
    let parsed = Config::parse(text).map_err(|e| e.to_string())?;
    Ok(format!("{:?}", parsed.0))
}

fn settings(text: &str) -> Result<String, String> {
    let parsed = Settings::from_yaml(text).map_err(|e| e.to_string())?;
    Ok(format!("{parsed:?}"))
}

#[test]
fn the_reference_gives_every_key_its_default_and_an_example() {
    let reference = read(REFERENCE);
    let [of_config, of_settings, _] = sections(&reference);
    let mut found = wrong(of_config, &keys("Config"), config);
    found.extend(wrong(of_settings, &keys("Settings"), settings));
    assert!(found.is_empty(), "{REFERENCE}: {found:#?}");
}

/// A key left out, without its default or its example, or with another default, fails by its name.
#[test]
fn a_gap_of_the_reference_is_named() {
    let reference = read(REFERENCE);
    let [section, ..] = sections(&reference);
    let row = |key: &str| {
        let start = format!("| `{key}` |");
        section.lines().find(|l| l.starts_with(&start)).unwrap()
    };
    let (ttl, path) = (row("limits.ttl"), row("stack.path"));
    let duplicate = format!("{ttl}\n{ttl}");
    for (from, to, says) in [
        (ttl, "", "limits.ttl: not in the reference"),
        (ttl, duplicate.as_str(), "limits.ttl: duplicate rows"),
        (
            "| `72h` | `24h` |",
            "|  | `24h` |",
            "limits.ttl: no default",
        ),
        (
            "| `72h` | `24h` |",
            "| `72h` |  |",
            "limits.ttl: no example",
        ),
        (
            "| `72h` | `24h` |",
            "| `71h` | `24h` |",
            "limits.ttl: another default",
        ),
        (
            "| `72h` | `24h` |",
            "| required | `24h` |",
            "limits.ttl: is not required",
        ),
        (path, "", "stack.path: not in the reference"),
        (
            "`limits.ttl`",
            "`limits.tll`",
            "limits.tll: the code takes no such key",
        ),
    ] {
        let found = wrong(&section.replacen(from, to, 1), &keys("Config"), config);
        assert!(found.contains(&says.to_owned()), "{says}: {found:?}");
    }
}

/// The reference names every environment variable of Sandcastle's that the code reads.
#[test]
fn the_reference_names_every_variable() {
    let reference = read(REFERENCE);
    let [config, _, section] = sections(&reference);
    for name in PROVIDER_CREDENTIALS {
        assert!(config.contains(&format!("`{name}`")), "{REFERENCE}: {name}");
    }
    let mut dirs = vec![std::path::Path::new(super::ROOT).join("crates")];
    let mut read = 0;
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() && !path.ends_with("tests") && !path.ends_with("examples") {
                dirs.push(path);
            } else if path.extension().is_some_and(|e| e == "rs") {
                let code = std::fs::read_to_string(&path).unwrap();
                for name in code.split('"').filter(|part| {
                    part.starts_with("SANDCASTLE_")
                        && !part.ends_with('_')
                        && part.bytes().all(|b| b.is_ascii_uppercase() || b == b'_')
                }) {
                    let named = section.contains(&format!("`{name}`"));
                    assert!(named, "{}: {name}", path.display());
                    read += 1;
                }
            }
        }
    }
    assert!(read > 0);
}
