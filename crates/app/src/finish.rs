//! 内置工具 `finish_task`：模型显式声明「本轮任务可以结束」。
//! 旧行为：一轮既无工具调用又有正文，循环就把这段正文当最终回答并 `done`。
//! 模型常在开场白、中途总结或「下一步打算」处停下来，任务因此无故结束。
//!
//! 现行为：只有调用本工具才允许正常收尾。未调用时循环把正文留在上下文并
//! 追问一次，要求它继续干活或显式 finish。
//!
//! 本模块只定义 schema、解析与校验；真正的「结束循环」发生在 `agent::run_exec`，
//! 因为那是唯一知道任务生命周期的地方。这里返回的 JSON 只作为 tool 结果回填。
//!
//! ## v3：块列表（blocks），**唯一**一种形状（2026-10-28）
//!
//! 三版协议的历史与为什么收敛成一份：
//! - v1 让模型把结论写成 HTML body，于是本模块长出标签配平、边界回退、样式剥离
//!   一整层 HTML 规范化（旧 `normalize_body_html` 约 350 行），前端还得再写一套
//!   截断判定兜底。两端都在为「把结构化数据塞进 HTML 字符串」付利息。
//! - v2 换成 `{status, sections[], md}`：解决了注入面，但**表达力只有五个固定抽屉**
//!   （`did/check/files/gap/next`）。实测本机 5 张真实卡片：同一张出现两个
//!   `k:"did"`（模型想分两组，只能靠 `title` 硬凑）、`files` 撑到 18/20 条、
//!   表格与命令输出只能塞进 `check.value` 当字符串、`md` 用 `<pre>` 原样显示
//!   导致 `#` 与 `|` 露出来。
//! - v3 把结论定义成**有序块列表**：`{summary, status, report: {blocks[]}}`。
//!   每块 `t` 是渲染器名（`text/list/checks/files/kv/table/code/md/note`），字段随 `t` 而定。
//!   模型的自由度是「组合哪些块、按什么顺序」，不是「发明新语法」。
//!
//! **status 在外层**（2026-11 操作者要求）：它与 `summary` 平级，`report` 只剩 `blocks`。
//! 之前 `status` 埋在 `report` 里，模型把两个必填项一个放外层一个放内层，实测 13 次
//! `finish_*` 里 3 次就因为这个层级错位被拒。写错层仍然能救（见
//! [`take_status`]）：把 `report.status` 提到外层，两处冲突才报错。
//!
//! **只有这一种形状**：`sections` 与顶层 `md` 已删除，传进来会得到明确的
//! `ok:false` 与改写指引，而不是被静默拼接。**顶层 `blocks` 同属此列**（见
//! [`reject_floating_blocks`]）：它在 2026-11 之前是被静默丢弃的——`report:{}` 合法、
//! `blocks` 又可缺省，于是「成功但零块」，用户看到只有一行 summary 的卡。
//! 历史数据（v1 的 HTML 串、v2 的 `sections`）在读取侧不走专门分支——前端只认 blocks，认不出时退回 `summary`
//! 一行 + 一条「旧版格式」说明。这样做是有意的：迁移脚本要改写线上 `messages.tool_result`，
//! 风险高于收益，而旧卡原本也只显示纯文本摘要。
//!
//! 唯一校验点是 [`validate_report`]，`finish_task` 使用。

use serde_json::{json, Map, Value};

pub const TOOL_NAME: &str = "finish_task";

/// 结果形状版本。缺失或非 3 一律按历史数据处理（读侧只用 `summary` 兜底）。
pub const CONTRACT_VERSION: u64 = 3;

