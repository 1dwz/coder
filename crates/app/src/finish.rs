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
//! ## 唯一一种形状：`{status, blocks}`
//!
//! - **没有 summary**（2026-11 操作者要求删除）：一段摘要既不是正文、又要与结论卡
//!   其它部分抢位置，读起来是「结论被浓缩成了口号」。`blocks` 的第一块就是用户
//!   读到的开头，模型要说的全都在这里。
//! - `status` 在**外层**（`done | partial | blocked`）。它写在 `report.status` 里的
//!   旧习惯仍然能救（见 [`take_status`]）：搬上去不丢信息；两处冲突才报错。
//! - `blocks` 是一个**有序的块数组**，每块 `t` 是渲染器名
//!   （`text/list/checks/files/kv/table/code/md/note`）。这是模型要遵守的 DSL：
//!   自由度是「组合哪些块、按什么顺序」，不是「发明新语法」。
//!   没有「标题」层：每块自带可选 `title`，长文用 `md` / `text` 块承载小节。
//! - **`files` 块不归模型写**：改动量是可测量的事实（写类工具执行前后的文件对比），
//!   由宿主在交付时装配（[`apply_system_files_block`] + `crate::file_edits`）。模型即便
//!   写了一块，也会被权威读数整块替换——模型看不到真实行数，它的数字只能是估算。
//!
//! `report` 包装层已删除（2026-11）：它只套着一层 `blocks`，模型每轮都要多记一层层级，
//! 而落在 `report` 里的 `status` 恰恰是最常见的失败。现在 `blocks` 直接在外层。
//!
//! **整份都没内容**的结论会被拒：空块本身保留（带 `title` 的空分组是有意的），但
//! `{"blocks":[{"t":"text"}]}` 这样渲染出来一个像素都没有的卡不算交付（见
//! [`has_visible_content`]）。「至少有一块」与「至少有一块带内容」是两条判据。
//!
//! **历史数据**（v1 的 HTML 串、v2 的 `sections`、v3 的 `report.blocks`）在读取侧只做
//! 兼容识别，不迁移线上 `messages.tool_result`：改写风险高于收益。今天的新调用只接受
//! 上面的形状，旧字段传进来会得到明确报错与改写指引。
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

/// 结果形状版本。4 = `{status, blocks}`（无 summary、无 report 包装）；
/// 3 及更早是 `{summary, status, report:{blocks}}`，读侧兼容。
pub const CONTRACT_VERSION: u64 = 4;

/// 结论 `status` 的合法取值（在**外层**）。
pub const STATUSES: [&str; 3] = ["done", "partial", "blocked"];

/// 报错文案专用的最小完整形状。
///
/// **不再用于工具描述**（2026-11）：描述教的是九行块词汇表 + 可照抄示例，
/// 一份「只有 md 一块」的最小形状会让模型把结论写成一句话。两处各写一份形状会漂移，
/// 所以这一份只服务报错；`parse_finish` 的每条错误都带它。
pub const SHAPE_HINT: &str =
    r#"{"status": "done", "blocks": [{"t": "md", "v": "结论正文（Markdown）"}]}"#;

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
    "必填两项，都在外层：status（done | partial | blocked）与 blocks（非空数组）。\n\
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
     checks / files / kv 写对象（字段见上）。\n\
     **blocks 直接写成 JSON 数组**：不要再把它包成字符串，也不要只写一个块对象。"
}

