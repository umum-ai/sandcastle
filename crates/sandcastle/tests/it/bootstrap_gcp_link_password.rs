//! Check the optional link password by evaluating bootstrap expressions
//! offline.
//!
//! It defaults to off. Reject empty values. Only a configured password creates
//! a secret, readable by the service identity and mounted at the image's
//! expected path.
//!
//! See `docs/concepts/security.md`.

use hcl::{
    Block, Body, Expression, Value,
    eval::{Context, Evaluate, FuncArgs, FuncDef, ParamType},
};
use sandcastle_local::secrets::LINK_PASSWORD;

use super::bootstrap_gcp::{attr, blocks, grants, local, nested, object, resource, value};

/// The variable's name in the module.
const VARIABLE: &str = "link_password";
const PASSWORD: &str = "s3cret pass:word";

/// The functions the module calls here: `nonsensitive` gives its argument, `trimspace` what `OpenTofu`
/// documents, `base64encode` a mark of what it encoded.
fn functions(context: &mut Context) {
    fn text(args: &FuncArgs) -> &str {
        args[0].as_str().unwrap()
    }
    let mut declare = |name, param, f| {
        context.declare_func(name, FuncDef::builder().param(param).build(f));
    };
    declare("nonsensitive", ParamType::Any, |args| Ok(args[0].clone()));
    declare("trimspace", ParamType::String, |args| {
        Ok(text(&args).trim().into())
    });
    declare("base64encode", ParamType::String, |args| {
        Ok(format!("base64 of {}", text(&args)).into())
    });
}

/// `expression` where the variable is `password`, with `locals` given.
fn given(expression: &Expression, password: Option<&str>, locals: &[(&str, Value)]) -> Value {
    let mut context = Context::new();
    functions(&mut context);
    context.declare_var("var", hcl::value!({ (VARIABLE) = (password) }));
    let locals: hcl::Map<String, Value> = (locals.iter())
        .map(|(name, value)| ((*name).to_owned(), value.clone()))
        .collect();
    context.declare_var("local", Value::Object(locals));
    expression
        .evaluate(&context)
        .unwrap_or_else(|e| panic!("{expression}: {e}"))
}

/// `local.secret_files` where the variable is `password`: the secrets the module makes and mounts,
/// each with its file.
fn secret_files(blocks: &[Block], password: Option<&str>) -> hcl::Map<String, Value> {
    let has = given(&local(blocks, "has_link_password"), password, &[]);
    let own = given(&local(blocks, "own_files"), password, &[]);
    let locals = [("has_link_password", has), ("own_files", own)];
    match given(&local(blocks, "secret_files"), password, &locals) {
        Value::Object(files) => files,
        other => panic!("{other}"),
    }
}

fn variable(blocks: &[Block]) -> &Body {
    let found = blocks
        .iter()
        .find(|b| b.identifier.as_str() == "variable" && b.labels[0].as_str() == VARIABLE);
    &found.expect("the variable").body
}

#[test]
fn the_link_password_is_off_by_default_sensitive_and_refused_when_empty() {
    let blocks = blocks();
    let variable = variable(&blocks);
    assert_eq!(attr(variable, "type"), "string");
    assert_eq!(attr(variable, "default"), "null");
    assert_eq!(attr(variable, "sensitive"), "true");
    let validation = nested(variable, &["validation"]);
    let condition = validation.attributes().find(|a| a.key() == "condition");
    let condition = condition.unwrap().expr();
    for (password, taken) in [
        (None, true),
        (Some(PASSWORD), true),
        (Some(""), false),
        // serve reads a secret without its final newline
        (Some("\n"), false),
    ] {
        assert_eq!(
            given(condition, password, &[]),
            Value::Bool(taken),
            "{password:?}"
        );
    }
}

/// The secret, its version, its grant and its mount exist when the password is set and only then;
/// what decides it is the one comparison tofu is told shows nothing.
#[test]
fn the_link_passwords_secret_exists_only_when_it_is_set_and_takes_its_value() {
    let blocks = blocks();
    let unset = secret_files(&blocks, None);
    let mut set = secret_files(&blocks, Some(PASSWORD));
    assert!(!unset.contains_key(LINK_PASSWORD), "{unset:?}");
    assert_eq!(set.swap_remove(LINK_PASSWORD), Some(LINK_PASSWORD.into()));
    assert_eq!(set, unset, "the other secrets are the same");

    assert_eq!(
        local(&blocks, "has_link_password").to_string(),
        "nonsensitive(var.link_password != null)"
    );
    let decides = local(&blocks, "secret_files").to_string();
    assert!(!decides.contains("var."), "{decides}");
    assert!(
        !local(&blocks, "own_files").to_string().contains("var."),
        "the files' names"
    );
    for kind in [
        "google_secret_manager_secret",
        "google_secret_manager_secret_version",
    ] {
        let for_each = attr(resource(&blocks, kind, "secret"), "for_each");
        assert_eq!(for_each, "local.secret_files", "{kind}");
    }

    let version = resource(&blocks, "google_secret_manager_secret_version", "secret");
    assert_eq!(attr(version, "secret_data"), "local.secret_data[each.key]");
    assert_eq!(attr(version, "is_secret_data_base64"), "true");
    let data = local(&blocks, "secret_data");
    let data = value(object(&data), LINK_PASSWORD);
    assert_eq!(
        given(data, Some(PASSWORD), &[]),
        Value::from(format!("base64 of {PASSWORD}"))
    );
    assert_eq!(given(data, None, &[]), Value::Null);
}

