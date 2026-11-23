//! manifest：插件返回的工具清单形状
//!

use serde::{Deserialize, Serialize};
// ---------------------------------------------------------------------------
// manifest（插件返回的工具清单）
// ---------------------------------------------------------------------------

/// `GET /manifest` 的响应体。
///
/// 只反序列化 coder **实际消费**的字段（`instructions` / `vars` / `tools`）。插件自述的
/// `name` / `version` 等其余键由 serde 默认忽略——契约上允许发送，不影响解析。
#[derive(Debug, Clone, Deserialize)]
pub struct Manifest {
    /// **插件级系统指令片段**（描述「该怎么做」，注入 system prompt 的「工具插件」段）。
    /// 与每个工具的 `description`（描述「做什么」）分开。
    #[serde(default)]
    pub instructions: String,
    /// **插件声明的变量列表**（供设置页渲染变量表单；缺省 = 旧插件，回退自由键值行）。
    #[serde(default)]
    pub vars: Vec<ManifestVar>,
    #[serde(default)]
    pub tools: Vec<ManifestTool>,
}

/// manifest 中的单个工具定义。
#[derive(Debug, Clone, Deserialize)]
pub struct ManifestTool {
    pub name: String,
    #[serde(default)]
    pub description: String,
    /// JSON Schema 参数定义（OpenAI function-calling 格式）
    #[serde(default = "default_parameters")]
    pub parameters: serde_json::Value,
}

/// manifest 声明的**变量定义**（供设置页渲染「插件变量」表单）。
///
/// 对应配置 `vars` 中的键；`secret` 提示 UI 用掩码输入（值仍以明文持久化于 plugins.json）。
/// 兼容旧插件：该字段缺失时设置页回退为自由键值行。
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ManifestVar {
    /// 变量名（= 配置 `vars` 的键，也是 body 信封 `_coder.vars` 与业务参数顶层的键）
    pub name: String,
    /// 展示名（缺省回退为 `name` 本身）
    #[serde(default)]
    pub label: String,
    /// 是否敏感（如 token）：UI 用密码框；缺省 false
    #[serde(default)]
    pub secret: bool,
    /// 是否必填：保存时缺失则提醒；缺省 false
    #[serde(default)]
    pub required: bool,
    /// 默认值（首次表单预填）；缺省空串
    #[serde(default)]
    pub default: String,
}

fn default_parameters() -> serde_json::Value {
    serde_json::json!({ "type": "object", "properties": {} })
}
