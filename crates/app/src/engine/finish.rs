//! 内置工具 `finish_task`：模型显式声明「本轮任务可以结束」，并交付一份**固定格式的结论**。
//!
//! 旧行为：一轮既无工具调用又有正文，循环就把这段正文当最终回答并 `done`。
//! 模型常在开场白、中途总结或「下一步打算」处停下来，任务因此无故结束。
//!
//! 现行为：只有调用本工具才允许正常收尾。未调用时循环把正文留在上下文并
//! 追问一次，要求它继续干活或显式 finish。
//!
//! 本模块只定义 schema、解析与校验；真正的「结束循环」发生在 `agent::run_exec`，
//! 因为那是唯一知道任务生命周期的地方。这里返回的 JSON 只作为 tool 结果回填。
//!
//! ## 两种入口形状：`{status, blocks}` 与自然语言回退 `{result}`
//!
//! - **结构化**：`status`（`done | partial | blocked`，可省略，缺省 `done`）在外层，`blocks` 是
//!   有序的块数组，每块 `t` 是渲染器名（`text/list/checks/files/kv/table/code/md/note`）。
//!   **没有 summary**（2026-11 操作者要求删除）：`blocks` 的第一块就是用户读到的开头。
//! - **自然语言回退**（2026-12，对齐 Roo Code `attempt_completion` / Gemini CLI `complete_task`
//!   的单字符串 schema）：小模型无法稳定写出嵌套 DSL 时，直接传
//!   `{"status":"done","result":"结论正文"}` 或干脆把整段结论作为参数；宿主把它落成一个
//!   `md` 块。`status` 也接受常见同义词（`completed` / `成功` / `部分完成` 等）。
//! - **入参宽容只能到「形状抖动」为止**：`blocks` / `items` 是双重编码的 JSON 字符串、单个块
//!   对象没包数组、字段名用了 `type` / `text` / `content` 等近义键、块 `t` 用别名（`markdown` /
//!   `paragraph`）——这些在本地归一；**解不开的 JSON 字符串仍报错**，不得把解析失败静默当成成功。
//!   调用失败的错误文案必须给出可执行的下一步（最简写法与结构化写法都附上）。
//! - **`files` 块不归模型写**：改动量是可测量的事实（写类工具执行前后的文件对比），
//!   由宿主在交付时装配（[`apply_system_files_block`] + `crate::engine::file_edits`）。模型即便
//!   写了一块，也会被权威读数整块替换——模型看不到真实行数，它的数字只能是估算。
//!
//! `report` 包装层与 `summary` 字段已删除（2026-11）：`blocks` 直接在外层，多出来的
//! 旧字段不解析、不渲染。
//!
//! **整份都没内容**的结论会被拒：空块本身保留（带 `title` 的空分组是有意的），但
//! `{"blocks":[{"t":"text"}]}` 这样渲染出来一个像素都没有的卡不算交付（见
//! [`has_visible_content`]）。「至少有一块」与「至少有一块带内容」是两条判据。
//!
//! ## 不截断
//!
//! 这里曾有一整套长度上限（块数、每块条目、单元格、正文、整份体积），超限就硬切并置
//! `truncated:true`。实测代价很具体：一次 2567 字的正常报告里，314 字的正文被切在第
//! 200 字，句子从中间断开。结论卡是**交付物本身**，完整性优先于体积，因此本模块只做
//! **形状校验与归一**（按 `t` 取字段、去首尾空白），不做任何长度裁剪。
//!
//! 唯一校验点是 [`validate_blocks`]，`finish_task` 使用。
//!
//! ## 一处容忍：形状抖动不报错（2026-12-04）
//!
//! 线上实测：本会话 5 次 `finish_task` 被拒全是同一条「blocks 必须是数组」。看库里的原文，
//! 它们都是 `{"status":"done","blocks":"[{…}]"}`——整份参数是合法 JSON，**只有 `blocks`
//! 那一格是被转义过的 JSON 文本**（以及偶发的「只写了一个块对象、没包数组」）。而同一段内容
//! 模型下一轮就写成了正常数组。
//!
//! 所以这不是「模型不会写」，是一次双重编码抖动；为此拒掉一次、让模型再跑一轮（真实上游请求）
//! 代价高得多。容忍只做到「形状」为止（[`as_array_lenient`]）：能解析成 JSON 的字符串就解开、
//! 单个块对象就当作一块；**解不开的字符串仍报原错**——把乱码当内容比让模型重写一次坏得多。

use serde_json::{json, Map, Value};

pub const TOOL_NAME: &str = "finish_task";

/// 结果形状版本。4 = `{status, blocks}`（无 summary、无 report 包装）。
pub const CONTRACT_VERSION: u64 = 4;

/// 结论 `status` 的合法取值（在**外层**）。
pub const STATUSES: [&str; 3] = ["done", "partial", "blocked"];

/// 报错文案专用的最小结构化形状。
pub const SHAPE_HINT: &str =
    r#"{"status": "done", "blocks": [{"t": "md", "v": "结论正文（Markdown）"}]}"#;

/// 最简调用形状：自然语言结论交给 `result`（小模型首选，对齐主流单字符串交付工具）。
pub const SIMPLE_HINT: &str = r#"{"status": "done", "result": "结论正文（Markdown）"}"#;

fn shape_help() -> String {
    format!("最简写法：{SIMPLE_HINT}；结构化写法：{SHAPE_HINT}")
}

/// Allowed tones for the `note` block.
pub const NOTE_TONES: [&str; 4] = ["info", "ok", "warn", "err"];

/// 块类型白名单。顺序即**推荐书写顺序**（前端不做重排，原样按数组渲染）。
///
/// 未知 `t` 不报错（放行、前端降级成文本）：报错会让模型为了「猜枚举」反复重试，
/// 而重试一次就是一轮 LLM 请求。
pub const BLOCK_TYPES: [&str; 9] = [
    "text", "list", "checks", "files", "kv", "table", "code", "md", "note",
];