// ## 结论卡不截断（2026-11 操作者要求，勿把上限加回来）
//
// 这里曾有一整套长度上限：summary 120 字、块 12、每块条目 20、条目/单元格 200 字、
// `text`/`note` 2000 字、`md`/`code` 4000 字、表 8 列、整份 report 6000 字；
// 超限就硬切并置 `truncated:true`（前端挂一个「已截断」徽标）。实测代价很具体：
// 一次 2567 字的正常报告里，314 字的 `text` 正文被切在第 200 字，句子从中间断开、
// 后半句整段消失——而那次截断离 6000 的总预算还差得远，**没换来任何体积保护，
// 只丢了内容**。用户看到的是「结论说到一半没了」，而切点由常量决定、与信息重要性无关。
//
// 结论卡是**交付物本身**，不是过程日志：它的完整性优先于体积。因此本模块只做
// **形状校验**（拒绝已删除的旧形状、拒绝 HTML headline、按 `t` 归一字段），
// 不做任何长度裁剪。体积由模型自己的输出上限（max_tokens）与上下文压缩兜底；
// `agent::tool_names::cap_tool_result_text` 对 `finish_task` 也放行——否则 512KB 的字节
// 上限会把结论 JSON 切半，前端解析不出来，卡片会**静默消失**退回一行工具结果。

/// 结论 `status` 的合法取值（与 `summary` 平级，在**外层**）。
pub const STATUSES: [&str; 3] = ["done", "partial", "blocked"];

/// 一次可以照抄的**完整外层形状**（错误文案与工具描述共用同一份）。
///
/// 为什么单独成常量而不是在两处各写一遍：线上实测（2026-10-30）11 次调用里
/// 5 次因「必填项漏写」被拒，而字段说明与 JSON Schema 的 `required` 都是齐的——
/// 模型缺的不是「哪个字段必填」，而是一份能照着摆层级的完整结构。
/// 两处各写一份必然漂移，漂移的表现是「描述里是这形状、报错里是那形状」。
pub const SHAPE_HINT: &str = r#"{"summary": "一句话结论", "status": "done", "report": {"blocks": [{"t": "text", "v": "正文"}]}}"#;

/// `note` 块允许的语气。
pub const NOTE_TONES: [&str; 4] = ["info", "ok", "warn", "err"];

/// 块类型白名单。顺序即**推荐书写顺序**（前端不做重排，原样按数组渲染）。
///
/// 未知 `t` 不报错（放行、前端降级成文本），理由与 v2 的未知 `k` 相同：报错会让
/// 模型为了「猜枚举」反复重试，而重试一次就是一轮 LLM 请求。
pub const BLOCK_TYPES: [&str; 9] = [
    "text", "list", "checks", "files", "kv", "table", "code", "md", "note",
];

/// 报告的结构契约（`finish_task` 唯一一份）。
///
/// 为什么要写成常量而不是在 description 里手写：工具描述里的枚举/必填一旦与校验
/// 各写一份，必然漂移；漂移的症状是「模型按描述写、校验却拒收」。
pub fn report_contract() -> &'static str {
    "summary：必填，一句话结论（纯文本，不要写 HTML/Markdown）。\n\
     status：必填，与 summary 平级（在**外层**，不要写进 report）：done | partial | blocked。\n\
     report.blocks：块数组，按顺序渲染（**只放在 report 里**——写在顶层会被整份拒收）。每块 t 取下列之一：\n\
      · text   {t, v}                    一段正文（支持行内 `code` 与 **粗体**）\n\
      · list   {t, title?, items[]}      条目列表（items 为字符串）\n\
      · checks {t, title?, items[]}      验证/检查项，item 为 {label, value?, ok?}\n\
      · files  {t, title?, items[]}      改动文件，item 为 {path, line?, add?, del?}\n\
      · kv     {t, title?, items[]}      读数/指标，item 为 {k, v}\n\
      · table  {t, title?, head[], rows[][]}  表格（head 为列名，rows 为二维字符串）\n\
      · code   {t, title?, lang?, v}     命令输出/代码块\n\
      · md     {t, title?, v}           Markdown 正文（**不折叠**；title 渲成小节标题）\n\
      · note   {t, tone?, v}             提示条（tone: info|ok|warn|err）\n\
     结论卡不截断：宿主不会裁剪任何正文/条目（无字数上限），长度按信息密度自行决定——
     该展开的写全，不要为凑长度注水。\n\
     按内容需要组合块，不要把同一份结论写两遍。"
}

