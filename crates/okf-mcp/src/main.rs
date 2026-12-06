//! Minimal Model Context Protocol (MCP) server exposing okf-rs bundle
//! queries (search, call graph, API surface) to AI agents.
//!
//! Speaks JSON-RPC 2.0 over stdio, one message per line (MCP's stdio
//! transport): requests are read from stdin, responses written to stdout.
//! Notifications (messages with no `id`) never get a response, even on
//! error, per the JSON-RPC spec. All non-protocol output (parse errors,
//! diagnostics) goes to stderr — stdout is reserved for protocol messages
//! only, since a stray `println!` would corrupt the stream for whatever
//! is reading it.
//!
//! The server is bound to a single project at startup (its first non-flag
//! argument, or the current directory), the same way `okf-rs search`/
//! `validate`/`graph` resolve a bundle: an explicit bundle path wins,
//! otherwise `okf.toml`'s `output` under the project root, otherwise
//! `knowledge`. Concept-consuming tool calls go through a per-process
//! [`cache::BundleCache`] rather than re-parsing the bundle from scratch
//! every time — see that module's docs for the freshness guarantee this
//! still makes: a `generate` run between two calls is always picked up,
//! without needing a restart, the same as before the cache existed.
//! `search_ranked` reuses the same cache's full-text index; `search` builds
//! its own exact index straight from the bundle path and isn't cached.
//!
//! `--benchmark` skips the stdio JSON-RPC loop entirely and instead
//! prints a one-shot local session-level cost report to stdout, then
//! exits — see [`benchmark`] for what it measures and why.
//!
//! `--benchmark-tool-selection` is the same kind of one-shot side door,
//! for Phase E's live-endpoint tool-selection benchmark instead — see
//! [`tool_selection_live`] for what it measures, how it's configured
//! (`OKF_BENCHMARK_MODEL_BASE_URL`/`OKF_BENCHMARK_MODEL`/
//! `OKF_BENCHMARK_MODEL_API_KEY`), and why it's a real model call rather
//! than the offline-only harness [`tool_selection_benchmark`] shipped
//! first.

mod benchmark;
mod cache;
mod tool_selection_benchmark;
mod tool_selection_live;
mod tools;

use anyhow::Result;
use serde_json::{json, Value};
use std::io::{self, BufRead, Write};
use std::path::PathBuf;

const PROTOCOL_VERSION: &str = "2024-11-05";

/// Up to how many sampled concepts `--benchmark` reports on — enough to
/// average over more than one data point without making a diagnostic
/// command slow on a large bundle (each sample re-walks the whole project
/// source tree once, per concept, to compute its naive grep-and-read
/// cost).
const BENCHMARK_SAMPLE_SIZE: usize = 5;

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let benchmark_mode = args.iter().any(|a| a == "--benchmark");
    let benchmark_tool_selection_mode = args.iter().any(|a| a == "--benchmark-tool-selection");
    let project_root = args
        .into_iter()
        .find(|a| a != "--benchmark" && a != "--benchmark-tool-selection")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    let project_root = project_root
        .canonicalize()
        .unwrap_or_else(|_| project_root.clone());

    if benchmark_mode {
        let report = benchmark::run(&project_root, BENCHMARK_SAMPLE_SIZE)?;
        print!("{}", report.render());
        return Ok(());
    }

    if benchmark_tool_selection_mode {
        // Runs against a fixed fixture bundle with known-correct answers
        // (see `tool_selection_live::run`), not `project_root` — this
        // benchmark measures tool-selection accuracy against ground
        // truth, which only the shared fixture has; `project_root` is
        // unused here but still accepted/parsed for a consistent CLI
        // shape with `--benchmark`.
        let config = tool_selection_live::LiveConfig::from_env()?;
        let report = tool_selection_live::run(&config)?;
        print!("{}", report.render());
        return Ok(());
    }

    // Loaded once: `okf.toml` names the bundle and holds `plan-change`'s
    // `[plan_change]` thresholds, so both come from the same read (and a
    // malformed file warns once, not once per use).
    let config = okf_core::config::load(&project_root);
    let bundle = project_root.join(&config.output);
    let plan_change = okf_query::PlanChangeOptions {
        large_blast_radius: config.plan_change.large_blast_radius,
        boundary_terms: config.plan_change.boundary_terms,
    };
    let cache = cache::BundleCache::new();

    let stdin = io::stdin();
    let mut stdout = io::stdout();

    for line in stdin.lock().lines() {
        let line = match line {
            Ok(line) => line,
            Err(e) => {
                eprintln!("okf-mcp: failed to read request line: {e}");
                continue;
            }
        };
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let request: Value = match serde_json::from_str(line) {
            Ok(v) => v,
            Err(e) => {
                eprintln!("okf-mcp: failed to parse request: {e}");
                continue;
            }
        };
        if let Some(response) = handle_message(&request, &bundle, &cache, &plan_change) {
            writeln!(stdout, "{}", serde_json::to_string(&response)?)?;
            stdout.flush()?;
        }
    }
    Ok(())
}