/// The structured schema for the `blocks` array.
///
/// Every field of the nine block types lives in the same block object (not `oneOf`): the
/// model can see at a glance which `t` values exist and which keys each one takes, while the
/// `t` enum already pins the legal values. The real shape check is `normalize_block`, which
/// dispatches on `t`; this schema only has to be readable to the model.
pub fn blocks_schema() -> crate::tool_schema::Schema {
    use crate::tool_schema::{any, array, enum_str, object, string};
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
                "list：字符串数组（[\"a\",\"b\"]）；checks：{label, value?, ok?}；files：**由宿主按真实工具改动生成，不要自己写**；kv：{k, v}",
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
     调用它，本轮才正常收尾；只输出正文、不调用它，任务会继续。\n\
     已交付完整结果、简单问答、或确实无法继续时才调用；还有未完成的查证 / 编码 / 测试 / 关联改动时不要调用。";

/// Example 1 — a plain answer. Kept tiny so the model sees the floor, not the ceiling.
const EXAMPLE_PLAIN: &str = "示例 1（简单问答）：\n\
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
     - **交付走 blocks**：需要用户读到的内容写在 blocks 里；你在正文里写的散文只作过程中的说明\
     （读到什么、下一步打算怎么做）。同一段话不要在正文与 blocks 里重复——那会让用户把同一段话读两遍。\n\
     - 只用上面列出的字段；不要发明新的键或新的嵌套层。";

/// 工具定义的**唯一**入口。
///
/// 名字带 `_def` 是本仓的既有约定（`todo::tool_def_def` / `commands::tool_def_def` …，
/// `tool_assembly` / `routes/catalog` / `protocol_tools` 三处按同一张表装配）；
/// 这里曾同时有 `tool_def()` 与 `tool_def_def()` 两个等价入口，纯历史遗留。
pub fn tool_def_def() -> crate::contracts::ToolDef {
    use crate::tool_schema::{enum_str, params_object};
    let description = [
        PURPOSE,
        report_contract(),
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
                enum_str(&STATUSES).desc("done | partial | blocked。最外层必填"),
                true,
            ),
            (
                "blocks",
                blocks_schema().desc("结构化结论块，最外层，与 status 平级；第一块是开头"),
                true,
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
    /// `done | partial | blocked`，来自外层（见 [`take_status`]）。
    pub status: String,
    pub report: Report,
}

/// 解析并校验参数，返回可直接回填的结构化结果。
pub fn execute(args: &Value) -> Value {
    match parse_finish(args) {
        // 成功形状用字面量写死（不用 Map 逐个 insert）：frontend/gates/finishBlockContract.test.mjs
        // 直接解析本文件的 BLOCK_TYPES，与前端 FinishCard.tsx::BLOCK_RENDERERS 逐项比对。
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

/// `finish_task` 的完整解析入口。
///
/// # 为什么错误文案要带**完整可照抄的外层结构**
///
/// 线上实测（2026-10-30）：本会话 11 次 `finish_task` 调用有 5 次被拒（45%），
/// 全部是「必填项漏写 / 放错层级」而非内容错误。说明齐全、schema 正确，模型照样漏——
/// 因为它是在写一份嵌套 JSON，缺的是一次可以照着看的完整形状。所以错误文案把
/// 外层形状整份给出来：代价是错误串长几十字，收益是模型重试一次就能改对。
pub fn parse_finish(args: &Value) -> Result<ParsedFinish, String> {
    let Some(obj) = args.as_object() else {
        return Err(format!("参数必须是对象。正确形状：{SHAPE_HINT}"));
    };
    // 已删除的字段给出**明确的改写指引**，而不是让模型对着「未知字段」猜。
    // 静默忽略最糟：模型会以为写对了，用户看到一张少了开头（或整张空）的卡。
    if obj.contains_key("summary") {
        return Err(format!(
            "summary 已删除：结论不再有一句摘要，把要说的内容直接写进 blocks。\
             正确形状：{SHAPE_HINT}"
        ));
    }
    // `report` 包装层已删除，但模型写进去的 `blocks` 是**交付物本身**——救它，不丢。
    //
    // 带 `summary` 的调用在上面已被拒（v3 的完整形状**就是**带 summary 的那种），所以能
    // 走到这里的 `report` 只可能是「v3 去掉 summary」的形态；两处 `blocks` 同时出现属层级
    // 歧义，不猜。
    let (blocks_value, inner_status) = match obj.get("report") {
        None | Some(Value::Null) => (obj.get("blocks").cloned(), None),
        Some(report) => {
            if obj.contains_key("blocks") {
                return Err(format!(
                    "blocks 与 report 不能同时出现（report 包装层已删除）。\
                     只保留外层 blocks。正确形状：{SHAPE_HINT}"
                ));
            }
            // 内层的三种情形必须走不同的报错，不能一律折成「缺 blocks」：
            // - **没写**（或 `null`）→ 缺 blocks（`blocks: null` 与没写同义）；
            // - **空数组** → 「至少要有一块」——折成「缺块」会让 `{report:{blocks:[]}}`
            //   被当成「一个字都没写」，模型据此以为层级对了，只是内容没送到；
            // - **非数组**（字符串 / 数字 / 对象）→ 「必须是数组」。静默吞掉它曾让
            //   `{report:{blocks:"x"}}` 报「缺 blocks」，模型照着改也改不到点上。
            let (cleaned, status) = take_status(report);
            let nested = match &cleaned {
                Value::Object(o) => match o.get("blocks") {
                    None | Some(Value::Null) => None,
                    Some(v) => Some(v.clone()),
                },
                _ => None,
            };
            (nested, status)
        }
    };
    // `status` 只有两处来源：外层（唯一合法位置）与 `report.status`（旧层级的救援）。
    //
    // 旧实现三处读取同一个字段（`take_status` 的顶层参数 / 它的返回值 / 外层再兜一次），
    // 于是「哪个位置赢」有三个各自演进的判据；这里收成一次比较。
    let outer_status = obj
        .get("status")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string());
    let status = match (outer_status, inner_status) {
        // 两处不一致时报错，不静默二选一：用户会看到一张标签错误的卡。
        (Some(a), Some(b)) if a != b => {
            return Err(format!(
                "status 两处不一致（外层 status={a:?}，report.status={b:?}）；\
                 只保留外层那个，请删掉 report 里的"
            ))
        }
        (Some(a), _) => a,
        (None, Some(b)) => b,
        (None, None) => {
            return Err(format!(
                "缺 status。它必须在**最外层**（不要埋进 report）。正确形状：{SHAPE_HINT}"
            ))
        }
    };
    validate_status(&status)?;
    let blocks_value = blocks_value.ok_or_else(|| {
        format!("缺 blocks。它必须在**最外层**，与 status 平级。正确形状：{SHAPE_HINT}")
    })?;
    let report = validate_blocks(&blocks_value)?;
    if report.blocks.is_empty() {
        return Err(format!(
            "blocks 不能为空：结论至少要有一块（例如 {{\"t\":\"md\",\"v\":\"结论正文\"}}）。\
             正确形状：{SHAPE_HINT}"
        ));
    }
    // 「空块保留」与「至少要有一块」曾经互相抵消：`{status:"done","blocks":[{"t":"text"}]}`
    // 会被判成功——任务正常结束，结论卡上**一个像素都没有**，日志一切正常。
    //
    // 空块本身仍然保留（它们是有意的分组标题，见 [`normalize_block`]），但**整份都没有
    // 可见内容**不算交付，必须让模型重写一次。
    if !report.blocks.iter().any(has_visible_content) {
        return Err(format!(
            "blocks 里的块都没有内容（正文 / 条目 / 表头 / 行全空），会渲染成一张空白卡片。\
             至少写一块带内容的块（例如 {{\"t\":\"md\",\"v\":\"结论正文\"}}）。\
             正确形状：{SHAPE_HINT}"
        ));
    }
    Ok(ParsedFinish { status, report })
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

/// 从 `report` 里剥出 `status`（v3 的旧层级），其余字段**原样保留**。
///
/// 真实缺陷（2026-10-29 / 2026-11 两次复盘）：`finish_task` 的失败几乎全是一个字段
/// 放错层级 —— `status` 该与外层平级，模型有时把它塞进 `report`。而 `status` 是
/// **已经表达过的语义**（`done`），不存在猜意图的问题，所以救。
///
/// 三条边界，都不得越：
/// 1. **只搬 `status`，不搬其他任何字段**；
/// 2. 内外两处冲突的判定**不在这里**——那需要同时看到两处，落在 [`parse_finish`] 一处
///    （本函数只回答「report 里写了什么」）；
/// 3. `report` 本身不是对象时原样返回，留给 [`validate_blocks`] 报它该报的错——否则
///    `report` 写成字符串时，模型看到的会是「缺 blocks」，与真实位置不符。
fn take_status(report_value: &Value) -> (Value, Option<String>) {
    let Some(inner) = report_value.as_object() else {
        return (report_value.clone(), None);
    };
    let nested = inner
        .get("status")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string());
    let mut cleaned = inner.clone();
    cleaned.remove("status");
    (Value::Object(cleaned), nested)
}

/// 校验 `status` 取值（拼错就报错，不猜）。
pub fn validate_status(status: &str) -> Result<(), String> {
    if STATUSES.contains(&status) {
        return Ok(());
    }
    Err(format!(
        "status 只接受 done/partial/blocked，收到 {status:?}"
    ))
}

/// 校验 `blocks` 数组。**唯一校验点**，只服务 [`parse_finish`]（`status` 由它先取出并
/// [`validate_status`]）：模块外没有任何调用点，`pub` 只会诱人在这里加第二份校验。
///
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
    let list = match as_array_lenient(v) {
        Some(list) => {
            if !v.is_array() {
                tracing::warn!(
                    kind = if v.is_string() { "string" } else { "object" },
                    "finish_task 的 blocks 不是一个数组（模型把 JSON 写成了字符串/单块），已在本地按容忍规则解开"
                );
            }
            list
        }
        None if v.is_null() => return Err("blocks 不能为空数组或 null".into()),
        // 解不出来就报原本那条错：**把乱码当内容**比让模型重写一次坏得多。
        None => return Err("blocks 必须是数组（每个块是 {t, …}）".into()),
    };
    let mut blocks: Vec<Value> = Vec::with_capacity(list.len());
    for raw in &list {
        blocks.push(normalize_block(raw)?);
    }
    Ok(Report { blocks })
}

/// 把「被当成字符串又塞回来的 JSON」解开（最多两层）。
///
/// 只在**能解析成 JSON** 时才替换；解析失败原样返回，让调用方报它本来该报的错。
/// 两层是上限：`"\"[…]\""` → `"[…]"` → `[…]`，再多就不是抖动而是另一回事了。
fn unescape_json(v: &Value) -> Value {
    let mut cur = v.clone();
    for _ in 0..2 {
        let Value::String(s) = &cur else { break };
        let Ok(parsed) = serde_json::from_str::<Value>(s.trim()) else {
            break;
        };
        cur = parsed;
    }
    cur
}

/// 宽容取数组：解一层字符串化 JSON，并把「单个对象」当成只有一个元素。
///
/// 返回 `None` 表示**确实不是数组**（数字 / 布尔 / 解不开的字符串），由调用方报错——
/// 「宽容」只能宽到「形状抖动」为止，不得宽到「猜模型的意图」。
fn as_array_lenient(v: &Value) -> Option<Vec<Value>> {
    match unescape_json(v) {
        Value::Array(list) => Some(list),
        obj @ Value::Object(_) => Some(vec![obj]),
        _ => None,
    }
}

/// 归一化单个块：`t` 必填非空；其余字段按 `t` 分派。
///
/// **只判形状，不判长度，也不判「有没有内容」**：把「看起来为空」的块静默丢掉曾是
/// 一次真实缺陷（正常长度的正文块被当空块丢掉，九块只剩五块），所以这里没有第二个
/// 布尔返回值。
fn normalize_block(raw: &Value) -> Result<Value, String> {
    let obj = raw
        .as_object()
        .ok_or_else(|| "blocks 的每一项必须是对象 {t, …}".to_string())?;
    let t = obj
        .get("t")
        .and_then(|s| s.as_str())
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            "blocks[].t 必填（text|list|checks|files|kv|table|code|md|note）".to_string()
        })?;
    let mut out = Map::new();
    out.insert("t".into(), Value::String(t.to_string()));
    if let Some(title) = obj.get("title").and_then(|s| s.as_str()) {
        let title = title.trim();
        if !title.is_empty() {
            out.insert("title".into(), Value::String(title.to_string()));
        }
    }
    // 未知 t：正文/条目原样保留（前端降级渲染），不让模型为猜枚举反复重试。
    match t {
        "text" | "note" | "code" | "md" => take_text_block(obj, t, &mut out)?,
        "list" => take_items(obj, &mut out, list_item)?,
        "checks" => take_items(obj, &mut out, check_item)?,
        "files" => take_items(obj, &mut out, file_item)?,
        "kv" => take_items(obj, &mut out, kv_item)?,
        "table" => take_table(obj, &mut out)?,
        _ => take_unknown(obj, &mut out)?,
    }
    Ok(Value::Object(out))
}