/// `report` 的 JSON Schema（与 [`report_contract`] 逐条对应）。
///
/// 为什么把九种块的字段都摊在同一个 block 对象里（而不是 oneOf）：模型据此能一眼看到
/// 「有哪九个 `t`、各自该写哪些键」，而 `t` 的 enum 已经框死了合法取值；真正的形状
/// 校验在 [`normalize_block`]，那里按 `t` 分派。JSON Schema 在此只承担「让模型看懂」。
pub fn report_schema() -> crate::tool_schema::Schema {
    use crate::tool_schema::{array, bool_, enum_str, int, object, string};
    object(&[(
        "blocks",
        array(object(&[
            (
                "t",
                enum_str(&BLOCK_TYPES).desc(
                    "块类型：text | list | checks | files | kv | table | code | md | note",
                ),
                true,
            ),
            ("title", string().desc("块标题（可选）"), false),
            ("v", string().desc("text/note/code/md 的正文"), false),
            (
                "items",
                array(object(&[
                    ("v", string().desc("list 条目的文本 / kv 的值"), false),
                    ("label", string().desc("checks 的标签"), false),
                    ("value", string().desc("checks 的读数或结论"), false),
                    ("ok", bool_().desc("checks 是否通过"), false),
                    ("path", string().desc("files 的路径（相对工作区）"), false),
                    ("line", int().desc("files 的行号（可选，点开预览时定位到这一行）"), false),
                    ("add", int().desc("files 新增行数"), false),
                    ("del", int().desc("files 删除行数"), false),
                    ("k", string().desc("kv 的键"), false),
                ]))
                .desc(
                    "list 为字符串数组；checks 为 {label, value?, ok?}；files 为 {path, line?, add?, del?}；kv 为 {k, v}",
                ),
                false,
            ),
            ("head", array(string()).desc("table 的列名"), false),
            ("rows", array(array(string())).desc("table 的数据行（每行与 head 等长）"), false),
            ("lang", string().desc("code 的语言标记（可选）"), false),
            ("tone", enum_str(&NOTE_TONES).desc("note 的语气"), false),
        ]))
        .desc("块数组，按数组顺序渲染"),
        false,
    )])
    .desc("结构化结论：{blocks[]}")
}

pub fn tool_def() -> common::ToolDef {
    use crate::tool_schema::{enum_str, params_object, string};
    common::ToolDef {
        name: TOOL_NAME.into(),
        description: format!(
            "结束当前任务。只有调用本工具后会话才会正常收尾；\
             只输出正文、不调用本工具时任务会继续。\
             已交付完整结果、简单问答或确实无法继续时才调用；\
             还有未完成的查证/编码/测试/关联改动时禁止调用。\
             正文里只写简短的过场话：本轮正文会被折叠成一行「过程叙述」（用户仍可展开），\
             不要把 summary 在正文里再说一遍。\n\n\
             ## 必填三项，都在**外层**（缺一个就会被整份拒收）\n\
             - `summary`：一句话纯文本，不要写进 `report` 里、也不要写进 `blocks`。\n\
             - `status`：与 `summary` **平级**（同样在外层）：done | partial | blocked。\
             缺了它整张卡会被拒。\n\
             - `report.blocks`：块数组。\n\n\
             照抄这个外层结构（只替换内容，别改动层级）：\n\
             ```json\n\
             {shape}\n\
             ```\n\n\
             {contract}",
            shape = SHAPE_HINT,
            contract = report_contract(),
        ),
        parameters: params_object(&[
            (
                "summary",
                string().desc(
                    "一句话结论（纯文本，不要写 HTML/Markdown）。**最外层必填**，与 status 平级",
                ),
                true,
            ),
            (
                "status",
                enum_str(&STATUSES).desc(
                    "done | partial | blocked。**最外层必填**，与 summary 平级（不要埋进 report）",
                ),
                true,
            ),
            (
                "report",
                report_schema().desc("结构化结论：{blocks[]}（status 在外层，不在这里）"),
                true,
            ),
        ]),
    }
}

pub fn tool_def_def() -> common::ToolDef {
    tool_def()
}

/// 校验后的报告：**只剩块**。`status` 在结果的外层
/// （见 [`SHAPE_HINT`]）：它描述整张卡，不属于块列表。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Report {
    pub blocks: Vec<Value>,
}

