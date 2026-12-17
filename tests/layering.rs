//! The architectural guard this crate exists to make enforceable.
//!
//! `llmserde-providers` is the format and conversion layer, and its shipped
//! library must stay free of HTTP. Before this crate existed that boundary was
//! asserted from inside a consumer's runtime, which meant the rule lived in a
//! consumer rather than next to the transport it is about. It lives here now:
//! this crate *is* the place networking is allowed, so it is the right place to
//! assert that networking is nowhere else.

use std::path::Path;

/// Transport crates that have no business in a conversion layer.
const TRANSPORT_CRATES: &[&str] = &[
    "reqwest",
    "hyper",
    "isahc",
    "ureq",
    "surf",
    "curl",
    "awc",
    "tokio-tungstenite",
];

/// Inspect actual normal/build edges in source and Cargo-normalized manifests.
/// Development-only HTTP clients are permitted, including target-specific ones.
fn runtime_dependencies(manifest: &str) -> std::collections::BTreeSet<String> {
    fn collect(table: &toml::Value, names: &mut std::collections::BTreeSet<String>) {
        for kind in ["dependencies", "build-dependencies"] {
            if let Some(dependencies) = table.get(kind).and_then(toml::Value::as_table) {
                for (alias, detail) in dependencies {
                    names.insert(
                        detail
                            .get("package")
                            .and_then(toml::Value::as_str)
                            .unwrap_or(alias)
                            .to_owned(),
                    );
                }
            }
        }
    }
    let manifest: toml::Value = toml::from_str(manifest).expect("valid Cargo manifest");
    let mut names = std::collections::BTreeSet::new();
    collect(&manifest, &mut names);
    if let Some(targets) = manifest.get("target").and_then(toml::Value::as_table) {
        for target in targets.values() {
            collect(target, &mut names);
        }
    }
    names
}

#[test]
fn the_conversion_layer_takes_no_transport_dependency() {
    let path = Path::new("../llmserde-providers/Cargo.toml");
    if !path.exists() {
        // The family is one crate per repository, cloned as siblings. A
        // checkout without the sibling can still run every other test.
        eprintln!("skipping: {} is not checked out", path.display());
        return;
    }
    let manifest = std::fs::read_to_string(path).expect("read the sibling manifest");
    let dependencies = runtime_dependencies(&manifest);

    for crate_name in TRANSPORT_CRATES {
        assert!(
            !dependencies.contains(*crate_name),
            "`{crate_name}` has appeared in llmserde-providers normal/build dependencies; \
             HTTP, auth and retry belong in llmserde-client, not in the layer \
             that converts bodies"
        );
    }
}

#[test]
fn this_crate_does_not_depend_on_an_orchestration_layer() {
    // The line the crate's own README draws, made checkable. Anything that
    // composes model calls into application behaviour sits above transport, and
    // a dependency in this direction would invert the layering silently.
    let manifest = std::fs::read_to_string("Cargo.toml").expect("read our own manifest");
    let dependencies = runtime_dependencies(&manifest);

    for crate_name in ["hermesforge-runtime", "hermesforge-graph", "arian-graph"] {
        assert!(
            !dependencies.contains(crate_name),
            "`{crate_name}` is an orchestration layer; llmserde-client executes \
             one model interaction and must stay usable without one"
        );
    }
}

#[test]
fn forbidden_edges_are_detected_in_source_normalized_and_target_tables() {
    for manifest in [
        "[dependencies]\nreqwest = \"0.12\"",
        "[dependencies.reqwest]\nversion = \"0.12\"",
        "[target.'cfg(unix)'.dependencies.http_alias]\npackage = \"reqwest\"\nversion = \"0.12\"",
        "[target.'cfg(unix)'.build-dependencies]\nreqwest = \"0.12\"",
        "[build-dependencies.reqwest]\nversion = \"0.12\"",
    ] {
        let dependencies = runtime_dependencies(manifest);
        assert!(
            TRANSPORT_CRATES
                .iter()
                .any(|name| dependencies.contains(*name)),
            "forbidden edge escaped the same guard used for actual manifests"
        );
    }
    let allowed = runtime_dependencies(
        "[dependencies.serde]\nversion = \"1\"\n[dev-dependencies.reqwest]\nversion = \"0.12\"\n[target.'cfg(unix)'.dev-dependencies.reqwest]\nversion = \"0.12\"");
    assert!(allowed.contains("serde"));
    assert!(!allowed.contains("reqwest"));
}