/// The compact DSL reference the model reads: one line per block type, each line a
/// **complete, copyable block**. Keep it to one line per type — the examples in the tool
/// description carry the composition, this carries the vocabulary.
pub fn report_contract() -> &'static str {
    "结构化写法（blocks）：status 可选（done | partial | blocked，缺省 done），blocks 是块数组；\n\
     不想写结构化块时，把结论放进 result 字符串即可（见示例 0）。\n\
     每块是一个对象，t 决定渲染器；下面每行就是一个可以直接照抄的块：\n\
     - text: {\"t\":\"text\",\"v\":\"一段正文，支持 `行内代码` 与 **粗体**\"}\n\
     - list: {\"t\":\"list\",\"title\":\"做了什么\",\"items\":[\"条目一\",\"条目二\"]}\n\
     - checks: {\"t\":\"checks\",\"title\":\"验证\",\"items\":[{\"label\":\"cargo test\",\"value\":\"1195 passed\",\"ok\":true}]}\n\
     - files: {\"t\":\"files\",\"title\":\"改动\",\"items\":[{\"path\":\"src/a.rs\",\"line\":12,\"add\":8,\"del\":2}]}\n\
     （**files 块不要自己写**：条目与增删行数由宿主按 write_file / edit_file 的真实改动生成）\n\
     - kv: {\"t\":\"kv\",\"items\":[{\"k\":\"耗时\",\"v\":\"1.2s\"}]}\n\
     - table: {\"t\":\"table\",\"head\":[\"项\",\"值\"],\"rows\":[[\"内存\",\"312 MB\"]]}\n\
     - code: {\"t\":\"code\",\"lang\":\"text\",\"v\":\"$ cargo test\"}\n\
     - md: {\"t\":\"md\",\"title\":\"细节\",\"v\":\"Markdown 正文\"}\n\
     - note: {\"t\":\"note\",\"tone\":\"warn\",\"v\":\"需要注意的一句\"}\n\
     title 可选；tone 取 info | ok | warn | err。items 的写法随 t 变：list 直接写字符串，\
     checks / files / kv 写对象（字段见上）。checks 的条目可以带可选的 `detail`（完整日志或失败原因，\
     前端点开这一行才展开）。\n\
     **blocks 直接写成 JSON 数组**：不要再把它包成字符串，也不要只写一个块对象；\
     写不出来时直接传 result 字符串（最简写法）。"
}

/// The structured schema for the `blocks` array.
///
/// Every field of the nine block types lives in the same block object (not `oneOf`): the
/// model can see at a glance which `t` values exist and which keys each one takes, while the
/// `t` enum already pins the legal values. The real shape check is `normalize_block`, which
/// dispatches on `t`; this schema only has to be readable to the model.
pub fn blocks_schema() -> crate::tools::schema::Schema {
    use crate::tools::schema::{any, array, enum_str, object, string};
    array(object(&[
        (
            "t",
            enum_str(&BLOCK_TYPES).desc(
                "block type: text | list | checks | files | kv | table | code | md | note",
            ),
            true,
        ),
        ("title", string().desc("optional section title"), false),
        ("v", string().desc("body of text/note/code/md"), false),
        (
            "items",
            array(any()).desc(
                "list：字符串数组（[\"a\",\"b\"]）；checks：{label, value?, ok?, detail?}；files：**由宿主按真实工具改动生成，不要自己写**；kv：{k, v}",
            ),
            false,
        ),
        ("head", array(string()).desc("table column names"), false),
        ("rows", array(array(string())).desc("table rows (each as long as head)"), false),
        ("lang", string().desc("code language tag (optional)"), false),
        ("tone", enum_str(&NOTE_TONES).desc("note tone"), false),
    ]))
    .desc("按顺序渲染的块；第一块就是结论开头")
}

/// Why and when to call this tool. One paragraph, no format details.
const PURPOSE: &str = "结束当前任务，并交付一份结构化结论。\n\
     任务完成必须调用 finish_task 交付：只输出正文、不调用它不算收尾；准备好交付时直接调用本工具，不要只写一段正文就停下。\n\
     已交付完整结果、简单问答、或确实无法继续时才调用；还有未完成的查证 / 编码 / 测试 / 关联改动时不要调用。";

/// Example 0 — the natural-language fallback. Smallest possible call.
const EXAMPLE_SIMPLE: &str = "示例 0（最简单的自然语言交付，小模型优先用这个）：\n\
     ```json\n\
     {\"status\":\"done\",\"result\":\"`cargo test -p app --lib` 只跑库内用例。\"}\n\
     ```";

/// Example 1 — a plain answer. Kept tiny so the model sees the floor, not the ceiling.
const EXAMPLE_PLAIN: &str = "示例 1（简单结构化问答）：\n\
     ```json\n\
     {\"status\":\"done\",\"blocks\":[{\"t\":\"md\",\"v\":\"`cargo test -p app --lib` 只跑库内用例。\"}]}\n\
     ```";

/// Example 2 — a real delivery: opening line, what changed, how it was verified.
///
/// **示例里刻意没有 `files` 块**：那一块由宿主按工具的真实改动生成（见
/// [`apply_system_files_block`]）。示例只要出现一次，模型就会照着抄一次，然后它的估算
/// 被替换——白写一轮，还容易让用户误以为卡片上的数字是它算的。
const EXAMPLE_DELIVERED: &str = "示例 2（交付 + 验证）：\n\
     ```json\n\
     {\"status\":\"done\",\"blocks\":[\n\
       {\"t\":\"text\",\"v\":\"修好了重启后成员车道被占住的问题。\"},\n\
       {\"t\":\"list\",\"title\":\"做了什么\",\"items\":[\"成员 run 落 interrupted\",\"任务标 failed 并回注队长\"]},\n\
       {\"t\":\"checks\",\"title\":\"验证\",\"items\":[{\"label\":\"cargo test -p app --lib\",\"value\":\"1195 passed\",\"ok\":true}]}\n\
     ]}\n\
     ```";

/// The composition rules. Everything here is a rule the examples cannot show.
const WRITING_RULES: &str = "写作规则：\n\
     - 顺序就是阅读顺序：第一块是开头，先给结论，再给依据 / 验证 / 改动。\n\
     - 小节用 md / text 块的 title，不要在正文里再拼一层 Markdown 标题。\n\
     - 不限长度：宿主不截断任何正文或条目，按信息密度写全，同一结论只写一次。\n\
     - **不要自己写 files 块**：宿主按本 run 里写类工具（write_file / edit_file）的真实改动生成它；\n\
     你写的数字会被丢掉，不必估算。\n\
     - **交付走 result 或 blocks**：需要用户读到的内容写在 result 字符串（最简单）或 blocks 里；你在正文里写的散文只作过程中的说明\
     （读到什么、下一步打算怎么做）。同一段话不要在正文与 result / blocks 里重复——那会让用户把同一段话读两遍。\n\
     - 只用上面列出的字段；不要发明新的键或新的嵌套层。\n\
     - **正文里要写英文双引号时必须转义**：JSON 字符串里的英文双引号一律写成 \\u0022（或改用中文引号「」）。\n\
     漏掉一个反斜杠，整次 finish_task 会因「参数不是合法 JSON」被拒，整份交付作废，只能整段重发。";

