use rmcp::{
    ErrorData, ServerHandler, ServiceExt,
    handler::server::{router::tool::ToolRouter, wrapper::Parameters},
    schemars, tool, tool_handler, tool_router,
};
use serde::Deserialize;
use serde_json::json;
use std::{io, process::ExitCode};

#[derive(Debug, Clone)]
struct Monitor {
    path: String,
    reporter: Option<String>,
    tools: ToolRouter<Self>,
    writer: std::sync::Arc<tokio::sync::Mutex<()>>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Report {
    /// Stable identity reused when retrying.
    id: String,
    /// Positive per-reporter sequence, starting at one.
    position: i64,
    /// Untrusted worker note for owner triage.
    text: String,
}

#[tool_router]
impl Monitor {
    /// Read the latest monitor snapshot, pending message count and due work. No transcript content.
    #[tool(annotations(read_only_hint = true))]
    async fn coord_status(&self) -> Result<String, ErrorData> {
        let reply = coord_intake::status(&self.path).await;
        if reply.succeeded() {
            Ok(reply.json().to_owned())
        } else {
            Err(ErrorData::internal_error("status unavailable", None))
        }
    }

    /// Submit a worker note for triage. This never changes approval, work or fulfillment.
    #[tool(annotations(destructive_hint = false, idempotent_hint = true))]
    async fn coord_report(
        &self,
        Parameters(report): Parameters<Report>,
    ) -> Result<String, ErrorData> {
        let source = self
            .reporter
            .as_ref()
            .ok_or_else(|| ErrorData::invalid_params("read only", None))?;
        if report.text.len() > 65536 || report.id.len() > 128 {
            return Err(ErrorData::invalid_params("report too large", None));
        }
        let input = json!({"source":format!("worker/{source}"),"id":report.id,"position":report.position,"text":report.text});
        let _guard = self.writer.lock().await;
        let reply = coord_intake::capture(&self.path, &input.to_string()).await;
        if !reply.succeeded() {
            return Err(ErrorData::invalid_params(
                "capture refused; check identity, position and text",
                None,
            ));
        }
        let result: serde_json::Value = serde_json::from_str(reply.json())
            .map_err(|_| ErrorData::internal_error("invalid capture response", None))?;
        Ok(json!({"receipt":result["receipt"],"acknowledged_position":result["acknowledged_position"]}).to_string())
    }
}

#[tool_handler(router=self.tools)]
impl ServerHandler for Monitor {}

pub(super) async fn serve(path: &str, reporter: Option<&str>) -> io::Result<ExitCode> {
    let mut tools = Monitor::tool_router();
    if let Some(id) = reporter {
        if id.is_empty()
            || id.len() > 80
            || !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
        {
            return Err(io::Error::other("invalid reporter ID"));
        }
    } else {
        tools.remove_route("coord_report");
    }
    let server = Monitor {
        path: path.to_owned(),
        reporter: reporter.map(str::to_owned),
        tools,
        writer: std::sync::Arc::default(),
    };
    let handle = server
        .serve(rmcp::transport::stdio())
        .await
        .map_err(io::Error::other)?;
    handle.waiting().await.map_err(io::Error::other)?;
    Ok(ExitCode::SUCCESS)
}