/// `text` / `note` / `code` / `md`：段落或长正文，**一律不限字数**。
///
/// 四种块只差一个附属字段（`note` 的 `tone`、`code` 的 `lang`），取正文的逻辑完全相同；
/// 分成 `take_text_like` / `take_long_like` 两份时它们各自演进，`note` 曾因此漏掉
/// `v` 的容错。附属字段在这里逐档处理，正文只有一条路径。
fn take_text_block(
    obj: &Map<String, Value>,
    t: &str,
    out: &mut Map<String, Value>,
) -> Result<(), String> {
    if let Some(v) = opt_text(obj, "v")? {
        out.insert("v".into(), Value::String(v));
    }
    match t {
        "note" => {
            // 语气是**封闭枚举**：拼错的 tone 会让 `note` 落回 info 色（前端按缺省处理），
            // 与用户以为的警示色不符，所以不在枚举里就不写。
            let tone = obj
                .get("tone")
                .and_then(|s| s.as_str())
                .map(|s| s.trim())
                .filter(|s| NOTE_TONES.contains(s));
            if let Some(tone) = tone {
                out.insert("tone".into(), Value::String(tone.to_string()));
            }
        }
        "code" => {
            if let Some(lang) = obj.get("lang").and_then(|s| s.as_str()) {
                let lang = lang.trim();
                if !lang.is_empty() {
                    out.insert(
                        "lang".into(),
                        Value::String(lang.chars().take(24).collect::<String>()),
                    );
                }
            }
        }
        _ => {}
    }
    Ok(())
}

