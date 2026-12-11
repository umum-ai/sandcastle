//! The module's grants on buckets, judged: its expressions are evaluated
//! with fixed variables and each IAM condition on the names of objects,
//! those of the Store made by the product's own key builders.

use hcl::eval::{Context, Evaluate as _, FuncArgs, FuncDef, ParamType};
use hcl::{Block, Body, Value};
use sandcastle_core::basis::Basis;
use sandcastle_core::roots::{self, keys};
use sandcastle_core::{events, logs, replies, staging};

use crate::bootstrap_gcp::{attr, blocks, grants, local, nested, resource};

const STORE: &str = "sc-store-42";
const VIEWER: &str = "roles/storage.objectViewer";
const USER: &str = "roles/storage.objectUser";
const ADMIN: &str = "roles/storage.objectAdmin";
/// The identities that hold nothing on a root's state.
const OTHERS: [&str; 4] = ["deployer", "service", "builder", "runtime"];

fn args<const N: usize>(args: FuncArgs) -> [Value; N] {
    args.into_values().try_into().expect("the arity declared")
}

/// The module's own two patterns over a `gs://<bucket>/<prefix>`.
fn regex(call: FuncArgs) -> Result<Value, String> {
    let [pattern, text] = args(call);
    let (bucket, prefix) = text
        .as_str()
        .and_then(|t| t.strip_prefix("gs://")?.split_once('/'))
        .ok_or("no match")?;
    match pattern.as_str() {
        Some("^gs://([^/]+)/") => Ok(Value::from_iter([bucket])),
        Some("^gs://[^/]+/(.+)$") => Ok(Value::from_iter([prefix])),
        other => Err(format!("a pattern this test does not know: {other:?}")),
    }
}

/// `distinct`, and `toset` of strings.
fn distinct(call: FuncArgs) -> Result<Value, String> {
    let [list] = args(call);
    let mut out: Vec<Value> = Vec::new();
    for item in list.as_array().ok_or("not a list")? {
        if !out.contains(item) {
            out.push(item.clone());
        }
    }
    Ok(out.into())
}

fn values(call: FuncArgs) -> Result<Value, String> {
    let [map] = args(call);
    let map = map.as_object().ok_or("not a map")?;
    Ok(map.values().cloned().collect::<Vec<_>>().into())
}

fn contains(call: FuncArgs) -> Result<Value, String> {
    let [list, item] = args(call);
    Ok(list.as_array().ok_or("not a list")?.contains(&item).into())
}

fn startswith(call: FuncArgs) -> Result<Value, String> {
    let [text, prefix] = args(call);
    let text = text.as_str().ok_or("not a string")?;
    Ok(text
        .starts_with(prefix.as_str().ok_or("not a string")?)
        .into())
}

fn alltrue(call: FuncArgs) -> Result<Value, String> {
    let [list] = args(call);
    let mut list = list.as_array().ok_or("not a list")?.iter();
    Ok(list.all(|item| *item == Value::Bool(true)).into())
}

/// The module with fixed variables.
struct Module {
    blocks: Vec<Block>,
    context: Context<'static>,
}

impl Module {
    fn new(read_state: &[&str], root_states: &[&str]) -> Self {
        let blocks = blocks();
        let mut context = Context::new();
        let any = || [ParamType::Any];
        let two = || [ParamType::Any, ParamType::Any];
        context.declare_func("regex", FuncDef::new(regex, two()));
        context.declare_func("distinct", FuncDef::new(distinct, any()));
        context.declare_func("toset", FuncDef::new(distinct, any()));
        context.declare_func("values", FuncDef::new(values, any()));
        context.declare_func("contains", FuncDef::new(contains, two()));
        context.declare_func("startswith", FuncDef::new(startswith, two()));
        context.declare_func("alltrue", FuncDef::new(alltrue, any()));
        let list = |items: &[&str]| Value::from_iter(items.iter().copied());
        context.declare_var(
            "var",
            Value::from_iter([
                ("prefix", Value::from("sc")),
                ("read_state", list(read_state)),
                ("root_states", list(root_states)),
            ]),
        );
        context.declare_var("local", Value::from_iter([("number", 42)]));
        let locals = ["buckets", "read_state", "root_states"]
            .map(|key| (key, local(&blocks, key).evaluate(&context).unwrap()));
        let made = locals[0].1.as_object().unwrap().iter();
        let made = made.map(|(k, name)| (k.clone(), Value::from_iter([("name", name.clone())])));
        context.declare_var(
            "google_storage_bucket",
            Value::from_iter([("bucket", made.collect::<Value>())]),
        );
        context.declare_var("local", Value::from_iter(locals));
        Self { blocks, context }
    }