/// 工具定义的**唯一**入口。
///
/// 名字带 `_def` 是本仓的既有约定（`todo::tool_def_def` / `commands::tool_def_def` …，
/// `tools::assembly` / `api/routes/catalog` / `tools::protocol` 三处按同一张表装配）；
/// 这里曾同时有 `tool_def()` 与 `tool_def_def()` 两个等价入口，纯历史遗留。
pub fn tool_def_def() -> crate::contracts::ToolDef {
    use crate::tools::schema::{enum_str, params_object, string};
    let description = [
        PURPOSE,
        "最简单的调用方式（不确定结构化块怎么写就用这个）：(1) 只传 result 字符串，或 (2) 传 status + result；status 可省略（缺省 done）。结构化写法必填 blocks（status 可省），见下面的块词汇表。",
        report_contract(),
        EXAMPLE_SIMPLE,
        EXAMPLE_PLAIN,
        EXAMPLE_DELIVERED,
        WRITING_RULES,
    ]
    .join("\n\n");
    crate::contracts::ToolDef {
        name: TOOL_NAME.into(),
        description,
        parameters: params_object(&[
            (
                "status",
                enum_str(&STATUSES).desc("done | partial | blocked；可省略，缺省 done"),
                false,
            ),
            (
                "result",
                string().desc("自然语言结论（Markdown）。最简单写法：只传这一项；与 blocks 同时给时优先用 blocks"),
                false,
            ),
            (
                "blocks",
                blocks_schema().desc("结构化结论块（可选，与 result 二选一）；第一块是开头"),
                false,
            ),
        ]),
    }
}

/// 用宿主统计的改动**替换**模型写的 `files` 块（唯一装配处）。
///
/// # 为什么是「替换」而不是「并存」或「拒绝」
///
/// - **拒绝**会让模型为了一个本来可以自动填的字段白花一轮请求；
/// - **并存**会让用户看到两份互相矛盾的数字，而其中一份（模型的）永远是估算；
/// - **替换**让权威读数就位，且模型能在工具结果里看到最终形态（结果里带 `blocks`），
///   下一轮它就知道不用自己填了。
///
/// # 两条判据
///
/// - `items` 非空 → 摘掉模型写的那几个 `files` 块，在**第一个被摘掉的位置**放回权威块
///   （位置跟着模型的排版走）；模型没写就追加到末尾。多个 `files` 块合并成一个。
/// - `items` 为空 → **只删不补**：本次任务没有文件改动（或读不出权威读数）。
///   模型写的块也不会留下——它报的是估算，把估算当事实展示正是本次要消灭的形态。
///
/// 返回是否放置了权威块（只用于日志与测试，不构成判据）。
pub fn apply_system_files_block(result: &mut Value, title: &str, items: Vec<Value>) -> bool {
    let Some(blocks) = result.get_mut("blocks").and_then(Value::as_array_mut) else {
        return false;
    };
    let mut at: Option<usize> = None;
    let mut i = 0;
    while i < blocks.len() {
        if blocks[i].get("t").and_then(Value::as_str) == Some("files") {
            blocks.remove(i);
            if at.is_none() {
                at = Some(i);
            }
        } else {
            i += 1;
        }
    }
    if items.is_empty() {
        return false;
    }
    let block = json!({ "t": "files", "title": title, "items": items });
    let idx = at.unwrap_or(blocks.len()).min(blocks.len());
    blocks.insert(idx, block);
    true
}

/// 校验后的结论：**只剩块**。`status` 在结果的外层（见 [SHAPE_HINT]）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Report {
    pub blocks: Vec<Value>,
}

/// `finish_task` 的解析结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedFinish {
    /// `done | partial | blocked`，来自外层。
    pub status: String,
    pub report: Report,
}

/// 解析并校验参数，返回可直接回填的结构化结果。
pub fn execute(args: &Value) -> Value {
    match parse_finish(args) {
        // 成功形状用字面量写死（不用 Map 逐个 insert）：frontend/gates/finish-blocks.test.mjs
        // 直接解析本文件的 BLOCK_TYPES，与前端 report-plan.ts::BLOCK_KINDS（同序）以及
        // ReportCard.tsx 的 case 集合逐项比对。两处各写一份块清单必然分叉，所以判据只钉这一份。
        Ok(p) => json!({
            "ok": true,
            "finished": true,
            "v": CONTRACT_VERSION,
            "status": p.status,
            "blocks": p.report.blocks,
        }),
        Err(e) => json!({"ok": false, "error": e}),
    }
}

/// `finish_task` 的完整解析入口（**唯一校验点**）。
///
/// 两种入口形状：
/// - 结构化：`{status?, blocks}`；`blocks` 按 [`as_array_lenient`] 容忍形状抖动；
/// - 自然语言回退：`{status?, result}`（`text` / `content` / `message` / `answer` /
///   `summary` / `output` 等近义键也认），或把整段结论直接作为 args 字符串 / 数组。
///
/// 错误文案一律带可执行的下一步（[`SIMPLE_HINT`] 与 [`SHAPE_HINT`]），因为模型重试一次
/// 就是一轮上游请求。**解不开的 JSON 字符串必须报错**——把乱码当内容比让模型重写一次更糟。
pub fn parse_finish(args: &Value) -> Result<ParsedFinish, String> {
    match args {
        Value::String(s) => parse_string_args(s),
        Value::Array(_) => parse_blocks_only(args),
        Value::Object(obj) => parse_object_args(obj),
        other => Err(format!(
            "参数必须是 JSON 对象（收到 {}）。可以直接把结论写成普通文本，或用最简写法；{}",
            json_kind(other),
            shape_help()
        )),
    }
}

