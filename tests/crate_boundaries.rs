//! Lock the workspace's dependency direction.
//!
//! Each test names one edge that must stay closed as the crates are split:
//! pure state and rendering may not depend on the engine that runs a model,
//! and a tool crate may not depend on the provider gateway. Unlike
//! `api_surface.rs`, which pins public items, this pins **edges** — the thing
//! that quietly turns two crates into one when nobody is looking.
//!
//! The metadata is read once per test process (`cargo metadata --no-deps`), so
//! a new crate or a dropped dependency is visible without keeping a list of
//! every crate in this file.

use std::collections::BTreeMap;
use std::process::Command;

use serde_json::Value;

fn metadata() -> Value {
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_string());
    let output = Command::new(cargo)
        .args(["metadata", "--no-deps", "--format-version", "1"])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .expect("cargo metadata runs");
    assert!(
        output.status.success(),
        "cargo metadata failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).expect("cargo metadata is JSON")
}

/// Normal (not dev, not build) dependency names per workspace package.
fn normal_dependencies(meta: &Value) -> BTreeMap<String, Vec<String>> {
    let mut map = BTreeMap::new();
    for package in meta["packages"].as_array().expect("packages") {
        let name = package["name"].as_str().expect("package name").to_string();
        let mut deps = Vec::new();
        for dep in package["dependencies"].as_array().expect("dependencies") {
            let normal = dep["kind"].is_null();
            if normal && dep["optional"].as_bool() != Some(true) {
                deps.push(dep["name"].as_str().expect("dep name").to_string());
            }
        }
        map.insert(name, deps);
    }
    map
}

fn assert_no_edge(graph: &BTreeMap<String, Vec<String>>, from: &str, forbidden: &[&str]) {
    let deps = graph.get(from).unwrap_or_else(|| {
        panic!("{from} is not a workspace package — update this test's crate name")
    });
    let hits: Vec<&str> = forbidden
        .iter()
        .copied()
        .filter(|want| deps.iter().any(|d| d == want))
        .collect();
    assert!(
        hits.is_empty(),
        "{from} must not depend on {hits:?}; the split is going backwards.\n\
         Move the shared type down to `zeroth-model` (or the vocabulary crate the\n\
         dependency direction names) instead of reaching sideways."
    );
}

#[test]
fn the_renderers_do_not_depend_on_the_engine() {
    let graph = normal_dependencies(&metadata());
    assert_no_edge(
        &graph,
        "zeroth-ui",
        &["zeroth-kernel", "zeroth-providers", "zeroth-runtime"],
    );
}

#[test]
fn the_vocabulary_does_not_depend_on_media_or_a_terminal() {
    let graph = normal_dependencies(&metadata());
    assert_no_edge(
        &graph,
        "zeroth-model",
        &[
            "zeroth-media",
            "image",
            "png",
            "ratatui-image",
            "arboard",
            "rustix",
            "ratatui",
        ],
    );
}

#[test]
fn the_media_crate_depends_only_on_the_lower_layers() {
    let graph = normal_dependencies(&metadata());
    assert_no_edge(
        &graph,
        "zeroth-media",
        &[
            "zeroth-kernel",
            "zeroth-app",
            "zeroth-ui",
            "zeroth-providers",
            "zeroth-runtime",
            "zeroth-tools",
            "zeroth-web",
            "zeroth-fs",
        ],
    );
}

#[test]
fn the_context_crate_is_below_the_engine() {
    let graph = normal_dependencies(&metadata());
    assert_no_edge(
        &graph,
        "zeroth-context",
        &[
            "zeroth-kernel",
            "zeroth-app",
            "zeroth-ui",
            "zeroth-providers",
            "zeroth-runtime",
            "zeroth-web",
            "zeroth-fs",
        ],
    );
}

#[test]
fn the_text_primitives_and_the_engine_keep_their_sides() {
    let graph = normal_dependencies(&metadata());
    assert_no_edge(
        &graph,
        "zeroth-text",
        &[
            "zeroth-kernel",
            "zeroth-app",
            "zeroth-ui",
            "zeroth-providers",
            "zeroth-tools",
            "zeroth-runtime",
        ],
    );
    assert_no_edge(&graph, "zeroth-kernel", &["zeroth-app", "zeroth-ui"]);
}

#[test]
fn the_provider_gateway_does_not_depend_on_the_tool_executors() {
    let graph = normal_dependencies(&metadata());
    assert_no_edge(
        &graph,
        "zeroth-providers",
        &[
            "zeroth-tools",
            "zeroth-tools-file",
            "zeroth-tools-web",
            "zeroth-tools-search",
        ],
    );
}

#[test]
fn the_state_machine_does_not_depend_on_the_provider_gateway() {
    let graph = normal_dependencies(&metadata());
    assert_no_edge(&graph, "zeroth-app", &["zeroth-providers"]);
}

#[test]
fn the_state_machine_does_not_depend_on_the_renderer() {
    let graph = normal_dependencies(&metadata());
    assert_no_edge(&graph, "zeroth-app", &["ratatui", "crossterm"]);
}

#[test]
fn the_state_machine_is_media_and_web_free() {
    let graph = normal_dependencies(&metadata());
    assert_no_edge(
        &graph,
        "zeroth-app",
        &["zeroth-media", "zeroth-web", "zeroth-tools-web"],
    );
}

#[test]
fn the_state_machine_is_frontend_and_host_free() {
    let graph = normal_dependencies(&metadata());
    assert_no_edge(
        &graph,
        "zeroth-app",
        &[
            "zeroth-ui",
            "zeroth-runtime",
            "zeroth-host",
            "zeroth-media",
            "zeroth-web",
            "zeroth-providers",
            "ratatui",
            "crossterm",
        ],
    );
}
