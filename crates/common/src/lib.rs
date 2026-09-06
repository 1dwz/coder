//! coder 插件协议类型定义：主进程与 addon 插件之间的 HTTP 契约。
//!
//! 插件约定：
//! - `GET  /manifest`  返回 [`ToolManifest`]
//! - `POST /execute`   接收 [`ExecuteRequest`]，返回 [`ExecuteResponse`]
//! - `GET  /healthz`   心跳，返回 200 即为存活
//! - 启动后向主进程 `POST {CODER_MAIN_URL}/internal/register` 发送 [`RegisterRequest`]

use serde::{Deserialize, Serialize};

/// 单个工具的定义
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolDef {
    pub name: String,
    pub description: String,
    /// JSON Schema 格式的参数定义
    pub parameters: serde_json::Value,
}

/// 插件清单
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolManifest {
    pub name: String,
    pub version: String,
    pub tools: Vec<ToolDef>,
}

/// 插件启动后向主进程注册的请求体
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RegisterRequest {
    pub manifest: ToolManifest,
    /// 插件自身的 HTTP 服务基地址，如 http://127.0.0.1:54321
    pub base_url: String,
}

/// 主进程调用插件执行工具的请求体
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExecuteRequest {
    pub tool: String,
    /// 工具参数，cwd 字段由主进程注入作为执行隔离目录
    pub args: serde_json::Value,
}

/// 工具执行结果
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExecuteResponse {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl ExecuteResponse {
    pub fn ok(output: impl Into<String>) -> Self {
        Self { ok: true, output: Some(output.into()), error: None }
    }

    pub fn err(error: impl Into<String>) -> Self {
        Self { ok: false, output: None, error: Some(error.into()) }
    }
}