/// 模型把整份参数写成一个字符串（双重编码 / 直接给最终答案）时的入口。
fn parse_string_args(raw: &str) -> Result<ParsedFinish, String> {
    let text = raw.trim();
    if text.is_empty() {
        return Err(format!("参数是空字符串——请写出结论正文。{}", shape_help()));
    }
    let looks_json = text.starts_with('{') || text.starts_with('[');
    if looks_json {
        match serde_json::from_str::<Value>(text) {
            Ok(v @ Value::Object(_)) => {
                let structural = v.as_object().is_some_and(|o| {
                    ["status", "blocks", "report", "result"]
                        .iter()
                        .any(|k| o.contains_key(*k))
                });
                if structural {
                    return parse_finish(&v);
                }
                // 结论本身就是一段 JSON 文本（不是 finish_task 结构）：当正文交付。
            }
            Ok(v @ Value::Array(_)) => return parse_blocks_only(&v),
            Ok(_) => {}
            Err(e) => {
                return Err(format!(
                    "参数是字符串且看起来像 JSON，但解析失败（{e}）。请直接传 JSON 对象，或把结论写成普通文本；{}",
                    shape_help()
                ));
            }
        }
    }
    Ok(text_finish("done", text))
}

/// 直接把 `blocks` 数组当整份参数（`args` 是数组时）。
fn parse_blocks_only(blocks: &Value) -> Result<ParsedFinish, String> {
    let report = validate_blocks(blocks)?;
    if report.blocks.is_empty() || !report.blocks.iter().any(has_visible_content) {
        return Err(format!(
            "blocks 不能为空，且至少要有一块带内容的块（例如 {{\"t\":\"md\",\"v\":\"结论正文\"}}）。{}",
            shape_help()
        ));
    }
    Ok(ParsedFinish {
        status: "done".to_string(),
        report,
    })
}

fn parse_object_args(obj: &Map<String, Value>) -> Result<ParsedFinish, String> {
    let status = normalize_requested_status(obj)?;
    // 1. `blocks` 的位置：外层 > `report` 对象里的 `blocks` > `report` 数组 / JSON 字符串。
    let report_obj = obj.get("report").and_then(Value::as_object);
    let blocks_src: Option<Value> = obj
        .get("blocks")
        .filter(|v| !v.is_null())
        .cloned()
        .or_else(|| {
            report_obj
                .and_then(|r| r.get("blocks"))
                .filter(|v| !v.is_null())
                .cloned()
        })
        .or_else(|| match obj.get("report") {
            Some(v @ Value::Array(_)) => Some(v.clone()),
            Some(Value::String(s))
                if s.trim_start().starts_with('[') || s.trim_start().starts_with('{') =>
            {
                Some(Value::String(s.clone()))
            }
            _ => None,
        });
    let fallback = fallback_text_of(obj);
    if let Some(src) = blocks_src {
        // 形状/解析错误一律上抛（即使同时给了 result）：不得把解析失败静默当成成功。
        let report = validate_blocks(&src)?;
        if report.blocks.is_empty() {
            return finish_or_fallback(
                status,
                report,
                fallback,
                "blocks 不能为空：结论至少要有一块",
            );
        }
        if !report.blocks.iter().any(has_visible_content) {
            return finish_or_fallback(
                status,
                report,
                fallback,
                "blocks 里的块都没有内容（正文 / 条目 / 表头 / 行全空），会渲染成一张空白卡片",
            );
        }
        return Ok(ParsedFinish { status, report });
    }
    // 2. 没有 blocks：自然语言回退（result / text / content / message / …）。
    if let Some(text) = fallback {
        return Ok(text_finish(&status, &text));
    }
    Err(format!(
        "缺 blocks（结构化块数组）或 result（自然语言结论）。最简写法：{SIMPLE_HINT}；结构化写法：{SHAPE_HINT}"
    ))
}

fn finish_or_fallback(
    status: String,
    report: Report,
    fallback: Option<String>,
    why: &str,
) -> Result<ParsedFinish, String> {
    if report.blocks.is_empty() || !report.blocks.iter().any(has_visible_content) {
        if let Some(text) = fallback {
            tracing::debug!("finish_task 的 blocks 没有可见内容，改用 result 自然语言结论");
            return Ok(text_finish(&status, &text));
        }
        return Err(format!(
            "{why}。至少写一块带内容的块（例如 {{\"t\":\"md\",\"v\":\"结论正文\"}}）；没有结构化内容时直接写 {SIMPLE_HINT}；{}",
            shape_help()
        ));
    }
    Ok(ParsedFinish { status, report })
}

fn text_finish(status: &str, text: &str) -> ParsedFinish {
    let text = text.trim();
    ParsedFinish {
        status: status.to_string(),
        report: Report {
            blocks: vec![json!({ "t": "md", "v": text })],
        },
    }
}

/// 交付请求里的 `status`（给验证门禁 `verification::gate` 用——门禁在解析之前跑）。
///
/// 与 [`parse_finish`] 同一判据：缺省 `done`；常见同义词归一到三值；认不出的原样返回
/// （随后 `parse_finish` 会给出可执行的 status 错误）。`report.status`（旧包装）也认。
pub fn requested_status(args: &Value) -> String {
    let raw = status_raw(args);
    match raw {
        Some(s) if !s.trim().is_empty() => normalize_status(&s).map(str::to_string).unwrap_or(s),
        _ => "done".to_string(),
    }
}

fn status_raw(args: &Value) -> Option<String> {
    let obj = args.as_object()?;
    let pick = |o: &Map<String, Value>| {
        o.get("status")
            .filter(|v| !v.is_null())
            .map(|v| match v {
                Value::String(s) => s.trim().to_string(),
                other => other.to_string(),
            })
            .filter(|s| !s.trim().is_empty())
    };
    pick(obj).or_else(|| obj.get("report").and_then(Value::as_object).and_then(pick))
}

fn normalize_requested_status(obj: &Map<String, Value>) -> Result<String, String> {
    let raw = status_raw(&Value::Object(obj.clone()));
    match raw {
        None => {
            tracing::debug!("finish_task 未提供 status，按缺省 done 处理");
            Ok("done".to_string())
        }
        Some(raw) if raw.trim().is_empty() => Ok("done".to_string()),
        Some(raw) => normalize_status(&raw).map(str::to_string).ok_or_else(|| {
            format!(
                "status 只接受 done / partial / blocked（收到 {raw:?}）；可省略 status（缺省 done）。{}",
                shape_help()
            )
        }),
    }
}

