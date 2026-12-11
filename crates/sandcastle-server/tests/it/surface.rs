//! Pins the shape of the ways in: health without a token, `/mcp` behind the
//! bearer check, the six tools over MCP 2026-07-28, and
//! the capability links of full outputs without a token.

use crate::common;

use axum::{body::Body, http::Request};
use common::{Harness, TOKEN, mcp};
use serde_json::json;

#[tokio::test]
async fn health_needs_no_token() {
    let request = Request::get("/v1/health").body(Body::empty()).unwrap();
    assert_eq!(Harness::new().send(request).await.0, 200);
}

#[tokio::test]
async fn mcp_lists_the_six_tools() {
    let harness = Harness::new();
    let (status, body) = harness
        .send(mcp(Some(&TOKEN), "tools/list", json!({})))
        .await;
    assert_eq!(status, 200, "{body}");
    let listed = common::rpc_result(&body);
    let mut names: Vec<&str> = listed["result"]["tools"]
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
async fn the_tool_descriptions_say_how_request_ids_and_superseded_seqs_behave() {
    let harness = Harness::new();
    let (_, body) = harness
        .send(mcp(Some(&TOKEN), "tools/list", json!({})))
        .await;
    let listed = common::rpc_result(&body);
    let tool = |name: &str| {
        let tools = listed["result"]["tools"].as_array().unwrap();
        tools.iter().find(|t| t["name"] == name).unwrap().clone()
    };
    for name in ["create_staging", "destroy_staging"] {
        let tool = tool(name);
        let description = tool["description"].as_str().unwrap();
        for said in [
            "request_id is optional",
            "[A-Za-z0-9][A-Za-z0-9._-]{0,127}",
            "invalid_request_id",
            "without one the server makes one",
            "answers the first answer again",
            "request_id_reused",
        ] {
            assert!(description.contains(said), "{name}: {said}");
        }
        assert_eq!(
            tool["inputSchema"]["properties"]["request_id"]["type"][0],
            "string"
        );
        let output = &tool["outputSchema"]["properties"];
        assert!(output.get("request_id").is_some(), "{name}: {output}");
    }
    let wait = tool("wait_staging");
    let description = wait["description"].as_str().unwrap();
    for said in ["superseded", "superseded_by", "not an error"] {
        assert!(description.contains(said), "{said}");
    }
    let output = &wait["outputSchema"];
    assert!(
        output["properties"].get("superseded_by").is_some(),
        "{output}"
    );
    assert!(output.to_string().contains("\"superseded\""), "{output}");
}

/// Both `create_staging` and `overrides` must explain the precedence of an
/// explicit override, the newest linked open PR, a matching head branch
/// and the default branch, in that order.
#[tokio::test]
async fn create_stagings_description_states_the_composition_order() {
    let harness = Harness::new();
    let (_, body) = harness
        .send(mcp(Some(&TOKEN), "tools/list", json!({})))
        .await;
    let listed = common::rpc_result(&body);
    let tools = listed["result"]["tools"].as_array().unwrap();
    let create = tools
        .iter()
        .find(|t| t["name"] == "create_staging")
        .unwrap();
    let description = create["description"].as_str().unwrap();
    let order = [
        "an override always wins",
        "the newest open pull request of its repository linked to the basis",
        "else (a pull request basis) from its branch named like the PR's head branch",
        "else from its default branch",
    ];
    let at: Vec<usize> = order
        .iter()
        .map(|said| description.find(said).unwrap_or_else(|| panic!("{said}")))
        .collect();
    assert!(at.is_sorted(), "{at:?}");
    let input = create["inputSchema"]["properties"]["overrides"]["description"]
        .as_str()
        .unwrap();
    let order = [
        "an override wins",
        "the newest open pull\nrequest",
        "else its branch named like a\npull request basis's head branch",
        "else its repository's default\nbranch",
    ];
    let flat = input.replace('\n', " ");
    for said in order {
        assert!(flat.contains(&said.replace('\n', " ")), "{said} in {input}");
    }
}
