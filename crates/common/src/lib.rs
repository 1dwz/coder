//! coder 共享类型：内置工具定义与执行结果、内置文档资源。

use serde::{Deserialize, Serialize};

/// 内置文档（`build-in-docs/coder-*.md`）的编译期内嵌资源。
///
/// # 为什么住 common 而不是 app
///
/// `crates/app/build.rs` 对 `git ls-files`（在 `crates/app` 子目录下跑）输出的**每个已跟踪
/// 文件**都发了 `rerun-if-changed`。文档若住 app 内，改一份 md 就会让整个 app crate 重编
/// ——而 app 是最大的那个 crate，这批文档还会继续长大。住 common 只重编 common。
///
/// # 读者
///
/// [`crate::EmbeddedDocs`] 只被 `crates/app/src/internal_docs.rs` 消费：启动时把它们整份
/// 覆盖写到 `<数据目录>/docs/coder-*.md`，再把首部 frontmatter 的 `description` 渲染成
/// system 的 `<index>` 段（与规则、记忆同一套 frontmatter 语法）。
///
/// **不是给用户改的**：`coder-` 前缀是宿主所有权标记，用户自己的文档放在同一目录但不带前缀。
#[derive(rust_embed::RustEmbed)]
#[folder = "build-in-docs"]
pub struct EmbeddedDocs;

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
/// 与 `crates/app` 的 `llm::ImagePart` 结构一致，独立定义以避免 common 依赖 app。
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