/// `status` 的唯一归一判据：大小写不敏感 + 常见同义词（含中文）。
fn normalize_status(raw: &str) -> Option<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "done" | "complete" | "completed" | "finish" | "finished" | "success" | "succeeded"
        | "successful" | "ok" | "完成" | "已完成" | "成功" => Some("done"),
        "partial" | "partially_done" | "partial_done" | "part" | "部分" | "部分完成" => {
            Some("partial")
        }
        "blocked" | "block" | "failed" | "fail" | "failure" | "error" | "受阻" | "阻塞"
        | "失败" => Some("blocked"),
        _ => None,
    }
}

/// 自然语言回退字段（按优先级）。`summary` 只在这里兼容旧调用，**不教给模型**
/// （工具描述里不得出现这个词——`tools::desc_tests` 把守）。
const RESULT_KEYS: &[&str] = &[
    "result", "text", "content", "message", "answer", "output", "final", "response", "body",
    "markdown", "md", "summary",
];

fn fallback_text_of(obj: &Map<String, Value>) -> Option<String> {
    for key in RESULT_KEYS {
        if let Some(v) = obj.get(*key) {
            if let Some(text) = stringify_text(v) {
                return Some(text);
            }
        }
    }
    match obj.get("report") {
        Some(Value::Object(rep)) => fallback_text_of(rep),
        Some(Value::String(s)) => {
            let t = s.trim();
            if !t.is_empty() && !t.starts_with('[') && !t.starts_with('{') {
                Some(t.to_string())
            } else {
                None
            }
        }
        _ => None,
    }
}

fn json_kind(v: &Value) -> &'static str {
    match v {
        Value::Null => "null",
        Value::Bool(_) => "布尔值",
        Value::Number(_) => "数字",
        Value::String(_) => "字符串",
        Value::Array(_) => "数组",
        Value::Object(_) => "对象",
    }
}

/// 这一块有没有**用户能看见的内容**（正文、条目、表头、行）。
///
/// 判据只看渲染器真正会画的字段：`title` 不算（只有标题的块在屏幕上就是一行小字），
/// `t` 不算（它是渲染器名）。用途唯一：挡住「整份结论都没内容」的交付（见 [`parse_finish`]）。
fn has_visible_content(block: &Value) -> bool {
    let Some(o) = block.as_object() else {
        return false;
    };
    if o.get("v")
        .and_then(|v| v.as_str())
        .is_some_and(|s| !s.trim().is_empty())
    {
        return true;
    }
    ["items", "head", "rows"].iter().any(|key| {
        o.get(*key)
            .and_then(|v| v.as_array())
            .is_some_and(|a| !a.is_empty())
    })
}

/// 校验 `blocks` 数组。**唯一校验点**，只服务 [`parse_finish`]：
/// 规则与 [`report_contract`] 逐条对应：**只校形状，不裁内容**。
/// - 逐块按 `t` 分派到 [`normalize_block`]，**不设块数上限**；
/// - 整体**不设字数上限**，也不丢 `md`/`code`、不丢尾块（见文件头「不截断」）；
/// - 空块（空正文 / 空条目）**保留**：它在屏幕上只是一行空，而静默丢掉会让模型
///   以为自己写对了、用户看到少了一段。整份都没内容由 [`parse_finish`] 单独拦。
fn validate_blocks(v: &Value) -> Result<Report, String> {
    // 「形状」的两类真实抱死先在这里救，不报错：
    // ① `blocks` 是一段**转义过的 JSON 文本**（模型双重编码）；
    // ② `blocks` 是一个**单个块对象**（忘了包数组）。
    // 两者在库里的现场与「模型下一轮就写对了」一一对应（2026-12-04 查到 5 条全是这个样子），
    // 所以它们不是「不会写」，而是抖动——为此拒掉一次、让模型再跑一轮（真实上游请求）贵得多。
    let list = match as_array_lenient(v, "blocks") {
        Ok(list) => {
            if !v.is_array() {
                tracing::warn!(
                    kind = json_kind(v),
                    "finish_task 的 blocks 不是数组（模型写成了字符串/单块），已在本地按宽容规则解开"
                );
            }
            list
        }
        Err(e) => {
            return Err(format!(
                "blocks 必须是数组（每个块是 {{t, …}}）：{e}。没有结构化内容时直接写 {SIMPLE_HINT}；{}",
                shape_help()
            ));
        }
    };
    let mut blocks: Vec<Value> = Vec::with_capacity(list.len());
    for (i, raw) in list.iter().enumerate() {
        if raw.is_null() {
            tracing::warn!(index = i, "finish_task 的 blocks 含 null 项，已跳过");
            continue;
        }
        let block = normalize_block(raw).map_err(|e| format!("blocks[{i}]：{e}"))?;
        blocks.push(block);
    }
    Ok(Report { blocks })
}

/// 宽容取数组：解最多两层字符串化 JSON；单个对象当只有一个元素。
///
/// 只在**能解析成 JSON** 时才替换；解析失败返回 `Err`——「宽容」只能宽到「形状抖动」
/// 为止，不得宽到「猜模型的意图」或「把乱码当内容」。
fn as_array_lenient(v: &Value, label: &str) -> Result<Vec<Value>, String> {
    let mut cur = v.clone();
    for _ in 0..2 {
        let Value::String(s) = &cur else { break };
        let trimmed = s.trim();
        if trimmed.is_empty() {
            return Err(format!("{label} 不能为空字符串"));
        }
        match serde_json::from_str::<Value>(trimmed) {
            Ok(parsed) => cur = parsed,
            Err(e) if trimmed.starts_with('[') || trimmed.starts_with('{') => {
                return Err(format!("{label} 是 JSON 字符串但解析失败（{e}）"));
            }
            Err(_) => return Err(format!("{label} 必须是数组（收到普通字符串）")),
        }
    }
    match cur {
        Value::Array(list) => Ok(list),
        Value::Object(_) => Ok(vec![cur]),
        other => Err(format!("{label} 必须是数组（收到{}）", json_kind(&other))),
    }
}