/// 归一化一个 `list` 条目：字符串与 `{v}` / `{text}` 都接受。
fn list_item(item: &Value) -> Option<Value> {
    match item {
        Value::String(s) => Some(Value::String(norm_text(s))),
        // 对象形态也接受 `{v: "…"}`：模型偶尔会把条目规整成对象。
        Value::Object(o) => o
            .get("v")
            .or_else(|| o.get("text"))
            .and_then(|x| x.as_str())
            .map(|s| Value::String(norm_text(s))),
        _ => None,
    }
}

/// 归一化一个 `checks` 条目。字符串退化成「只有标签的检查项」：比整条丢掉更接近模型本意。
fn check_item(item: &Value) -> Option<Value> {
    match item {
        Value::Object(o) => {
            let label = o.get("label").and_then(|s| s.as_str())?;
            let mut m = json!({ "label": norm_text(label) });
            if let Some(v) = o.get("value") {
                m["value"] = json!(norm_text(&value_text(v)));
            }
            if let Some(ok) = o.get("ok").and_then(|b| b.as_bool()) {
                m["ok"] = json!(ok);
            }
            Some(m)
        }
        Value::String(s) => Some(json!({ "label": norm_text(s) })),
        _ => None,
    }
}

/// 归一化一个 `files` 条目：字符串即路径；对象必须有 `path`。
fn file_item(item: &Value) -> Option<Value> {
    match item {
        Value::String(s) => Some(json!({ "path": norm_text(s) })),
        Value::Object(o) => {
            let path = o.get("path").and_then(|s| s.as_str())?;
            let mut m = json!({ "path": norm_text(path) });
            for key in ["line", "add", "del"] {
                if let Some(n) = o.get(key).and_then(|v| v.as_i64()) {
                    m[key] = json!(n);
                }
            }
            Some(m)
        }
        _ => None,
    }
}