impl Report {
    pub fn to_json(&self) -> Value {
        json!({ "blocks": self.blocks })
    }
}

/// `finish_task` 的解析结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedFinish {
    pub summary: String,
    /// `done | partial | blocked`，来自外层（见 [`take_status`]）。
    pub status: String,
    pub report: Report,
}

/// 解析并校验参数，返回可直接回填的结构化结果。
pub fn execute(args: &Value) -> Value {
    match parse_finish(args) {
        // 成功形状用字面量写死（不用 Map 逐个 insert）：`frontend/gates/finishBlockContract.test.mjs`
        // 直接解析本文件的 `BLOCK_TYPES` 与这段字面形状，与前端 `FinishCard.tsx::BLOCK_RENDERERS`
        // 逐项比对。改写成 Map 或改字段名会让那条守卫失配，而它守的正是
        // 「结论卡会不会静默消失」。
        //
        // **不再有 `truncated` 键**：宿主已不裁剪结论（见文件头的「不截断」）。
        // 历史库里已存的旧结果仍带着 `truncated:true`，前端读到它会给旧卡挂「已截断」
        // 徽标——那是那些卡片的真实历史，不篡改。
        Ok(p) => json!({
            "ok": true,
            "finished": true,
            "v": CONTRACT_VERSION,
            "summary": p.summary,
            "status": p.status,
            "report": p.report.to_json(),
        }),
        Err(e) => json!({"ok": false, "error": e}),
    }
}

/// `finish_task` 的完整解析入口。
///
/// # 为什么错误文案要带**完整可照抄的外层结构**
///
/// 线上实测（2026-10-30）：本会话 11 次 `finish_task` 调用有 5 次被拒（45%），
/// 全部是「必填项漏写」而非内容错误：
///
/// - 3 次 `summary 必填` —— 只传了 `{{"report": {{...}}}}`，`summary` 整个没写；
/// - 2 次 `report.status 必填` —— `{{summary, report:{{blocks}}}}`，`status` 没写。
///
/// 而当时的 schema 里 `summary` / `report` 都在顶层 `required`、`report.status`
/// 也在内层 `required`，字段说明也写了「必填」。**说明齐全、schema 正确，模型照样漏**——
/// 因为它是在写一份嵌套 JSON，缺的是一次可以照着看的完整形状。
///
/// 所以错误文案不再只报「哪个字段缺」，而是把外层形状整份给出来。代价是错误串长几十字，
/// 收益是模型重试一次就能改对（重试一次 = 一轮 LLM 请求）。
pub fn parse_finish(args: &Value) -> Result<ParsedFinish, String> {
    // 漏写 summary 时把正确形状整份给出来，而不是只说「summary 必填」。
    let raw = args.get("summary").ok_or_else(|| {
        format!(
            "缺 summary。它必须在**最外层**，与 status / report 平级（不要写进 report 里）。\
             正确形状：{}",
            SHAPE_HINT
        )
    })?;
    let summary = parse_summary(raw)?;
    let report_value = args.get("report").ok_or_else(|| {
        format!(
            "缺 report。它必须在**最外层**，与 summary / status 平级。正确形状：{}",
            SHAPE_HINT
        )
    })?;
    // `status` 在外层；写进 `report` 里的旧习惯仍然能救（见 `take_status`）。
    let (report_value, status) = take_status(report_value, args)?;
    let status = status.ok_or_else(|| {
        format!("缺 status。它必须在**最外层**，与 summary 平级（不要埋进 report）。正确形状：{SHAPE_HINT}")
    })?;
    validate_status(&status)?;
    // `blocks` 写在顶层**不许静默丢弃**（见 `reject_floating_blocks`）。
    reject_floating_blocks(args, &report_value)?;
    let report = validate_report(&report_value)?;
    Ok(ParsedFinish {
        summary,
        status,
        report,
    })
}