/// 归一化单个块：`t` 必填（缺失时按字段推断）；其余字段按 `t` 分派。
///
/// 字段名容忍近义写法（`type` / `kind`、`text` / `content`、`items` / `entries`），
/// 块类型容忍常见别名（`markdown` → `md`、`paragraph` → `text`）。
/// **只判形状，不判长度，也不判「有没有内容」**。
fn normalize_block(raw: &Value) -> Result<Value, String> {
    let obj = match raw {
        Value::String(s) => {
            let text = s.trim();
            if text.is_empty() {
                return Err(
                    "字符串块是空的；请写成 {\"t\":\"text\",\"v\":\"…\"} 或去掉它".to_string(),
                );
            }
            return Ok(json!({ "t": "text", "v": text }));
        }
        Value::Object(o) => o,
        other => {
            return Err(format!(
                "必须是对象 {{t, …}}（收到{}）；字符串会按 text 块处理",
                json_kind(other)
            ));
        }
    };
    let (t, tone_override) = match first_string(
        obj,
        &["t", "type", "kind", "block_type", "blockType"],
    ) {
        Some(raw_t) => canonical_block_type(raw_t),
        None => match infer_block_type(obj) {
            Some(inferred) => (inferred.to_string(), None),
            None if has_any_content_key(obj) => ("text".to_string(), None),
            None => {
                return Err(format!(
                    "t 必填（{}）；这个块里也没有标题 / 正文 / items。例如 {{\"t\":\"text\",\"v\":\"…\"}}",
                    BLOCK_TYPES.join("|")
                ));
            }
        },
    };
    let mut out = Map::new();
    out.insert("t".into(), Value::String(t.clone()));
    if let Some(title) = first_string(obj, &["title", "heading"]) {
        if !title.is_empty() {
            out.insert("title".into(), Value::String(title.to_string()));
        }
    }
    // 未知 t：正文/条目/表格原样保留（前端降级渲染），不让模型为猜枚举反复重试。
    match t.as_str() {
        "text" | "note" | "code" | "md" => take_text_block(obj, &t, tone_override, &mut out)?,
        "list" => take_items(obj, &mut out, list_item)?,
        "checks" => take_items(obj, &mut out, check_item)?,
        "files" => take_items(obj, &mut out, file_item)?,
        "kv" => take_items(obj, &mut out, kv_item)?,
        "table" => take_table(obj, &mut out)?,
        _ => take_unknown(obj, &mut out)?,
    }
    Ok(Value::Object(out))
}

/// 块类型别名 → 规范 `t`；note 类别名顺带返回默认 tone。
fn canonical_block_type(raw: &str) -> (String, Option<&'static str>) {
    let key = raw.trim().to_ascii_lowercase();
    match key.as_str() {
        "text" | "txt" | "paragraph" | "p" | "plain" | "plain_text" | "content" | "body"
        | "section" | "summary" => ("text".into(), None),
        "md" | "markdown" => ("md".into(), None),
        "code" | "snippet" | "pre" | "shell" | "bash" | "cmd" | "command" | "console"
        | "terminal" => ("code".into(), None),
        "list" | "bullets" | "bullet" | "bullet_list" | "ul" | "ol" | "steps" | "items" => {
            ("list".into(), None)
        }
        "checks" | "check" | "checklist" | "checks_list" | "verification" | "verify" | "tests"
        | "test" => ("checks".into(), None),
        "files" | "file" | "changes" | "changed_files" | "modified_files" | "diff" => {
            ("files".into(), None)
        }
        "kv" | "keyvalue" | "key_value" | "key-value" | "fields" | "properties" | "props"
        | "metrics" | "pairs" => ("kv".into(), None),
        "table" | "tbl" | "grid" => ("table".into(), None),
        "note" | "notice" | "hint" | "tip" | "info" | "alert" | "warning" | "warn" | "success"
        | "error" | "err" => {
            let tone = match key.as_str() {
                "warning" | "warn" | "alert" => Some("warn"),
                "error" | "err" => Some("err"),
                "success" => Some("ok"),
                _ => None,
            };
            ("note".into(), tone)
        }
        _ => (raw.trim().to_string(), None),
    }
}

fn infer_block_type(obj: &Map<String, Value>) -> Option<&'static str> {
    if obj.get("head").is_some()
        || obj.get("headers").is_some()
        || obj.get("columns").is_some()
        || obj.get("rows").is_some()
        || obj.get("data").is_some()
    {
        return Some("table");
    }
    if let Some(items) = items_source(obj) {
        let list = as_array_lenient(items, "items").unwrap_or_default();
        if let Some(o) = list.iter().find_map(Value::as_object) {
            if o.contains_key("path") || o.contains_key("file") || o.contains_key("filename") {
                return Some("files");
            }
            if o.contains_key("k") || o.contains_key("key") {
                return Some("kv");
            }
            if o.contains_key("label")
                || o.contains_key("ok")
                || o.contains_key("passed")
                || o.contains_key("detail")
                || o.contains_key("details")
            {
                return Some("checks");
            }
        }
        if list.first().is_some_and(|x| x.is_array()) {
            return Some("kv");
        }
        return Some("list");
    }
    if obj.contains_key("path") || obj.contains_key("file") {
        return Some("files");
    }
    if (obj.contains_key("label") || obj.contains_key("name"))
        && (obj.contains_key("ok")
            || obj.contains_key("passed")
            || obj.contains_key("value")
            || obj.contains_key("detail"))
    {
        return Some("checks");
    }
    if obj.contains_key("k") || obj.contains_key("key") {
        return Some("kv");
    }
    if obj.contains_key("tone") {
        return Some("note");
    }
    if obj.contains_key("lang") || obj.contains_key("language") || obj.contains_key("syntax") {
        return Some("code");
    }
    if [
        "v", "text", "content", "body", "value", "message", "markdown", "md",
    ]
    .iter()
    .any(|k| obj.contains_key(*k))
    {
        return Some("text");
    }
    None
}

fn has_any_content_key(obj: &Map<String, Value>) -> bool {
    [
        "title", "heading", "v", "text", "content", "body", "value", "message", "items", "entries",
        "list", "children", "checks", "files", "head", "headers", "columns", "rows", "data",
        "lang", "language", "tone",
    ]
    .iter()
    .any(|k| obj.contains_key(*k))
}

fn first_string<'a>(obj: &'a Map<String, Value>, keys: &[&str]) -> Option<&'a str> {
    keys.iter()
        .find_map(|k| obj.get(*k).and_then(Value::as_str))
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

