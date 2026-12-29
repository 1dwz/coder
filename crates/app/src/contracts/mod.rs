//! 内置工具定义与执行结果：`app` 内部的**共享类型**。
//!
//! # 为什么它住这里而不是一个独立 crate
//!
//! 这三个类型曾经住在 `crates/common`——一个 110 行、**唯一消费者是 `app`** 的 workspace 成员
//! （`mdtable` 不依赖它）。2026-12 审查后并入这里，理由：
//!
//! 1. 唯一的另一个消费者早已搬走。那个 crate 原本还负责 rust-embed 内嵌规则文档，宿主规则层
//!    2026-12 整层删除后，它只剩这三个类型。
//! 2. **一个 crate 一个消费者 = 把 app 的内部契约抬成工作区公开契约**，而编译边界没有变化
//!    （`app` 仍是那个唯一的巨大编译单元）。收益为零，代价是「修改要先看它算不算公开契约」。
//! 3. 本仓规则：新增 trait / 模块至少要有两个**今天的**调用点。「将来可能有第二个消费者」
//!    不成立为理由——那是为想象中的改动买单。
//!
//! 要它重新变独立，前提是**真的出现了第二个消费者**（比如把工具层拆成独立 crate）。
//! 那时再拆，且要在同一次改动里把新的模块依赖方向一并写清（当前无机械门禁，靠人工审）。
//!
//! # 它与 `llm::ImagePart` 的关系
//!
//! [`ImagePart`] 与 [`crate::model::llm::ImagePart`] 结构一致，**故意各留一份**：`ToolDef` /
//! `ExecuteResponse` 属于工具层的线上契约（序列化形状被插件 / MCP 复用），而 `llm::ImagePart`
//! 属于上游消息格式。让其中一方依赖另一方会把「工具层」与「模型层」的边界抹掉，
//! 而那两者的演进节奏不同（上游协议改字段与插件协议改字段是两件事）。

/// 前后端事件契约（`ChatEvent`）与终态帧构造：跨层契约，不依赖任何业务实现。
pub(crate) mod event;

use serde::{Deserialize, Serialize};

/// 单个工具的定义
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolDef {
    pub name: String,
    pub description: String,
    /// JSON Schema 格式的参数定义
    pub parameters: serde_json::Value,
}

/// 工具执行结果。
///
/// 约定：
/// - `ok` 反映整条 shell 命令（pwsh 进程）的最终退出码：唯一退出码为 0 时才为 true。
/// - `exit_code` 直接给出进程退出码（命令链取最后一条语句的退出码；
///   超时/被终止/未启动时为 None）。
/// - `output` 恒携带完整输出；`error` 仅用于参数错误/启动失败等未执行场景，
///   非零退出码不填 error（退出码见 `exit_code`，完整输出见 `output`）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExecuteResponse {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// 进程退出码（仅命令执行类工具填充；未执行/超时/后台任务为 None）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    /// 执行耗时（毫秒，由工具分发层统一注入）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    /// 文件原始编码（仅 read_file 等文件读取类工具填充，如 "UTF-8"、"GBK"、"UTF-16LE"）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub encoding: Option<String>,
    /// 检测到的 BOM 标记（仅 read_file 填充；无 BOM 时为 None）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bom: Option<String>,
    /// 随工具结果携带的图片（仅 read_file 读取图片类文件、且当前模型支持图片输入时填充）。
    /// 每项 `{ mime, data }`（data 为 base64，不含 data URL 前缀）。
    /// 为空/None 时**不序列化**，保证原有无图路径逐字节不变。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<ImagePart>,
    /// 完整结果的落盘路径（仅当结果超出预算、且**落盘成功**时填充）。
    ///
    /// 由 `agent` 层在裁剪工具结果时写入（`tools::limit::fit_result` / `spill`），
    /// 经 `results_to_json` 带进工具结果 JSON：模型据此用 `read_file` 的
    /// `start_line/end_line` 分段读回被摘要掉的那部分。
    /// **它不进 `messages` 正文以外的任何地方**——`output` 里已经写了一份人读的说明，
    /// 这个字段只为让上游（UI / 测试）能机械判断「有没有被落盘」。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stored: Option<String>,
}

/// 随工具结果携带的图片（base64 + MIME，不含 data URL 前缀）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImagePart {
    pub mime: String,
    pub data: String,
}

impl ToolDef {
    /// 从 OpenAI `function` 风格的 JSON 构造（取 `name` / `description` / `parameters` 三项）。
    ///
    /// 工具定义在本项目里有两种表示：`ToolSchema`（下发模型用）与 `ToolDef`
    /// （装配/展示用）。两者本可互转，但各处曾各自手写一遍「从 `function` 里取三个字段」——
    /// 同一段逻辑写三份，字段名一改就会漏改。此处收敛为唯一实现。
    pub fn from_json(v: &serde_json::Value) -> Self {
        Self {
            name: v["name"].as_str().unwrap_or_default().to_string(),
            description: v["description"].as_str().unwrap_or_default().to_string(),
            parameters: v["parameters"].clone(),
        }
    }
}

impl ExecuteResponse {
    pub fn ok(output: impl Into<String>) -> Self {
        Self {
            ok: true,
            output: Some(output.into()),
            error: None,
            exit_code: None,
            duration_ms: None,
            encoding: None,
            bom: None,
            images: Vec::new(),
            stored: None,
        }
    }

    pub fn err(error: impl Into<String>) -> Self {
        Self {
            ok: false,
            output: None,
            error: Some(error.into()),
            exit_code: None,
            duration_ms: None,
            encoding: None,
            bom: None,
            images: Vec::new(),
            stored: None,
        }
    }
}