/// 取出结论 `status`：**先看外层，再看 `report.status`**，并把它从 report 里剥掉。
///
/// 真实缺陷（2026-10-29 / 2026-11 两次复盘）：`finish_task` 的失败几乎全是一个字段
/// 放错层级 —— `status` 该与 `summary` 平级，模型有时把它塞进 `report`。而
/// `status` 是**已经表达过的语义**（`done`），不存在猜意图的问题，所以救；
/// 前端卡片需要的正是这个值。
///
/// 三条边界，都不得越：
/// 1. **两处都有时以不一致为错**：不静默二选一（用户会看到一张标签错误的卡）。
/// 2. **只搬 `status`，不搬其他任何字段**：`blocks` 放错层说明模型对本工具的理解
///    出了偏差，静默合并会把一份形状错误的报告伪装成正常。
/// 3. `report` 本身不是对象时不做任何事，留给 [`validate_report`] 报它该报的错。
pub fn take_status(report_value: &Value, args: &Value) -> Result<(Value, Option<String>), String> {
    let top = args
        .get("status")
        .and_then(|v| v.as_str())
        .map(str::to_string);
    let Some(inner) = report_value.as_object() else {
        return Ok((report_value.clone(), top));
    };
    let Some(nested_raw) = inner.get("status") else {
        return Ok((report_value.clone(), top));
    };
    let nested = nested_raw.as_str().map(str::to_string);
    if let (Some(a), Some(b)) = (top.as_deref(), nested.as_deref()) {
        if a != b {
            return Err(format!(
                "status 两处不一致（外层 status={a:?}，report.status={b:?}）；\
                 只保留外层那个，请删掉 report 里的"
            ));
        }
    }
    let mut cleaned = inner.clone();
    cleaned.remove("status");
    Ok((Value::Object(cleaned), top.or(nested)))
}

/// 顶层 `blocks` 是**明确拒绝**，不是静默丢弃（2026-11 修）。
///
/// 为什么要这条：`report` 只要求是对象、`blocks` 可缺省，于是模型把 `blocks` 写在顶层时
/// 整份调用「成功」，产出一张**零块**的卡——用户看到只有一行 summary，而模型以为交付了
/// 完整结论。它和 [`take_status`] 救 `report.status` 是同一类问题的两面，处置却相反：
/// `status` 是个枚举、值已经表达清楚，搬上去不丢信息；`blocks` 是**正文本身**，静默丢了
/// 就是丢内容，所以让它重写（重写一次 = 一轮 LLM 请求，比丢结论便宜）。
///
/// 两条边界，都不得越：
/// 1. **两处都写且完全一致**：接受（模型重复了一遍，语义唯一、内容不丢），与
///    [`take_status`] 对重复 `status` 的口径一致；
/// 2. **两处不一致**：报错，不挑一个——挑错的那份会丢掉一半内容。
pub fn reject_floating_blocks(args: &Value, report_value: &Value) -> Result<(), String> {
    let Some(top) = args.get("blocks") else {
        return Ok(());
    };
    // `blocks: null` 等同于没写：归一化时它与缺省同义，报错只会白费一轮。
    if top.is_null() {
        return Ok(());
    }
    let nested = report_value.get("blocks").filter(|b| !b.is_null());
    match nested {
        Some(n) if n == top => Ok(()),
        Some(_) => Err(format!(
            "blocks 两处都写了且不一致（report.blocks 与顶层 blocks 不同）；\
             只保留 report.blocks，请删掉顶层那个。正确形状：{SHAPE_HINT}"
        )),
        None => Err(format!(
            "blocks 写在顶层了。它必须放进 report —— `report.blocks`（顶层只放 \
             summary / status / report）。正确形状：{SHAPE_HINT}"
        )),
    }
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

/// 校验 headline：必须是**纯文本**，不得含 HTML 标签。**不限字数**（不截断）。
///
/// 为什么「含标签」是**拒绝**而不是转义/剥壳：契约就是纯文本，模型写 HTML 说明它按
/// 更早的契约在答题。静默转义会把 `<b>重点</b>` 显示成字面量「&lt;b&gt;重点&lt;/b&gt;」
/// ——用户看到一堆标签，而模型以为写得很好。拒绝会让它立刻重试并拿到明确指令。
pub fn parse_summary(raw: &Value) -> Result<String, String> {
    let s = match raw {
        Value::String(s) => s,
        Value::Null => return Err("summary 必填：不能为空".into()),
        _ => return Err("summary 必须是字符串（纯文本一行）".into()),
    };
    let t = s.trim();
    if t.is_empty() {
        return Err("summary 必填：不能为空".into());
    }
    if looks_like_html(t) {
        return Err(
            "summary 必须是纯文本，不要写 HTML（结论是结构化 JSON，卡片由前端按块渲染）".into(),
        );
    }
    Ok(t.to_string())
}

/// 粗判「这段文本里有 HTML 标签」。
///
/// 判据刻意保守（只认 `<字母` 或 `</`）：结论里出现 `a < b`、`Vec<T>` 这类
/// 数学/泛型写法不该被误判成 HTML。真正要拦的是 `<div …>` / `</p>` / `<br>`。
fn looks_like_html(text: &str) -> bool {
    let b = text.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] != b'<' {
            i += 1;
            continue;
        }
        // 闭合标签：`</p>` / `</div >`。
        if b.get(i + 1) == Some(&b'/') {
            return true;
        }
        // 开标签名必须是**全小写**字母/数字（HTML 标签的实际形态：`div` / `br` / `h1`），
        // 且名字后面紧跟空白 / `>` / `/`。这条收紧是为了不误伤 `Vec<T>`（大写 T）、
        // `a < b`（空格）、`x<y>z` 这类数学/泛型写法——总结里出现它们很常见，
        // 被误判成 HTML 会让模型反复重写一句话而永远过不了。
        let start = i + 1;
        let mut j = start;
        while j < b.len() && (b[j].is_ascii_lowercase() || b[j].is_ascii_digit()) {
            j += 1;
        }
        if j == start {
            i += 1;
            continue;
        }
        match b.get(j) {
            Some(b'>') | Some(b'/') => return true,
            Some(c) if c.is_ascii_whitespace() => return true,
            _ => i += 1,
        }
    }
    false
}