    /// The context of each instance of a resource: one per entry of its
    /// `for_each`, or the one it is.
    fn instances(&self, body: &Body) -> Vec<Context<'static>> {
        let Some(each) = body.attributes().find(|a| a.key.as_str() == "for_each") else {
            return vec![self.context.clone()];
        };
        let entries: Vec<(Value, Value)> = match each.expr.evaluate(&self.context).unwrap() {
            Value::Object(map) => map.into_iter().map(|(k, v)| (k.into(), v)).collect(),
            Value::Array(set) => set.into_iter().map(|v| (v.clone(), v)).collect(),
            other => panic!("for_each: {other}"),
        };
        entries
            .into_iter()
            .map(|(key, value)| {
                let mut context = self.context.clone();
                context.declare_var("each", Value::from_iter([("key", key), ("value", value)]));
                context
            })
            .collect()
    }

    /// The roles `identity` holds in `bucket` on the object `object`, or on
    /// the bucket itself (where a listing is checked).
    fn roles(&self, identity: &str, bucket: &str, object: Option<&str>) -> Vec<String> {
        let name = object.map_or_else(
            || format!("projects/_/buckets/{bucket}"),
            |o| format!("projects/_/buckets/{bucket}/objects/{o}"),
        );
        let mut roles = Vec::new();
        for (holder, kind, body) in grants(&self.blocks) {
            if holder != identity || kind != "google_storage_bucket_iam_member" {
                continue;
            }
            for context in self.instances(body) {
                if text(body, "bucket", &context) != bucket {
                    continue;
                }
                let condition = body
                    .blocks()
                    .find(|b| b.identifier.as_str() == "condition")
                    .map(|b| text(&b.body, "expression", &context));
                if condition.is_none_or(|c| holds(&c, &name)) {
                    roles.push(text(body, "role", &context));
                }
            }
        }
        roles.sort();
        roles.dedup();
        roles
    }

    /// Whether the plan takes the listed states: every precondition of every
    /// instance of the roots' grant on them holds. Its `for_each` is the
    /// list alone, so it is judged whatever the other variables are.
    fn takes_the_states(&self) -> bool {
        let grant = resource(
            &self.blocks,
            "google_storage_bucket_iam_member",
            "roots_state",
        );
        assert_eq!(attr(grant, "for_each"), "local.root_states");
        let lifecycle = nested(grant, &["lifecycle"]);
        self.instances(grant).iter().all(|context| {
            lifecycle.blocks().all(|b| {
                assert_eq!(b.identifier.as_str(), "precondition");
                expression(&b.body, "condition", context) == Value::Bool(true)
            })
        })
    }
}

fn expression(body: &Body, key: &str, context: &Context<'_>) -> Value {
    let attribute = body.attributes().find(|a| a.key.as_str() == key).unwrap();
    attribute.expr.evaluate(context).unwrap()
}

fn text(body: &Body, key: &str, context: &Context<'_>) -> String {
    let value = expression(body, key, context);
    value
        .as_str()
        .unwrap_or_else(|| panic!("{key}: {value}"))
        .to_owned()
}

/// Whether an IAM condition holds for the resource `name`: the `&&` of
/// terms on `resource.name`, each maybe negated, at most the 12 logical
/// operators IAM takes.
fn holds(condition: &str, name: &str) -> bool {
    let terms: Vec<&str> = condition.split(" && ").collect();
    let operators = terms.len() - 1 + condition.matches('!').count();
    assert!(operators <= 12, "{operators}: {condition}");
    terms.iter().all(|term| {
        let (negated, term) = term.strip_prefix('!').map_or((false, *term), |t| (true, t));
        let quoted = |open: &str, close: &str| -> Option<&str> {
            let literal = term.strip_prefix(open)?.strip_suffix(close)?;
            (!literal.contains('"')).then_some(literal)
        };
        let start = quoted("resource.name.startsWith(\"", "\")").map(|s| name.starts_with(s));
        let whole = || quoted("resource.name == \"", "\"").map(|whole| name == whole);
        let held = start
            .or_else(whole)
            .unwrap_or_else(|| panic!("a term this test does not know: {term}"));
        held != negated
    })
}

const ID: &str = "0123456789abcdef0123456789abcdef";

/// What the roots' executions write in the Store.
fn run_keys() -> Vec<String> {
    let output = logs::key_of("roots.plan-0123456789abcdef", "1", ID).unwrap();
    assert!(output.starts_with(keys::OUTPUTS), "{output}");
    let mut written = vec![
        roots::plan_key("set", 1, "platform/net"),
        roots::lock_key("set", 1, "platform/net"),
        output,
        keys::DRIFT_RUN.to_owned(),
    ];
    for records in [
        keys::ROOT_RUNS,
        keys::PLAN_SETS,
        keys::PLANS,
        keys::LOCKS,
        keys::APPLY_RUNS,
        keys::ROOT_STARTS,
        keys::DRIFT_PLANS,
        keys::OUTPUTS,
    ] {
        written.push(format!("{records}x"));
    }
    written
}

