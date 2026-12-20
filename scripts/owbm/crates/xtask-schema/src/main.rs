use anyhow::{Context, Result};
use owbm_protocol::events::{PtyControlMessage, ServerEvent};
use schemars::schema_for;
use std::fs;
use std::path::PathBuf;
use utoipa::OpenApi;

fn main() -> Result<()> {
    let out_dir = std::env::args()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("protocol"));
    fs::create_dir_all(&out_dir)
        .with_context(|| format!("创建输出目录 {} 失败", out_dir.display()))?;

    let openapi = owbmd::ApiDoc::openapi().to_pretty_json()?;
    let openapi_path = out_dir.join("openapi.json");
    fs::write(&openapi_path, openapi)?;

    let ws_schema = serde_json::json!({
        "protocol_version": owbm_protocol::PROTOCOL_VERSION,
        "server_event": schema_for!(ServerEvent),
        "pty_control": schema_for!(PtyControlMessage),
    });
    let ws_path = out_dir.join("ws-events.schema.json");
    fs::write(&ws_path, serde_json::to_string_pretty(&ws_schema)?)?;

    println!("已导出 OpenAPI 3.1 -> {}", openapi_path.display());
    println!("已导出 WS Schema   -> {}", ws_path.display());
    Ok(())
}