/// 校验 `report` 对象（**只剩 `blocks`**）。**唯一校验点**。
/// `status` 由调用方先 [`take_status`] 取出并 [`validate_status`]，不在这里。
///
/// 规则与 [`report_contract`] 逐条对应：**只校形状，不裁内容**。
/// - `blocks` 逐块按 `t` 分派到 [`normalize_block`]，**不设块数上限**；
/// - 报告整体**不设字数上限**，也不丢 `md`/`code`、不丢尾块（见文件头「不截断」）。
pub fn validate_report(v: &Value) -> Result<Report, String> {
    let obj = v
        .as_object()
        .ok_or_else(|| "report 必须是对象 {blocks?}（status 在外层，不在这里）".to_string())?;
    // 已删除的旧形状给出**明确的改写指引**，而不是让模型对着「未知字段」猜。
    // 静默忽略最糟：模型会以为写对了，用户看到一张空卡。
    if obj.contains_key("sections") {
        return Err(
            "report.sections 已删除：改用 report.blocks（每块带 t，如 {t:\"list\", title:\"...\", items:[...]}）"
                .into(),
        );
    }
    if obj.contains_key("md") {
        return Err(
            "report.md 已删除：改用 blocks 里的一个块 {t:\"md\", title:\"完整报告\", v:\"...\"}"
                .into(),
        );
    }

    let mut blocks: Vec<Value> = Vec::new();
    match obj.get("blocks") {
        None | Some(Value::Null) => {}
        Some(Value::Array(list)) => {
            for raw in list.iter() {
                match normalize_block(raw) {
                    // 「无事可报」的块（空 items / 空正文）直接丢掉：留一个空标题
                    // 比不留更难看，而模型常会在某个分类下写空数组。
                    // （丢的是**本来就没有内容**的块，不是把内容裁到没有。）
                    Ok(None) => {}
                    Ok(Some(b)) => blocks.push(b),
                    Err(e) => return Err(e),
                }
            }
        }
        Some(_) => return Err("report.blocks 必须是数组".into()),
    }

    Ok(Report { blocks })
}