/// What only the service writes: the rest of the roots' records, the
/// replies and the trust area.
fn service_keys() -> Vec<String> {
    let basis = Basis {
        repo: "acme/platform".to_owned(),
        number: 7,
    };
    let mut written = vec![
        replies::reply_key(&roots::reply_id(&basis)),
        sandcastle_core::control::CURRENT.to_owned(),
    ];
    for records in [
        keys::ROOT_PRS,
        keys::ROOT_APPLIES,
        keys::ROOT_LOCKS,
        keys::ROOT_DRIFT,
        keys::LAUNCHES,
        sandcastle_core::trust::TRUST,
        sandcastle_core::trust::DIRS,
    ] {
        written.push(format!("{records}x"));
    }
    written
}

/// The records of stagings whose names begin as the roots' records do.
fn staging_keys() -> Vec<String> {
    ["roots-x", "roots-0123456789abcdef", "roots"]
        .into_iter()
        .flat_map(|name| {
            [
                logs::key_of(name, "1", ID).unwrap(),
                events::events_key(name, 1),
                staging::journal_key(name),
            ]
        })
        .collect()
}

/// The Store as the deployer and the roots identity reach it: both read it
/// whole; the roots identity writes the runs' records alone, the deployer
/// the stagings' and nothing of the roots, the replies or the trust area.
#[test]
fn bootstrap_gcp_roots_records_are_written_by_whose_they_are() {
    let module = Module::new(&[], &[]);
    let on = |identity: &str, key: &str| module.roles(identity, STORE, Some(key));
    for key in run_keys() {
        assert!(key.starts_with(keys::RUNS), "{key}");
        assert_eq!(on("roots", &key), [USER, VIEWER], "{key}");
        assert_eq!(on("deployer", &key), [VIEWER], "{key}");
    }
    for key in service_keys() {
        assert_eq!(on("roots", &key), [VIEWER], "{key}");
        assert_eq!(on("deployer", &key), [VIEWER], "{key}");
        assert_eq!(on("service", &key), [ADMIN], "{key}");
    }
    for key in staging_keys() {
        assert_eq!(on("roots", &key), [VIEWER], "{key}");
        assert_eq!(on("deployer", &key), [ADMIN, VIEWER], "{key}");
    }
    // the stagings' states and build contexts are not the roots'
    for bucket in ["sc-state-42", "sc-source-42"] {
        assert_eq!(module.roles("deployer", bucket, Some("x")).len(), 1);
        assert_eq!(
            module.roles("roots", bucket, Some("x")),
            [] as [std::string::String; 0]
        );
        assert_eq!(
            module.roles("roots", bucket, None),
            [] as [std::string::String; 0]
        );
    }
}

/// The roots identity reads and writes what is under each listed prefix,
/// the backend's lock included, lists the bucket and reads nothing else of
/// it; no other identity holds anything there.
#[test]
fn bootstrap_gcp_roots_states_open_their_prefix_to_the_roots_alone() {
    let states = ["gs://tf/net", "gs://tf/net", "gs://tf/net/dns", "gs://b/a"];
    let module = Module::new(&["gs://tf/net-2"], &states);
    let on = |identity: &str, object: &str| module.roles(identity, "tf", Some(object));
    for object in [
        "net/default.tfstate",
        "net/default.tflock",
        "net/dns/default.tfstate",
    ] {
        assert_eq!(on("roots", object), [USER], "{object}");
        for other in OTHERS {
            assert!(on(other, object).is_empty(), "{other}: {object}");
        }
    }
    for object in ["net-2/default.tfstate", "net", "a/default.tfstate", "x"] {
        assert!(on("roots", object).is_empty(), "{object}");
    }
    for bucket in ["tf", "b"] {
        assert_eq!(module.roles("roots", bucket, None), [VIEWER], "{bucket}");
        for other in OTHERS {
            assert!(module.roles(other, bucket, None).is_empty(), "{other}");
        }
    }
    // a state of no root, shared: read by those who read it
    assert_eq!(on("deployer", "net-2/default.tfstate"), [VIEWER]);
}

/// A root's state in a bucket of the instance's own is refused, and so is a
/// `read_state` source inside a listed prefix.
#[test]
fn bootstrap_gcp_roots_states_refuse_own_buckets_and_shared_states() {
    let takes = |read: &[&str], roots: &[&str]| Module::new(read, roots).takes_the_states();
    for own in [STORE, "sc-state-42", "sc-source-42"] {
        assert!(!takes(&[], &["gs://tf/net", &format!("gs://{own}/net")]));
    }
    for inside in ["gs://tf/net", "gs://tf/net/dns"] {
        let read = ["gs://tf/shared", inside];
        assert!(!takes(&read, &["gs://b/a", "gs://tf/net"]), "{inside}");
    }
    let outside = ["gs://tf/net-2", "gs://b/net", "gs://tf/shared"];
    assert!(takes(&outside, &["gs://tf/net", "gs://tf/net/dns"]));
    assert!(takes(&outside, &[]));
    assert!(takes(&[], &["gs://tf/net", "gs://tf/net"]));
}
