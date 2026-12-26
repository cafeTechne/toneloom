//! Spec-compliant Model Context Protocol (MCP) JSON-RPC 2.0 stdio transport.

use std::io::{BufRead, Write};
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use toneloom_core::profiles::{builtin_profiles, resolve_profile};

use crate::tools::{dispatch_tool, tool_definitions};

const SUPPORTED_PROTOCOL_VERSIONS: &[&str] = &["2025-03-26", "2024-11-05"];

const SERVER_INSTRUCTIONS: &str = "\
toneloom is a local pure-Rust audio library unifier, mastering-grade converter, preflight linter, \
and Ableton Live / SF2 / SFZ / MIDI bridge.\n\
Typical agent workflows:\n\
1. Scan scattered drives/folders into a catalog with `scan_library`, inspect totals via `catalog_stats`, \
find transcode/content duplicates with `find_duplicates`, and safely copy-first organize onto a target drive \
via `plan_collation` -> `execute_collation`.\n\
2. Audit and master-convert audio files for DAWs or hardware samplers via `list_profiles`, `audit_audio`, \
and `convert_audio` (pure Rust sinc resampling, TPDF dithering, RIFF chunk hygiene, loop preservation).\n\
3. Curate kits by searching with `search_library` (filter by role/character/note/duration) and building \
ready-to-load Ableton Drum Racks (`.adg`) via `ableton_build_drum_rack`, or extract samples from Ableton \
(`.als`/`.adg`/`.adv`/`.alc`), SoundFont (`.sf2`), and `.sfz` instruments.";

#[derive(Debug, Deserialize)]
struct JsonRpcRequest {
    #[allow(dead_code)]
    jsonrpc: Option<String>,
    id: Option<Value>,
    method: String,
    #[serde(default)]
    params: Value,
}

#[derive(Debug, Serialize)]
struct JsonRpcResponse {
    jsonrpc: &'static str,
    id: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<JsonRpcError>,
}

#[derive(Debug, Serialize)]
struct JsonRpcError {
    code: i32,
    message: String,
}

impl JsonRpcResponse {
    fn ok(id: Value, result: Value) -> Self {
        Self {
            jsonrpc: "2.0",
            id,
            result: Some(result),
            error: None,
        }
    }

    fn err(id: Value, code: i32, message: impl Into<String>) -> Self {
        Self {
            jsonrpc: "2.0",
            id,
            result: None,
            error: Some(JsonRpcError {
                code,
                message: message.into(),
            }),
        }
    }
}

pub struct ServerContext {
    pub default_db: PathBuf,
}

pub fn run_stdio_loop<R: BufRead, W: Write>(
    reader: R,
    mut writer: W,
    ctx: &ServerContext,
) -> std::io::Result<()> {
    for line_res in reader.lines() {
        let line = line_res?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }

        let req: JsonRpcRequest = match serde_json::from_str(trimmed) {
            Ok(r) => r,
            Err(e) => {
                let resp = JsonRpcResponse::err(Value::Null, -32700, format!("Parse error: {e}"));
                write_response(&mut writer, &resp)?;
                continue;
            }
        };

        // Notifications have no `id` and must not receive a response.
        let Some(id) = req.id else {
            continue;
        };

        let resp = handle_request(id, &req.method, req.params, ctx);
        write_response(&mut writer, &resp)?;
    }
    Ok(())
}

fn write_response<W: Write>(writer: &mut W, resp: &JsonRpcResponse) -> std::io::Result<()> {
    let encoded = serde_json::to_string(resp).map_err(std::io::Error::other)?;
    writer.write_all(encoded.as_bytes())?;
    writer.write_all(b"\n")?;
    writer.flush()
}

fn handle_request(
    id: Value,
    method: &str,
    params: Value,
    ctx: &ServerContext,
) -> JsonRpcResponse {
    match method {
        "initialize" => {
            let client_ver = params
                .get("protocolVersion")
                .and_then(Value::as_str)
                .unwrap_or(SUPPORTED_PROTOCOL_VERSIONS[0]);
            let negotiated = if SUPPORTED_PROTOCOL_VERSIONS.contains(&client_ver) {
                client_ver
            } else {
                SUPPORTED_PROTOCOL_VERSIONS[0]
            };
            JsonRpcResponse::ok(
                id,
                json!({
                    "protocolVersion": negotiated,
                    "capabilities": {
                        "tools": { "listChanged": false },
                        "resources": { "subscribe": false, "listChanged": false }
                    },
                    "serverInfo": {
                        "name": "toneloom-mcp",
                        "version": env!("CARGO_PKG_VERSION")
                    },
                    "instructions": SERVER_INSTRUCTIONS
                }),
            )
        }
        "ping" => JsonRpcResponse::ok(id, json!({})),
        "tools/list" => JsonRpcResponse::ok(
            id,
            json!({
                "tools": tool_definitions()
            }),
        ),
        "tools/call" => {
            let Some(name) = params.get("name").and_then(Value::as_str) else {
                return JsonRpcResponse::err(id, -32602, "Missing required parameter 'name'");
            };
            let args = params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));

            match dispatch_tool(name, args, ctx) {
                Ok(payload) => {
                    let text = serde_json::to_string_pretty(&payload)
                        .unwrap_or_else(|_| payload.to_string());
                    JsonRpcResponse::ok(
                        id,
                        json!({
                            "content": [
                                {
                                    "type": "text",
                                    "text": text
                                }
                            ],
                            "isError": false
                        }),
                    )
                }
                Err(e) => JsonRpcResponse::ok(
                    id,
                    json!({
                        "content": [
                            {
                                "type": "text",
                                "text": format!("Error: {e}")
                            }
                        ],
                        "isError": true
                    }),
                ),
            }
        }
        "resources/list" => {
            let mut resources = vec![json!({
                "uri": "toneloom://profiles",
                "name": "All Built-in Target Profiles",
                "description": "JSON summary of every built-in toneloom software & hardware target profile",
                "mimeType": "application/json"
            })];
            for p in builtin_profiles() {
                resources.push(json!({
                    "uri": format!("toneloom://profiles/{}", p.id),
                    "name": p.name,
                    "description": p.description,
                    "mimeType": "application/json"
                }));
            }
            JsonRpcResponse::ok(id, json!({ "resources": resources }))
        }
        "resources/read" => {
            let Some(uri) = params.get("uri").and_then(Value::as_str) else {
                return JsonRpcResponse::err(id, -32602, "Missing required parameter 'uri'");
            };
            if uri == "toneloom://profiles" {
                let text = serde_json::to_string_pretty(&builtin_profiles()).unwrap_or_default();
                return JsonRpcResponse::ok(
                    id,
                    json!({
                        "contents": [{
                            "uri": uri,
                            "mimeType": "application/json",
                            "text": text
                        }]
                    }),
                );
            }
            if let Some(prof_id) = uri.strip_prefix("toneloom://profiles/") {
                match resolve_profile(prof_id) {
                    Ok(prof) => {
                        let text = serde_json::to_string_pretty(&prof).unwrap_or_default();
                        return JsonRpcResponse::ok(
                            id,
                            json!({
                                "contents": [{
                                    "uri": uri,
                                    "mimeType": "application/json",
                                    "text": text
                                }]
                            }),
                        );
                    }
                    Err(e) => return JsonRpcResponse::err(id, -32602, e.to_string()),
                }
            }
            JsonRpcResponse::err(id, -32602, format!("Unknown resource URI: {uri}"))
        }
        other => JsonRpcResponse::err(id, -32601, format!("Method not found: {other}")),
    }
}