/// `text` / `note` / `code` / `md`：段落或长正文，**一律不限字数**。
fn take_text_block(
    obj: &Map<String, Value>,
    t: &str,
    tone_override: Option<&'static str>,
    out: &mut Map<String, Value>,
) -> Result<(), String> {
    if let Some(v) = extract_body_text(obj) {
        out.insert("v".into(), Value::String(v));
    }
    match t {
        "note" => {
            let tone = first_string(obj, &["tone"])
                .and_then(normalize_tone)
                .or(tone_override);
            if let Some(tone) = tone {
                out.insert("tone".into(), Value::String(tone.to_string()));
            }
        }
        "code" => {
            if let Some(lang) = first_string(obj, &["lang", "language", "syntax"]) {
                out.insert(
                    "lang".into(),
                    Value::String(lang.chars().take(24).collect::<String>()),
                );
            }
        }
        _ => {}
    }
    Ok(())
}

fn normalize_tone(raw: &str) -> Option<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "info" | "information" | "neutral" => Some("info"),
        "ok" | "success" | "passed" | "good" => Some("ok"),
        "warn" | "warning" | "alert" => Some("warn"),
        "err" | "error" | "failed" | "danger" => Some("err"),
        _ => None,
    }
}

/// 正文取词：从 `v` / `text` / `content` / `body` / `value` / `message` / … 里取第一段非空文本。
fn extract_body_text(obj: &Map<String, Value>) -> Option<String> {
    for key in [
        "v", "text", "content", "body", "value", "message", "markdown", "md", "detail", "summary",
    ] {
        if let Some(v) = obj.get(key) {
            if let Some(t) = stringify_text(v) {
                return Some(t);
            }
        }
    }
    None
}

fn stringify_text(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => {
            let t = s.trim();
            if t.is_empty() {
                None
            } else {
                Some(t.to_string())
            }
        }
        Value::Number(_) | Value::Bool(_) => Some(v.to_string()),
        Value::Array(list) => {
            let lines: Vec<String> = list.iter().filter_map(stringify_text).collect();
            let joined = lines.join("\n");
            let joined = joined.trim();
            if joined.is_empty() {
                None
            } else {
                Some(joined.to_string())
            }
        }
        Value::Object(o) => {
            if o.is_empty() {
                None
            } else {
                extract_body_text(o).or_else(|| Some(v.to_string()))
            }
        }
        Value::Null => None,
    }
}

/// 归一化一个 `list` 条目：字符串与 `{v}` / `{text}` / `{content}` 都接受。
fn list_item(item: &Value) -> Option<Value> {
    match item {
        Value::String(s) => Some(Value::String(norm_text(s))),
        Value::Object(o) => extract_body_text(o).map(Value::String),
        _ => None,
    }
}

/// 归一化一个 `checks` 条目。字符串退化成「只有标签的检查项」：比整条丢掉更接近模型本意。
fn check_item(item: &Value) -> Option<Value> {
    match item {
        Value::Object(o) => {
            let label = first_string(o, &["label", "name", "title", "check", "test"])?;
            let mut m = json!({ "label": norm_text(label) });
            if let Some(v) = ["value", "result", "output", "actual"]
                .iter()
                .find_map(|k| o.get(*k))
            {
                m["value"] = json!(norm_text(&value_text(v)));
            }
            let ok = bool_of(o.get("ok"))
                .or_else(|| bool_of(o.get("passed")))
                .or_else(|| bool_of(o.get("pass")))
                .or_else(|| bool_of(o.get("success")))
                .or_else(|| first_string(o, &["status"]).and_then(parse_ok_str));
            if let Some(ok) = ok {
                m["ok"] = json!(ok);
            }
            if let Some(detail) = ["detail", "details", "log", "stderr"]
                .iter()
                .find_map(|k| o.get(*k))
            {
                let detail = norm_text(&value_text(detail));
                if !detail.is_empty() {
                    m["detail"] = json!(detail);
                }
            }
            Some(m)
        }
        Value::String(s) => Some(json!({ "label": norm_text(s) })),
        _ => None,
    }
}

fn bool_of(v: Option<&Value>) -> Option<bool> {
    match v? {
        Value::Bool(b) => Some(*b),
        Value::String(s) => parse_ok_str(s),
        Value::Number(n) => Some(n.as_i64().unwrap_or(1) != 0),
        _ => None,
    }
}

fn parse_ok_str(s: &str) -> Option<bool> {
    match s.trim().to_ascii_lowercase().as_str() {
        "true" | "ok" | "okay" | "pass" | "passed" | "success" | "yes" | "通过" | "成功" => {
            Some(true)
        }
        "false" | "fail" | "failed" | "error" | "no" | "未通过" | "失败" => Some(false),
        _ => None,
    }
}

/// 归一化一个 `files` 条目：字符串即路径；对象必须有 `path`（或 `file` / `filename`）。
fn file_item(item: &Value) -> Option<Value> {
    match item {
        Value::String(s) => Some(json!({ "path": norm_text(s) })),
        Value::Object(o) => {
            let path = first_string(o, &["path", "file", "filename", "name"])?;
            let mut m = json!({ "path": norm_text(path) });
            if let Some(n) = ["line", "start_line"]
                .iter()
                .find_map(|k| int_of(o.get(*k)))
            {
                m["line"] = json!(n);
            }
            if let Some(n) = ["add", "added", "additions"]
                .iter()
                .find_map(|k| int_of(o.get(*k)))
            {
                m["add"] = json!(n);
            }
            if let Some(n) = ["del", "deleted", "deletions"]
                .iter()
                .find_map(|k| int_of(o.get(*k)))
            {
                m["del"] = json!(n);
            }
            Some(m)
        }
        _ => None,
    }
}

fn int_of(v: Option<&Value>) -> Option<i64> {
    match v? {
        Value::Number(n) => n.as_i64(),
        Value::String(s) => s.trim().parse::<i64>().ok(),
        _ => None,
    }
}

/// 归一化一个 `kv` 条目：`{k, v}` / `{key, value}` / 紧凑两元素数组 `["k", "v"]`。
fn kv_item(item: &Value) -> Option<Value> {
    match item {
        Value::Array(pair) if pair.len() >= 2 => {
            let k = pair[0].as_str()?;
            Some(json!({
                "k": norm_text(k),
                "v": norm_text(&value_text(&pair[1])),
            }))
        }
        Value::Object(o) => {
            let k = first_string(o, &["k", "key", "name", "label"])?;
            let mut m = json!({ "k": norm_text(k) });
            if let Some(v) = ["v", "value", "val", "text"]
                .iter()
                .find_map(|key| o.get(*key))
            {
                m["v"] = json!(norm_text(&value_text(v)));
            }
            Some(m)
        }
        _ => None,
    }
}