/// Dispatches one JSON-RPC message, returning the response to write (or
/// `None` for notifications, which never get one). `cache` amortizes
/// bundle parsing across calls within this one server process — see the
/// `cache` module for the freshness guarantee it makes. `plan_change` is
/// the project's `[plan_change]` config, read once at startup.
fn handle_message(
    request: &Value,
    bundle: &std::path::Path,
    cache: &cache::BundleCache,
    plan_change: &okf_query::PlanChangeOptions,
) -> Option<Value> {
    let method = request.get("method")?.as_str()?;
    let id = request.get("id").cloned();

    let result = match method {
        "initialize" => Ok(json!({
            "protocolVersion": PROTOCOL_VERSION,
            "capabilities": { "tools": {} },
            "serverInfo": { "name": "okf-mcp", "version": env!("CARGO_PKG_VERSION") },
        })),
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({ "tools": tools::list() })),
        "tools/call" => {
            let params = request.get("params").cloned().unwrap_or(Value::Null);
            let name = params.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let arguments = params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            match tools::call_with(name, &arguments, bundle, cache, plan_change) {
                Ok(text) => {
                    // A second item, so a JSON result stays parseable.
                    let mut content = vec![json!({ "type": "text", "text": text })];
                    if let Some(warning) = cache.version_warning(bundle) {
                        content
                            .push(json!({ "type": "text", "text": format!("warning: {warning}") }));
                    }
                    Ok(json!({ "content": content, "isError": false }))
                }
                Err(e) => Ok(json!({
                    "content": [{ "type": "text", "text": e.to_string() }],
                    "isError": true,
                })),
            }
        }
        // Notifications this server doesn't need to act on.
        "notifications/initialized"
        | "notifications/cancelled"
        | "notifications/roots/list_changed" => {
            return None;
        }
        other => Err(format!("method not found: {other}")),
    };

    // A notification (no `id`) never gets a response, even on error.
    let id = id?;
    Some(match result {
        Ok(value) => json!({ "jsonrpc": "2.0", "id": id, "result": value }),
        Err(message) => json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": -32601, "message": message },
        }),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn write(dir: &std::path::Path, relative: &str, content: &str) {
        let path = dir.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    #[test]
    fn initialize_reports_capabilities() {
        let response = handle_message(
            &json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {} }),
            std::path::Path::new("knowledge"),
            &cache::BundleCache::new(),
            &okf_query::PlanChangeOptions::default(),
        )
        .unwrap();
        assert_eq!(response["result"]["protocolVersion"], PROTOCOL_VERSION);
        assert!(response["result"]["capabilities"]["tools"].is_object());
    }

    #[test]
    fn notifications_get_no_response() {
        let response = handle_message(
            &json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
            std::path::Path::new("knowledge"),
            &cache::BundleCache::new(),
            &okf_query::PlanChangeOptions::default(),
        );
        assert!(response.is_none());
    }

    #[test]
    fn unknown_method_on_a_request_errors_but_unknown_notification_is_silent() {
        let response = handle_message(
            &json!({ "jsonrpc": "2.0", "id": 1, "method": "bogus" }),
            std::path::Path::new("knowledge"),
            &cache::BundleCache::new(),
            &okf_query::PlanChangeOptions::default(),
        )
        .unwrap();
        assert_eq!(response["error"]["code"], -32601);

        let response = handle_message(
            &json!({ "jsonrpc": "2.0", "method": "notifications/bogus" }),
            std::path::Path::new("knowledge"),
            &cache::BundleCache::new(),
            &okf_query::PlanChangeOptions::default(),
        );
        assert!(response.is_none());
    }

    #[test]
    fn tools_list_includes_search_and_graph_tools() {
        let response = handle_message(
            &json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }),
            std::path::Path::new("knowledge"),
            &cache::BundleCache::new(),
            &okf_query::PlanChangeOptions::default(),
        )
        .unwrap();
        let names: Vec<&str> = response["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        assert!(names.contains(&"search"));
        assert!(names.contains(&"explore"));
        assert!(names.contains(&"coverage"));
        assert!(names.contains(&"graph"));
        assert!(names.contains(&"search_semantic"));
        // The consolidated `graph` tool replaces what used to be one
        // MCP tool per relation (graph_callers, graph_api, ...) -- assert
        // those names are gone, not just that `graph` is present, so a
        // regression that reintroduces the old sprawl is caught here.
        assert!(!names.contains(&"graph_callers"));
        assert!(!names.contains(&"graph_api"));
    }

    #[test]
    fn graph_tool_schema_lists_every_relation_and_requires_relation_only() {
        let response = handle_message(
            &json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }),
            std::path::Path::new("knowledge"),
            &cache::BundleCache::new(),
            &okf_query::PlanChangeOptions::default(),
        )
        .unwrap();
        let graph_tool = response["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["name"] == "graph")
            .unwrap();
        let relations: Vec<&str> = graph_tool["inputSchema"]["properties"]["relation"]["enum"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        for expected in [
            "callers",
            "callees",
            "path",
            "explain",
            "api",
            "cycles",
            "modules",
            "isolated",
            "stats",
            "layers",
            "domains",
            "communities",
            "patterns",
            "features",
            "plan-change",
            "file",
        ] {
            assert!(
                relations.contains(&expected),
                "missing relation `{expected}`"
            );
        }
        assert_eq!(graph_tool["inputSchema"]["required"], json!(["relation"]));
    }

    #[test]
    fn tools_call_runs_search_against_the_bundle() {
        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            "functions/verify_token.md",
            "---\ntype: Rust Function\ntitle: verify_token\nx-okf-rs-source: src/main.rs#L1\n---\n\nbody\n",
        );

        let response = handle_message(
            &json!({
                "jsonrpc": "2.0",
                "id": 7,
                "method": "tools/call",
                "params": { "name": "search", "arguments": { "query": "verify_token" } },
            }),
            dir.path(),
            &cache::BundleCache::new(),
            &okf_query::PlanChangeOptions::default(),
        )
        .unwrap();

        assert_eq!(response["id"], 7);
        assert_eq!(response["result"]["isError"], false);
        let text = response["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("verify_token"));
    }

    #[test]
    fn tools_call_reports_missing_bundle_as_a_tool_error_not_a_protocol_error() {
        let response = handle_message(
            &json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": { "name": "graph", "arguments": { "relation": "api" } },
            }),
            std::path::Path::new("/nonexistent/knowledge-bundle"),
            &cache::BundleCache::new(),
            &okf_query::PlanChangeOptions::default(),
        )
        .unwrap();

        assert!(response.get("error").is_none());
        assert_eq!(response["result"]["isError"], true);
        let text = response["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("okf-rs generate"));
    }

    fn call_search(bundle: &std::path::Path) -> serde_json::Value {
        handle_message(
            &json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": { "name": "search", "arguments": { "query": "verify_token" } },
            }),
            bundle,
            &cache::BundleCache::new(),
            &okf_query::PlanChangeOptions::default(),
        )
        .unwrap()
    }

    /// §6.5: an OKF 0.2 bundle is a tool error with the CLI's text.
    #[test]
    fn tools_call_refuses_an_okf_0_2_bundle_with_the_upgrade_message() {
        let bundle = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/upgrade-0.8/v08-plain");
        let response = call_search(&bundle);
        assert!(response.get("error").is_none());
        assert_eq!(response["result"]["isError"], true);
        let text = response["result"]["content"][0]["text"].as_str().unwrap();
        assert!(
            text.contains("is an OKF 0.2 bundle. This version of okf-rs reads OKF 0.3 only.\nIf okf-rs made this bundle, run `okf-rs generate`"),
            "{text}"
        );
    }

    /// §6.5: a newer declared version is read, and the warning comes with
    /// the results, as a second content item so the first stays parseable.
    #[test]
    fn tools_call_returns_the_newer_version_warning_with_its_results() {
        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            "index.md",
            "---\nokf_version: \"0.4\"\n---\n\n# Index\n",
        );
        write(
            dir.path(),
            "functions/verify_token.md",
            "---\ntype: Rust Function\ntitle: verify_token\nx-okf-rs-source: src/main.rs#L1\n---\n\nbody\n",
        );
        let response = call_search(dir.path());
        assert_eq!(response["result"]["isError"], false);
        let content = response["result"]["content"].as_array().unwrap();
        assert_eq!(content.len(), 2, "{content:?}");
        assert!(content[0]["text"]
            .as_str()
            .unwrap()
            .contains("verify_token"));
        let warning = content[1]["text"].as_str().unwrap();
        assert!(
            warning.starts_with("warning: ")
                && warning
                    .contains("is an OKF 0.4 bundle. This version of okf-rs reads it as OKF 0.3,"),
            "{warning}"
        );
    }
}