/// Every dependency edge, including development-only ones, in top-level and
/// `[target.*]` tables. Used where even a dev edge is forbidden.
fn every_dependency_edge(manifest: &str) -> std::collections::BTreeSet<String> {
    fn collect_dev(table: &toml::Value, names: &mut std::collections::BTreeSet<String>) {
        if let Some(dev) = table
            .get("dev-dependencies")
            .and_then(toml::Value::as_table)
        {
            for (alias, detail) in dev {
                names.insert(
                    detail
                        .get("package")
                        .and_then(toml::Value::as_str)
                        .unwrap_or(alias)
                        .to_owned(),
                );
            }
        }
    }
    let mut names = runtime_dependencies(manifest);
    let parsed: toml::Value = toml::from_str(manifest).expect("valid Cargo manifest");
    collect_dev(&parsed, &mut names);
    if let Some(targets) = parsed.get("target").and_then(toml::Value::as_table) {
        for target in targets.values() {
            collect_dev(target, &mut names);
        }
    }
    names
}

#[test]
fn every_edge_guard_sees_target_specific_dev_dependencies() {
    for manifest in [
        "[dev-dependencies]\nrmcp = \"3\"",
        "[target.'cfg(unix)'.dev-dependencies]\nrmcp = \"3\"",
        "[target.'cfg(unix)'.dev-dependencies.alias]\npackage = \"rmcp\"\nversion = \"3\"",
        "[target.'cfg(unix)'.dependencies]\nrmcp = \"3\"",
    ] {
        assert!(
            every_dependency_edge(manifest).contains("rmcp"),
            "edge escaped the recipe guard: {manifest}"
        );
    }
    assert!(every_dependency_edge("[dependencies]\nserde = \"1\"").contains("serde"));
}

#[test]
fn the_mcp_host_recipe_stays_out_of_this_crate_s_graph() {
    // `recipes/mcp-host` exists to show llmserde at an MCP boundary, and it
    // pays for that with the MCP SDK, an async runtime and a runtime JSON
    // Schema validator. A recipe is allowed those; a library that other people
    // depend on is not. The recipe is therefore a standalone package, excluded
    // from this workspace, and nothing in the library graph may name it.
    let manifest = std::fs::read_to_string("Cargo.toml").expect("read our own manifest");

    // Cargo removes workspace configuration when normalizing an archive's
    // manifest. Check source workspace policy in its preserved original, while
    // keeping dependency checks below on the actual normalized manifest.
    let original = Path::new("Cargo.toml.orig");
    let source_manifest = if original.exists() {
        std::fs::read_to_string(original).expect("read packaged source manifest")
    } else {
        manifest.clone()
    };
    assert!(
        excludes_mcp_recipe(&source_manifest),
        "recipes/mcp-host must stay in the source workspace `exclude` list; \
         the published manifest is normalized by Cargo"
    );

    // Not a normal, build or dev edge either, under any alias, including
    // target-specific tables.
    let every_edge = every_dependency_edge(&manifest);
    for crate_name in ["llmserde-mcp-host-recipe", "rmcp"] {
        assert!(
            !every_edge.contains(crate_name),
            "`{crate_name}` has appeared in llmserde-client's dependencies; the MCP \
             recipe is a standalone package and must not enter any library graph"
        );
    }

    // And the recipe really is the standalone package the guard assumes.
    let recipe = Path::new("recipes/mcp-host/Cargo.toml");
    if recipe.exists() {
        let recipe: toml::Value =
            toml::from_str(&std::fs::read_to_string(recipe).expect("read the recipe manifest"))
                .expect("valid recipe manifest");
        assert_eq!(
            recipe["package"]["publish"].as_bool(),
            Some(false),
            "the recipe is never published"
        );
    }
}

fn excludes_mcp_recipe(manifest: &str) -> bool {
    let parsed: toml::Value = toml::from_str(manifest).expect("valid source Cargo manifest");
    parsed
        .get("workspace")
        .and_then(|workspace| workspace.get("exclude"))
        .and_then(toml::Value::as_array)
        .map(|entries| {
            entries
                .iter()
                .filter_map(toml::Value::as_str)
                .any(|entry| entry == "recipes/mcp-host")
        })
        .unwrap_or(false)
}

#[test]
fn source_workspace_exclusion_is_required_even_when_cargo_normalizes_it_away() {
    assert!(excludes_mcp_recipe(
        "[workspace]\nexclude = [\"recipes/mcp-host\"]"
    ));
    for missing in [
        "[package]\nname = \"normalized\"",
        "[workspace]",
        "[workspace]\nexclude = []",
        "[workspace]\nexclude = [\"recipes/other\"]",
    ] {
        assert!(!excludes_mcp_recipe(missing));
    }
}