/// 归一化单个块：`t` 必填非空；其余字段按 `t` 分派。
///
/// 返回 `Ok(None)` = 这个块没有任何可见内容，调用方丢弃；
/// `Ok(Some(块))` = 保留。**只判可见性，不判长度**：把「被截断」当可见性用过的那版
/// 实测会把正常长度的正文块也静默丢掉（九块只剩五块），所以这里没有第二个布尔值。
fn normalize_block(raw: &Value) -> Result<Option<Value>, String> {
    let obj = raw
        .as_object()
        .ok_or_else(|| "report.blocks 的每一项必须是对象 {t, …}".to_string())?;
    let t = obj
        .get("t")
        .and_then(|s| s.as_str())
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            "report.blocks[].t 必填（text|list|checks|files|kv|table|code|md|note）".to_string()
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
    let visible = match t {
        "text" | "note" => take_text_like(obj, t, &mut out)?,
        "code" | "md" => take_long_like(obj, t, &mut out)?,
        "list" => take_items(obj, &mut out, list_item)?,
        "checks" => take_items(obj, &mut out, check_item)?,
        "files" => take_items(obj, &mut out, file_item)?,
        "kv" => take_items(obj, &mut out, kv_item)?,
        "table" => take_table(obj, &mut out)?,
        _ => take_unknown(obj, &mut out)?,
    };
    Ok(if visible {
        Some(Value::Object(out))
    } else {
        None
    })
}

/// `text` / `note`：段落正文，**不限字数**。`note` 多一个 `tone`。
///
/// 曾有一阶段这两类块吃 `text` 专用的 2000 字上限（更早是条目档的 200 字），而
/// 线上实测是：314 字的完整说明被切在第 200 字，后半句整段消失，让用户看到
/// 「结论说到一半没了」。现在一律不切（见文件头「不截断」）。
fn take_text_like(
    obj: &Map<String, Value>,
    t: &str,
    out: &mut Map<String, Value>,
) -> Result<bool, String> {
    let v = opt_text(obj, "v")?;
    let visible = v.is_some();
    if let Some(v) = v {
        out.insert("v".into(), Value::String(v));
    }
    if t == "note" {
        let tone = obj
            .get("tone")
            .and_then(|s| s.as_str())
            .map(|s| s.trim())
            .filter(|s| NOTE_TONES.contains(s));
        if let Some(tone) = tone {
            out.insert("tone".into(), Value::String(tone.to_string()));
        }
    }
    Ok(visible)
}