/// 归一化一个 `kv` 条目。两种形态：`{k, v}` 与紧凑的两元素数组 `["k", "v"]`。
///
/// 两元素数组必须支持（旧实现有，删 summary 的那次改动里被误删）：`normalize_items` 用
/// `filter_map` 逐项过滤，`None` 就是**整条静默消失**——`ok:true`、卡片上少一行读数、
/// 没有任何日志与报错。而它恰是模型最常写的紧凑形态。
///
/// 反向对照：`finish/tests.rs::条目的容错形态都被接受` 里有 `["内存峰值", "312 MB"]`，
/// 去掉本分支即红。
fn kv_item(item: &Value) -> Option<Value> {
    match item {
        Value::Array(pair) if pair.len() == 2 => {
            let k = pair[0].as_str()?;
            Some(json!({
                "k": norm_text(k),
                "v": norm_text(&value_text(&pair[1])),
            }))
        }
        Value::Object(o) => {
            let k = o.get("k").and_then(|s| s.as_str())?;
            let mut m = json!({ "k": norm_text(k) });
            if let Some(v) = o.get("v").or_else(|| o.get("value")) {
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
    let items = normalize_items(obj, f)?;
    out.insert("items".into(), Value::Array(items));
    Ok(())
}

/// `table`：`head` 定列数，`rows` 与它对齐（**不丢整行**）。
fn take_table(obj: &Map<String, Value>, out: &mut Map<String, Value>) -> Result<(), String> {
    let head: Vec<Value> = match obj.get("head") {
        None | Some(Value::Null) => Vec::new(),
        Some(v) => match as_array_lenient(v) {
            Some(list) => list
                .iter()
                .map(|c| Value::String(norm_text(&value_text(c))))
                .collect(),
            None => return Err("blocks[].head 必须是字符串数组".into()),
        },
    };
    let cols = head.len();
    let rows: Vec<Value> = match obj.get("rows") {
        None | Some(Value::Null) => Vec::new(),
        Some(v) => match as_array_lenient(v) {
            None => return Err("blocks[].rows 必须是二维数组".into()),
            Some(list) => list
                .iter()
                .map(|row| match row {
                    // 行本身也可能是字符串化的一维数组（同一个抖动）。
                    Value::Array(_) | Value::String(_) => {
                        let cells = as_array_lenient(row)
                            .unwrap_or_else(|| vec![Value::String(norm_text(&value_text(row)))]);
                        Value::Array(
                            cells
                                .iter()
                                .take(if cols > 0 { cols } else { usize::MAX })
                                .map(|c| Value::String(norm_text(&value_text(c))))
                                .collect(),
                        )
                    }
                    // 单值行：当作单列表格，避免整行被丢。
                    other => Value::Array(vec![Value::String(norm_text(&value_text(other)))]),
                })
                .collect(),
        },
    };
    out.insert("head".into(), Value::Array(head));
    out.insert("rows".into(), Value::Array(rows));
    Ok(())
}

/// 未知 `t`：`v` / `items` 原样保留（去首尾空白，不限长度），前端降级渲染。
fn take_unknown(obj: &Map<String, Value>, out: &mut Map<String, Value>) -> Result<(), String> {
    if let Some(v) = opt_text(obj, "v")? {
        out.insert("v".into(), Value::String(v));
    }
    if let Some(Value::Array(list)) = obj.get("items") {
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

/// 取可选文本字段：**只去首尾空白，不截断**。空串/NULL 视为「没写」。
fn opt_text(obj: &Map<String, Value>, key: &str) -> Result<Option<String>, String> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => {
            let t = s.trim();
            if t.is_empty() {
                return Ok(None);
            }
            Ok(Some(t.to_string()))
        }
        // 数字/布尔当成文本：`{t:"text", v:42}` 是模型常写的形态，
        // 报错只会白费一轮请求，而它想说的就是「42」。
        Some(other) => Ok(Some(norm_text(&value_text(other)))),
    }
}

/// 归一化 `items` 数组：逐项走 `f`，`None` 表示该项形状不可用（跳过）。
fn normalize_items<F>(obj: &Map<String, Value>, f: F) -> Result<Vec<Value>, String>
where
    F: Fn(&Value) -> Option<Value>,
{
    match obj.get("items") {
        None | Some(Value::Null) => Ok(Vec::new()),
        // 与 `blocks` 同一类抖动：`items` 整段写成转义过的 JSON 文本。
        Some(v) => match as_array_lenient(v) {
            Some(list) => Ok(list.iter().filter_map(&f).collect()),
            None => Err("blocks[].items 必须是数组".into()),
        },
    }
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
