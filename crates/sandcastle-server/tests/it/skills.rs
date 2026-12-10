//! The skills extension of the MCP server (PRD §6.3, §15; criterion 12): an
//! MCP client lists and reads both skills through `io.modelcontextprotocol/skills`,
//! and the server's instructions condense the same guidance.

use crate::common::{Harness, TOKEN, mcp, rpc_result};

use serde_json::{Value, json};

const SKILLS: [&str; 2] = ["use-sandcastle", "adopt-sandcastle"];

/// The `result` of an MCP call on the real `/mcp` route.
async fn call(h: &Harness, method: &str, params: Value) -> Value {
    let mut request = mcp(Some(&TOKEN), method, params.clone());
    if method == "resources/read" {
        // the header that names the resource a read opens
        request
            .headers_mut()
            .insert("mcp-name", params["uri"].as_str().unwrap().parse().unwrap());
    }
    let (status, body) = h.send(request).await;
    assert_eq!(status, 200, "{body}");
    let answer = rpc_result(&body);
    assert!(answer.get("error").is_none(), "{answer}");
    answer["result"].clone()
}

fn skill_file(skill: &str) -> String {
    let path = format!(
        "{}/../../skills/{skill}/SKILL.md",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

#[tokio::test]
async fn the_server_declares_the_extension_and_instructs() {
    let h = Harness::new();
    let discovered = call(&h, "server/discover", json!({})).await;
    let extensions = &discovered["capabilities"]["extensions"];
    assert!(
        extensions.get("io.modelcontextprotocol/skills").is_some(),
        "{discovered}"
    );
    assert!(
        discovered["capabilities"]["tools"].is_object(),
        "{discovered}"
    );
    assert!(
        discovered["capabilities"]["resources"].is_object(),
        "{discovered}"
    );

    let instructions = discovered["instructions"].as_str().unwrap();
    for key in [
        "use-sandcastle",
        "adopt-sandcastle",
        "create_staging",
        "wait_staging",
        "awaiting_approval",
        "needs_attention",
        "superseded",
        "fork_pr",
        "bound_elsewhere",
        "destroy_staging",
        "sandcastle validate",
        "approving the first config",
    ] {
        assert!(instructions.contains(key), "{key}: {instructions}");
    }
    assert!(instructions.contains("never approve"), "{instructions}");
}

#[tokio::test]
async fn skills_list_names_exactly_both_skills() {
    let h = Harness::new();
    let listed = call(&h, "skills/list", json!({})).await;
    let mut names: Vec<&str> = listed["skills"]
        .as_array()
        .unwrap()
        .iter()
        .map(|skill| skill["frontmatter"]["name"].as_str().unwrap())
        .collect();
    names.sort_unstable();
    assert_eq!(names, ["adopt-sandcastle", "use-sandcastle"], "{listed}");
}

#[tokio::test]
async fn skills_get_gives_the_frontmatter_and_the_files() {
    let h = Harness::new();
    for name in SKILLS {
        let uri = format!("skill://{name}/SKILL.md");
        let got = call(&h, "skills/get", json!({"uri": uri})).await;
        let skill = &got["skill"];
        assert_eq!(skill["uri"], uri, "{got}");
        assert_eq!(skill["frontmatter"]["name"], name, "{got}");
        assert!(
            skill["frontmatter"]["description"]
                .as_str()
                .is_some_and(|d| d.contains("Sandcastle")),
            "{got}"
        );
        let files = skill["resources"].as_array().unwrap();
        assert!(files.iter().any(|file| file["uri"] == uri), "{got}");
    }
    let (status, body) = h
        .send(mcp(
            Some(&TOKEN),
            "skills/get",
            json!({"uri": "skill://nope/SKILL.md"}),
        ))
        .await;
    assert_eq!(status, 200, "{body}");
    assert!(rpc_result(&body).get("error").is_some(), "{body}");
}

#[tokio::test]
async fn a_skill_file_is_read_as_resource_with_its_exact_text() {
    let h = Harness::new();
    for name in SKILLS {
        let uri = format!("skill://{name}/SKILL.md");
        let read = call(&h, "resources/read", json!({"uri": uri})).await;
        let contents = &read["contents"][0];
        assert_eq!(contents["uri"], uri, "{read}");
        assert_eq!(contents["text"].as_str().unwrap(), skill_file(name));
    }
    let listed = call(&h, "resources/list", json!({})).await;
    for name in SKILLS {
        assert!(
            listed
                .to_string()
                .contains(&format!("skill://{name}/SKILL.md"))
        );
    }
}

/// The skill is read away from the repository (over MCP, in the image), so it links the guides on
/// GitHub, at the tag of the version it came with: raising the version raises the links.
#[tokio::test]
async fn the_adopting_skill_links_the_guides_of_its_version() {
    let h = Harness::new();
    let mut linked = Vec::new();
    for name in SKILLS {
        let uri = format!("skill://{name}/SKILL.md");
        let read = call(&h, "resources/read", json!({"uri": uri})).await;
        let text = read["contents"][0]["text"].as_str().unwrap();
        for link in text.split("https://github.com/umum-ai/sandcastle").skip(1) {
            let link = link.split([')', ' ', '\n']).next().unwrap();
            let at = format!("/blob/v{}/", env!("CARGO_PKG_VERSION"));
            let path = link.strip_prefix(&at);
            let path = path.unwrap_or_else(|| panic!("{name}: {link} is not at {at}"));
            let document = format!("{}/../../{path}", env!("CARGO_MANIFEST_DIR"));
            assert!(std::path::Path::new(&document).is_file(), "{name}: {path}");
            linked.push((name, path.to_owned()));
        }
    }
    assert_eq!(
        linked,
        ["docs/guide/configuration.md", "docs/guide/install.md"]
            .map(|path| ("adopt-sandcastle", path.to_owned()))
    );
}

#[tokio::test]
async fn the_tools_are_the_same_beside_the_skills() {
    let h = Harness::new();
    let listed = call(&h, "tools/list", json!({})).await;
    let mut names: Vec<&str> = listed["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    names.sort_unstable();
    assert_eq!(
        names,
        [
            "create_staging",
            "destroy_staging",
            "get_staging",
            "get_staging_logs",
            "list_stagings",
            "wait_staging"
        ]
    );
}

#[tokio::test]
async fn roots_guidance_is_served() {
    let h = Harness::new();
    let text = |name: &str| {
        let uri = format!("skill://{name}/SKILL.md");
        let h = &h;
        async move {
            let read = call(h, "resources/read", json!({"uri": uri})).await;
            // its lines are wrapped anywhere
            let text = read["contents"][0]["text"].as_str().unwrap();
            text.split_whitespace().collect::<Vec<_>>().join(" ")
        }
    };
    let adopt = text("adopt-sandcastle").await;
    for key in [
        "`roots`",
        "`depends_on`",
        "`include`",
        "a process on the instance's host",
        "`serve`'s environment less Sandcastle's own secrets",
        "must be reachable from",
        "the roots identity",
        "`root_states`",
    ] {
        assert!(adopt.contains(key), "{key}");
    }
    let usage = text("use-sandcastle").await;
    assert!(usage.contains("not operated over MCP"), "{usage}");
}