/// `code` / `md`：长正文，**不限字数**。`code` 带 `lang`。
///
/// `md` **不再带 `open`**：那个字段原本只用于「默认折叠」，而折叠已被删除
/// （2026-11 操作者报「每段挂一个展开完整报告」）。留着一个不影响渲染的参数
/// 比删掉更糟——模型会认真填它，然后以为那份报告需要 `open:true` 才被读到。
fn take_long_like(
    obj: &Map<String, Value>,
    t: &str,
    out: &mut Map<String, Value>,
) -> Result<bool, String> {
    let v = opt_text(obj, "v")?;
    let visible = v.is_some();
    if let Some(v) = v {
        out.insert("v".into(), Value::String(v));
    }
    if t == "code" {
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
    Ok(visible)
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
            let mut m = Map::new();
            m.insert("label".into(), Value::String(norm_text(label)));
            if let Some(value) = o.get("value") {
                m.insert("value".into(), Value::String(norm_text(&value_text(value))));
            }
            if let Some(ok) = o.get("ok").and_then(|b| b.as_bool()) {
                m.insert("ok".into(), Value::Bool(ok));
            }
            Some(Value::Object(m))
        }
        Value::String(s) => {
            let mut m = Map::new();
            m.insert("label".into(), Value::String(norm_text(s)));
            Some(Value::Object(m))
        }
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// 块归一化
// ---------------------------------------------------------------------------

fn file_item(item: &Value) -> Option<Value> {
    match item {
        Value::Object(o) => {
            let path = o.get("path").and_then(|s| s.as_str())?;
            let mut m = Map::new();
            m.insert("path".into(), Value::String(norm_text(path)));
            // `line` 与 `add`/`del` 一样是条目自己的读数：留着，结论卡才能把
            // `path:line` 渲染成可点的定位入口。
            for key in ["line", "add", "del"] {
                if let Some(n) = o.get(key).and_then(|n| n.as_i64()) {
                    m.insert(key.into(), json!(n));
                }
            }
            Some(Value::Object(m))
        }
        Value::String(s) => {
            let mut m = Map::new();
            m.insert("path".into(), Value::String(norm_text(s)));
            Some(Value::Object(m))
        }
        _ => None,
    }
}

/// 归一化一个 `kv` 条目。两元素数组 `["内存峰值", "312 MB"]` 是模型最爱写的紧凑形态。
fn kv_item(item: &Value) -> Option<Value> {
    match item {
        Value::Array(pair) if pair.len() == 2 => {
            let (k, v) = (pair[0].as_str()?, &pair[1]);
            let mut m = Map::new();
            m.insert("k".into(), Value::String(norm_text(k)));
            m.insert("v".into(), Value::String(norm_text(&value_text(v))));
            Some(Value::Object(m))
        }
        Value::Object(o) => {
            let k = o.get("k").and_then(|s| s.as_str())?;
            let v = o.get("v").or_else(|| o.get("value"));
            let mut m = Map::new();
            m.insert("k".into(), Value::String(norm_text(k)));
            if let Some(v) = v {
                m.insert("v".into(), Value::String(norm_text(&value_text(v))));
            }
            Some(Value::Object(m))
        }
        _ => None,
    }
}

/// 取 `items` 数组、逐项经 `f` 归一，写进 `out`；返回「是否留有内容」。
/// **不设条目数上限**（见文件头「不截断」）。
fn take_items<F>(
    obj: &Map<String, Value>,
    out: &mut Map<String, Value>,
    f: F,
) -> Result<bool, String>
where
    F: Fn(&Value) -> Option<Value>,
{
    let items = normalize_items(obj, f)?;
    let n = items.len();
    out.insert("items".into(), Value::Array(items));
    Ok(n > 0)
}

/// `table`：`head` 定列数，`rows` 按它对齐。
///
/// 对齐是**形状**而不是长度裁剪：表格的列宽由表头定义，比表头多的格子没有列名可对。
/// 没有 `head` 时全部保留（不再有「无表头就最多 8 列」这类上限）。
fn take_table(obj: &Map<String, Value>, out: &mut Map<String, Value>) -> Result<bool, String> {
    let head: Vec<Value> = match obj.get("head") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(list)) => list
            .iter()
            .map(|c| Value::String(norm_text(&value_text(c))))
            .collect(),
        Some(_) => return Err("report.blocks[].head 必须是字符串数组".into()),
    };
    let cols = head.len();
    let rows: Vec<Value> = match obj.get("rows") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(list)) => list
            .iter()
            .map(|row| match row {
                Value::Array(cells) => Value::Array(
                    cells
                        .iter()
                        .take(if cols > 0 { cols } else { usize::MAX })
                        .map(|c| Value::String(norm_text(&value_text(c))))
                        .collect(),
                ),
                // 单值行：当作单列表格，避免整行被丢。
                other => Value::Array(vec![Value::String(norm_text(&value_text(other)))]),
            })
            .collect(),
        Some(_) => return Err("report.blocks[].rows 必须是二维数组".into()),
    };
    let has = !head.is_empty() || !rows.is_empty();
    out.insert("head".into(), Value::Array(head));
    out.insert("rows".into(), Value::Array(rows));
    Ok(has)
}

/// 未知 `t`：`v` / `items` 原样保留（去首尾空白，不限长度），前端降级渲染。
fn take_unknown(obj: &Map<String, Value>, out: &mut Map<String, Value>) -> Result<bool, String> {
    let v = opt_text(obj, "v")?;
    let mut has = v.is_some();
    if let Some(v) = v {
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
        has |= !items.is_empty();
        out.insert("items".into(), Value::Array(items));
    }
    Ok(has)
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
        Some(Value::Array(list)) => Ok(list.iter().filter_map(&f).collect()),
        Some(_) => Err("report.blocks[].items 必须是数组".into()),
    }
}

fn value_text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// 条目/单元格文本的**唯一**归一：去首尾空白，**不截断**（见文件头「不截断」）。
fn norm_text(s: &str) -> String {
    s.trim().to_string()
}

#[cfg(test)]
mod tests;