/// Of the module's identities only the service's is granted every secret it makes; each other grant
/// names one secret, none the password's.
#[test]
fn only_the_service_identity_is_granted_the_link_password() {
    let blocks = blocks();
    let mut all = Vec::new();
    for (identity, kind, body) in grants(&blocks) {
        if !kind.starts_with("google_secret_manager_") {
            continue;
        }
        let secret = attr(body, "secret_id");
        assert!(!secret.contains("link"), "{identity}: {secret}");
        if secret == "each.value.id" {
            let for_each = attr(body, "for_each");
            assert_eq!(for_each, "google_secret_manager_secret.secret");
            all.push(identity);
        } else {
            // the adopter's, which none of the instance's own can be, the settings and the token's
            let named = [
                "each.value",
                "each.value.token_secret",
                "google_secret_manager_secret.secret[\"settings\"].id",
                "google_secret_manager_secret.build_token.id",
            ];
            assert!(named.contains(&secret.as_str()), "{identity}: {secret}");
        }
    }
    assert_eq!(all, ["service"]);
}

/// The value is read in two places, whether it is set and the secret's data; that data goes to the
/// secrets' versions alone, so into no setting, output or environment variable.
#[test]
fn the_link_passwords_value_goes_to_its_secret_alone() {
    let blocks = blocks();
    let mut reads = Vec::new();
    let mut note = |place: String, text: &str| {
        for name in ["var.link_password", "local.secret_data"] {
            if text.contains(name) {
                reads.push(format!("{place}: {name}"));
            }
        }
    };
    for block in &blocks {
        if block.identifier.as_str() == "locals" {
            for local in block.body.attributes() {
                note(local.key().to_owned(), &local.expr().to_string());
            }
        } else {
            let labels: Vec<&str> = block.labels.iter().map(hcl::BlockLabel::as_str).collect();
            let text = hcl::format::to_string(&block.body).unwrap();
            note(labels.join("."), &text);
        }
    }
    reads.sort_unstable();
    assert_eq!(
        reads,
        [
            "google_secret_manager_secret_version.secret: local.secret_data",
            "has_link_password: var.link_password",
            "link_password: var.link_password",
            "secret_data: var.link_password",
        ]
    );
}

/// A dynamic block of `body` over `local.secret_files`: its content for the secret `key`.
fn content<'a>(body: &'a Body, name: &str) -> &'a Body {
    let dynamic = body
        .blocks()
        .find(|b| b.identifier() == "dynamic" && b.labels()[0].as_str() == name);
    let dynamic = &dynamic.unwrap_or_else(|| panic!("no dynamic {name}")).body;
    assert_eq!(attr(dynamic, "for_each"), "local.secret_files", "{name}");
    nested(dynamic, &["content"])
}

/// `serve`'s mount of a secret is the file the released image's secret area links to: the volume of
/// that secret and its version, readable by its owner alone, under the settings' `secrets`.
#[test]
fn serve_mounts_the_link_password_where_the_image_looks_for_it() {
    let blocks = blocks();
    let (area, links) = super::release::secret_links();
    let gcp = local(&blocks, "gcp");
    assert_eq!(
        value(object(&gcp), "secrets").to_string(),
        format!("\"{area}\"")
    );

    let serve = resource(&blocks, "google_cloud_run_v2_service", "serve");
    let template = nested(serve, &["template"]);
    let mount = content(nested(template, &["containers"]), "volume_mounts");
    let volume = content(template, "volumes");
    assert_eq!(attr(mount, "name"), "volume_mounts.key");
    assert_eq!(attr(volume, "name"), "volumes.key");
    let secret = nested(volume, &["secret"]);
    assert_eq!(
        attr(secret, "secret"),
        "google_secret_manager_secret.secret[volumes.key].secret_id"
    );
    assert_eq!(attr(secret, "default_mode"), "256"); // 0400
    let items = nested(secret, &["items"]);
    assert_eq!(
        attr(items, "version"),
        "google_secret_manager_secret_version.secret[volumes.key].version"
    );

    // where each secret of an instance with a password is mounted, as Cloud Run mounts it
    let files = secret_files(&blocks, Some(PASSWORD));
    for (name, target) in &links {
        let file = files.get(name).unwrap_or_else(|| panic!("no {name}"));
        let mut context = Context::new();
        let one = hcl::value!({ key = (name.as_str()), value = (file.clone()) });
        context.declare_var("volume_mounts", one.clone());
        context.declare_var("volumes", one);
        let at = |body: &Body, key: &str| {
            let expr = body.attributes().find(|a| a.key() == key).unwrap().expr();
            let path = expr.evaluate(&context).unwrap();
            path.as_str().unwrap().to_owned()
        };
        let mounted = format!("{}/{}", at(mount, "mount_path"), at(items, "path"));
        assert_eq!(mounted, *target, "{name}");
    }
    assert!(links.contains_key(LINK_PASSWORD), "{links:?}");
}