/// 取 `items` 数组、逐项经 `f` 归一，写进 `out`。**不设条目数上限**。
fn take_items<F>(obj: &Map<String, Value>, out: &mut Map<String, Value>, f: F) -> Result<(), String>
where
    F: Fn(&Value) -> Option<Value>,
{
    let mut items = normalize_items(obj, &f)?;
    // 模型可能把单个条目直接写在块对象上（`{"t":"files","path":"a.rs"}` /
    // `{"t":"checks","label":"cargo test","ok":true}`）——没有 `items` 时把块自身
    // 当作单个条目；同理 `{"t":"list","v":"只有一条"}`。
    if items.is_empty() {
        if let Some(single) = f(&Value::Object(obj.clone())) {
            items.push(single);
        }
    }
    out.insert("items".into(), Value::Array(items));
    Ok(())
}

const ITEM_KEYS: &[&str] = &[
    "items", "entries", "list", "children", "values", "checks", "files", "rows",
];

fn items_source(obj: &Map<String, Value>) -> Option<&Value> {
    ITEM_KEYS
        .iter()
        .find_map(|k| obj.get(*k).filter(|v| !v.is_null()))
}

/// 归一化 `items` 数组：逐项走 `f`，`None` 表示该项形状不可用（跳过）。
fn normalize_items<F>(obj: &Map<String, Value>, f: &F) -> Result<Vec<Value>, String>
where
    F: Fn(&Value) -> Option<Value>,
{
    let Some(raw) = items_source(obj) else {
        return Ok(Vec::new());
    };
    match as_array_lenient(raw, "blocks[].items") {
        Ok(list) => Ok(list.iter().filter_map(f).collect()),
        Err(e) => {
            // 普通字符串当成单项（不是 JSON 文本，也不存在解析失败）。
            if let Value::String(s) = raw {
                let t = s.trim();
                if !t.is_empty() && !t.starts_with('[') && !t.starts_with('{') {
                    return Ok([Value::String(t.to_string())]
                        .iter()
                        .filter_map(f)
                        .collect());
                }
            }
            Err(format!(
                "{e}；items 要写成数组，例如 [\"条目一\", \"条目二\"]"
            ))
        }
    }
}

/// `table`：`head` 定列数，`rows` 与它对齐（**不丢整行**）。
fn take_table(obj: &Map<String, Value>, out: &mut Map<String, Value>) -> Result<(), String> {
    let head: Vec<Value> = match obj
        .get("head")
        .or(obj.get("headers"))
        .or(obj.get("columns"))
    {
        None | Some(Value::Null) => Vec::new(),
        Some(v) => lenient_cells(v, "blocks[].head")?
            .iter()
            .map(|c| Value::String(norm_text(&value_text(c))))
            .collect(),
    };
    let cols = head.len();
    let rows: Vec<Value> = match obj.get("rows").or(obj.get("data")) {
        None | Some(Value::Null) => Vec::new(),
        Some(v) => match as_array_lenient(v, "blocks[].rows") {
            Err(e) => {
                return Err(format!("{e}；rows 要写成二维数组，例如 [[\"a\",\"b\"]]"));
            }
            Ok(list) => list
                .iter()
                .map(|row| match row {
                    Value::Array(_) | Value::String(_) => {
                        let cells = as_array_lenient(row, "blocks[].rows[]")
                            .unwrap_or_else(|_| vec![Value::String(norm_text(&value_text(row)))]);
                        Value::Array(
                            cells
                                .iter()
                                .take(if cols > 0 { cols } else { usize::MAX })
                                .map(|c| Value::String(norm_text(&value_text(c))))
                                .collect(),
                        )
                    }
                    Value::Object(o) if cols > 0 => Value::Array(
                        head.iter()
                            .map(|h| {
                                let key = h.as_str().unwrap_or_default();
                                Value::String(norm_text(&value_text(
                                    o.get(key).unwrap_or(&Value::Null),
                                )))
                            })
                            .collect(),
                    ),
                    other => Value::Array(vec![Value::String(norm_text(&value_text(other)))]),
                })
                .collect(),
        },
    };
    out.insert("head".into(), Value::Array(head));
    out.insert("rows".into(), Value::Array(rows));
    Ok(())
}

fn lenient_cells(v: &Value, label: &str) -> Result<Vec<Value>, String> {
    match as_array_lenient(v, label) {
        Ok(list) => Ok(list),
        Err(e) => match v {
            Value::String(s)
                if !s.trim().is_empty()
                    && !s.trim().starts_with('[')
                    && !s.trim().starts_with('{') =>
            {
                Ok(vec![Value::String(s.clone())])
            }
            _ => Err(e),
        },
    }
}

/// 未知 `t`：`v` / `items` / 表格字段原样保留（去首尾空白，不限长度），前端降级渲染。
fn take_unknown(obj: &Map<String, Value>, out: &mut Map<String, Value>) -> Result<(), String> {
    if let Some(v) = extract_body_text(obj) {
        out.insert("v".into(), Value::String(v));
    }
    let is_table_like = obj.get("head").is_some()
        || obj.get("headers").is_some()
        || obj.get("columns").is_some()
        || obj.get("rows").is_some();
    if is_table_like {
        take_table(obj, out)?;
        return Ok(());
    }
    if let Some(raw) = items_source(obj) {
        let list = match as_array_lenient(raw, "blocks[].items") {
            Ok(list) => list,
            Err(e) => match raw {
                Value::String(s)
                    if !s.trim().is_empty()
                        && !s.trim().starts_with('[')
                        && !s.trim().starts_with('{') =>
                {
                    vec![Value::String(s.clone())]
                }
                _ => return Err(e),
            },
        };
        let items = list
            .iter()
            .map(|item| match item {
                Value::String(s) => Value::String(norm_text(s)),
                other => other.clone(),
            })
            .collect::<Vec<_>>();
        out.insert("items".into(), Value::Array(items));
    }
    Ok(())
}

fn value_text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// 条目/单元格文本的**唯一**归一：去首尾空白，**不截断**。
fn norm_text(s: &str) -> String {
    s.trim().to_string()
}

#[cfg(test)]
mod tests;
