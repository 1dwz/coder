//! 工具输出上限的**唯一记账处**：每处截断既给出「留下了什么」，也给出「怎么拿到下一段」。
//!
//! # 为什么要有这个模块（而不是各工具各写一条截断文案）
//!
//! 读过上游 pi（`packages/coding-agent/src/core/tools/truncate.ts`、`ls.ts`、`grep.ts`、
//! `read.ts`）的工具层之后，值得抄的不是那几个数字，而是它对待截断的**态度**：
//!
//! 1. **每条截断提示都是一条可执行的续读指令**。pi 的文案形如
//!    `500 entries limit reached. Use limit=1000 for more`、`Showing lines X-Y of Z. Use offset=N to continue`——
//!    不是「已截断」，而是「下一步该传什么参数」。
//! 2. **恰好触到上限也算截断**。输出正好 500 条时，模型无从判断「目录就 500 个」还是
//!    「后面还有」。本仓原先只按 `>` 判，于是 `list_dir` 恰好 {MAX_ENTRIES} 项与
//!    「还有更多」同形（`search_code` 恰中 `max_results` 时同理）。
//! 3. **一次调用有两条相互独立的预算**（行数、字节），谁先到谁说了算，且**都要报出来**。
//! 本仓的行数预算只在命令输出上存在，`background_output` 的 `max_lines` 则根本不经字节预算——
//!     `max_lines=2000` 配一行 1 MB 的输出会直接顶穿工具结果上限，随后被 agent 层那句
//!    「让该工具把结果写入文件」的通用文案兜底，而那个工具并没有这个能力。
//!
//! 本模块因此把「按预算切出该显示的部分」收敛成一个纯函数 [`fit`]，返回
//! [`Fit::note`]（拼进结果尾部的一句话）与 [`Fit::total`]（真实规模，供调用方另报）。
//! 各工具只负责**怎么取行**（head / tail / 窗口），不再各自写文案。
//!
//! 它只处理「已经拿到手的字符串」：不读盘、不分配远端资源、无 IO，纯函数，便于
//! 反向对照（把 [`Fit::next_hint`] 改回无条件 `None`，用例立刻变红）。

/// 一次预算切分的结果。
///
/// `lines` 是**已经按预算裁好的**文本（尾部空行已去掉），不是原文——调用方直接拼接即可。
pub struct Fit {
    /// 实际交给模型的内容。
    pub lines: String,
    /// 是否发生了裁剪（含「恰好触到上限」的边界情形，见 [`Fit::next_hint`]）。
    pub truncated: bool,
    /// 原文实际有多少行 / 多少字节（不受预算影响，如实报）。
    pub total_lines: usize,
    pub total_bytes: usize,
    /// 实际给出的行数 / 字节数。
    pub shown_lines: usize,
    pub shown_bytes: usize,
    /// 下一段该怎么拿。**只在真的还有东西可拿时**才是 `Some`——
    /// 「已经到底了却提示还能继续」会把模型推进一个永远读不到新内容的循环。
    pub next_hint: Option<String>,
    /// 是否有一行被字节预算**截短**（不是整行丢失）。
    ///
    /// 必需存在：行数与总行数相等、字节数却小于总字节，只有它能解释「少了的那部分在哪」。
    /// 没有它，`note` 只能写「这就是全部」，而那句话是**假的**。
    pub line_clipped: bool,
}

impl Fit {
    /// 拼进结果尾部的说明；未裁剪时返回空串（调用方据此不加任何尾巴）。
    ///
    /// `where_` 是「给的是哪一段」的人话（如 `头 40 行` / `第 101-200 行`），
    /// 由调用方给出——只有它知道自己是 head 还是 tail。
    pub fn note(&self, where_: &str) -> String {
        if !self.truncated {
            return String::new();
        }
        let mut s = format!(
            "已截断：给出{where_}（{} 行 / {} 字节；全文 {} 行 / {} 字节）",
            self.shown_lines, self.shown_bytes, self.total_lines, self.total_bytes
        );
        if let Some(h) = &self.next_hint {
            s.push('；');
            s.push_str(h);
        } else if self.line_clipped {
            // 行数一条没丢，但内容被截短了：这是「字节预算切到了行中间」，
            // 与「这就是全部」是两回事——后者会让模型以为拿到的是完整文本。
            s.push_str("；其中某一行内容被字节上限截短，剩下的半截不在这里");
        } else {
            // 没有续读办法时必须说「到此为止」，否则模型会以为后面还有、反复换参数重试。
            s.push_str("；这就是全部可给内容（没有更靠后的部分）");
        }
        s
    }
}

/// 切一行窗口：`requested` 是调用方要的行数，`mode` 决定从哪一端取。
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Slice {
    /// 从头取（文件读取、搜索结果：开头是入口与上下文）。
    ///
    /// 字节预算不够时它**保头丢尾**（[`fit`] 的字节分支），也就是说尾部会在这条路径上
    /// 真的丢失。这对「只是想看开头」的调用是合适的，但**只有当调用方另有完整副本时**
    /// 才无损——工具结果的落盘（[`crate::tools::spill`]）就是这个副本。
    /// 若某个调用方既用 `Head` 又没有副本，它就必须自己在文案里说「尾部没了」。
    Head,
    /// 从尾取（命令与任务输出：结尾是报错与最终结果）。
    Tail,
}

/// 按「行数 + 字节」两条预算切出该显示的一段。
///
/// # 参数语义（两条预算都**同时**生效，谁先到谁说了算）
///
/// - `requested_lines`：调用方声明的行数上限（`max_lines`）。
/// - `max_bytes`：字节上限；命中即从尾部再切（`Slice::Tail`）或从头部再切
///   （`Slice::Head`），**绝不切出半个 UTF-8 字符**。
/// - `next_param`：续读参数的**键名**（如 `"max_lines"` / `"start_line"`）。只有它存在时
///   才会给出「下一次传什么」的提示；传 `None` 表示这个工具没有续读参数，调用方会拿到
///   「没有更靠后的部分」而不是一句无用的建议。
///
/// # 为什么 `truncated` 用 `>=` 而不是 `>`
///
/// 恰好等于上限时仍有可能是「后面还有」。对 `Slice::Head` + 有续读参数的工具，这条边界
/// 差异会直接决定模型去不去拿下一页（见模块文档第 2 条）。宁可多提示一次（代价是一次
/// 空窗口调用），也不要把「还有」说成「就这么多」——后者会让模型据此下错误结论。
pub fn fit(
    text: &str,
    requested_lines: usize,
    max_bytes: usize,
    mode: Slice,
    next_param: Option<&str>,
    // 「全文真实规模（行数, 字节）」。
    //
    // 为何需要：`text` 有时只是**窗口**（后台任务只交出 `requested + 1` 行去判断
    // 「后面还有没有」）。照窗口算出的「全文 N 行」是假的，而模型拿它判断还剩多少没看——
    // 实测会得到「全文 201 行、还有 1 行未给出」，而真正被挡在外面的可能是后面的几千行
    // （包括那几行 `error:`）。真实总量只能由持有完整内容的那一侧给出。
    truth: Option<(usize, usize)>,
    // 续读建议的上限：调用方本来就钳制这个参数时，建议一个超上限的值是一条
    // **必然失败**的指令（例：`max_lines` 钳到 2000，却建议模型调到 4000）。
    hint_cap: Option<usize>,
) -> Fit {
    let all: Vec<&str> = text.lines().collect();
    let window_lines = all.len();
    let window_bytes = text.len();
    let (total_lines, total_bytes) = match truth {
        Some((lines, bytes)) => (lines.max(window_lines), bytes.max(window_bytes)),
        None => (window_lines, window_bytes),
    };
    // 「真实总量大于窗口」= 入参只是窗口，不能走「没截断」的快速路径。
    //
    // **判据只看行数，不看字节**：两边的字节口径天生差一个尾巴——`text` 先被
    // `lines()` 拆过再 `join("\n")`，原文末尾的换行（以及尾随空行）在窗口里已经
    // 不存在了。拿 `text.len()` 与真实的 `total_bytes` 比，永远 `total_bytes` 大一点，
    // 于是**每个没截断的窗口都会被判成截断**（实测：`"l1\nl2\nl3\n"` 的窗口 8 字节、
    // 真实 9 字节）。单行超长的情形由下面 `joined.len() > max_bytes` 自己判，与这里无关。
    let truth_says_more = total_lines > window_lines;
    let requested_lines = requested_lines.max(1);

    // 先按行取窗口（不复制，只切片）。注意判据用的是**窗口自身**的行数：
    // 「这窗口里到底有没有超」是它自己的事，真实总量只影响对外报的读数。
    let (slice, by_lines): (Vec<&str>, bool) = if window_lines > requested_lines {
        match mode {
            Slice::Head => (all[..requested_lines].to_vec(), true),
            Slice::Tail => (all[window_lines - requested_lines..].to_vec(), true),
        }
    } else {
        (all.clone(), false)
    };
    let joined = slice.join("\n");
    // 行数未超预算、字节也没超、且**窗口就是全文**：原样返回。
    if !by_lines && joined.len() <= max_bytes && !truth_says_more {
        // **恰好等于行数上限**也要报截断：「目录就 500 个」与「后面还有」必须可区分
        // （模块文档第 2 条）。内容一个字不改，只标事实。
        let at_limit = total_lines == requested_lines && total_lines > 0;
        return Fit {
            shown_lines: total_lines,
            shown_bytes: joined.len(),
            lines: joined,
            truncated: at_limit,
            total_lines,
            total_bytes,
            // 行已经全给完了，没有「下一段」可拿——这里不能给续读提示，
            // 否则模型会把「恰好到上限」当成「还有下一页」而空转一次。
            next_hint: None,
            line_clipped: false,
        };
    }

    // 字节预算兜底：从**远端**切（Tail 保尾部、Head 保头部），
    // 保证「最后一条报错」在 Tail 模式下不会被切掉——这正是当初命令输出保留尾部的理由。
    let (cut, by_bytes) = if joined.len() > max_bytes {
        match mode {
            Slice::Head => (
                crate::platform::text::truncate_bytes(&joined, max_bytes).to_string(),
                true,
            ),
            Slice::Tail => (tail_bytes(&joined, max_bytes), true),
        }
    } else {
        (joined, false)
    };
    let shown_lines = cut.lines().count();
    let shown_bytes = cut.len();
    let next_hint = next_param.and_then(|p| {
        // **字节预算先到的判据是「字节切分真的丢掉了整行」**：
        // `by_bytes && !by_lines && shown_lines < total_lines`。
        // 反例：窗口恰好是全文，字节预算只把**某一行的内容截短**了——
        // 这时行数一条没丢，调大 `max_lines` 毫无用处，提示必须先说清是被切短。
        let bytes_cut_lines = by_bytes && !by_lines && shown_lines < total_lines;
        hint_for(
            p,
            shown_lines,
            total_lines,
            bytes_cut_lines,
            max_bytes,
            hint_cap,
        )
    });

    Fit {
        lines: cut,
        truncated: true,
        total_lines,
        total_bytes,
        shown_lines,
        shown_bytes,
        next_hint,
        // 「行数一条没少，字节数却少了」= 有行被切短了。
        line_clipped: by_bytes && shown_lines == total_lines && shown_bytes < total_bytes,
    }
}

/// 续读提示。`shown_lines` 是被给出的行数，`total_lines` 是总行数。
///
/// 四种情形分开说，因为调用方的下一步动作完全不同：
/// - 还有整行没给（行数预算先到）→ 直接给出更大的 `max_lines`（翻倍，pi 的口径）；
/// - 字节切分丢掉了整行（`bytes_cut_lines`）→ 加行数没用，必须换方向；
/// - 行一条没丢，只是某行被**截短**了 → 也要说清「直接调行数也拿不到剩下的半截」；
/// - 已到全文末尾且无内容被切 → 不给提示（[`Fit::note`] 会写「这就是全部」）。
fn hint_for(
    param: &str,
    shown_lines: usize,
    total_lines: usize,
    bytes_cut_lines: bool,
    max_bytes: usize,
    // 这个参数的**服务端上限**（`None` = 无钳制）。建议值必须夹进来：
    // 建议一个被调用方 `clamp` 挡死的值就是一句必然失败的话。
    cap: Option<usize>,
) -> Option<String> {
    if by_bytes_hint(bytes_cut_lines, shown_lines, total_lines) {
        // 行数没用完却停住了 = 字节预算先到。再要更多行不会拿到东西，
        // 所以**不能**建议调大 `param`——那是一句会失败的建议。
        return Some(format!(
            "是字节上限 {max_kb}KB 先到（不是行数）：调大 {param} 无效，请缩小范围\
             （按行读用 read_file 的 start_line/end_line，或让命令把输出写进文件后分段读）",
            max_kb = max_bytes / 1024,
        ));
    }
    if shown_lines >= total_lines {
        return None;
    }
    // `start_line` 是行号起点（不是行数预算）：下一次应从 `shown_lines + 1` 行接着读。
    // 套用 `shown_lines * 2` 会跳过整段内容、甚至越过 EOF（读出的行号与总量对不上）。
    let mut suggested = if param == "start_line" {
        shown_lines.saturating_add(1)
    } else {
        (shown_lines * 2).max(shown_lines + 1)
    };
    if let Some(c) = cap {
        suggested = suggested.min(c);
    }
    if suggested <= shown_lines {
        // 已经在上限上：再劝模型调大这个参数就是一句**必然失败**的指令。
        return Some(format!(
            "还有 {} 行未给出：{param} 已到上限 {shown_lines}，调大无效——请让命令把输出写进文件\
             （重定向到文件）后用 read_file 的 start_line/end_line 分段读",
            total_lines - shown_lines
        ));
    }
    Some(format!(
        "还有 {} 行未给出：把 {param} 调到 {suggested} 可继续",
        total_lines - shown_lines
    ))
}

/// 「确实是字节预算先到」的判据（抽成函数是为了让注释能写在这一条判断上）：
/// 行没给全，而且被切掉的是**整行**（`bytes_cut_lines`）。
fn by_bytes_hint(bytes_cut_lines: bool, shown_lines: usize, total_lines: usize) -> bool {
    bytes_cut_lines && shown_lines < total_lines
}

/// 从尾部取最多 `max_bytes` 字节，起点回退到最近的 UTF-8 字符边界。
///
/// 与 [`crate::platform::text::truncate_bytes`] 成对：那边保头、这边保尾。命令输出与任务输出
/// 都必须保尾——报错与最终结论在最后几行，保头只剩一堆进度噪声。
pub fn tail_bytes(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_string();
    }
    let mut start = s.len() - max_bytes;
    // 起点落在某个多字节字符内部时**向后**退到该字符起点后的第一个边界；
    // 一直退到末尾说明这个预算连一个字符都装不下（如 2 字节预算 + 单个汉字），
    // 此时返回空串而不是整串：给出比预算更多的东西等于预算没生效。
    while start < s.len() && !s.is_char_boundary(start) {
        start += 1;
    }
    s[start..].to_string()
}

/// 自带上限、因此**不需要**统一裁剪的工具（规范名）。
///
/// 判据下沉在这里而不是 `agent::tool_names`：`tools::mod::results_to_json` 也要用它，
/// 而 `tools` 不能反向依赖 `agent`（`frontend/gates/archEdges.test.mjs` 会判红）。
/// 名字容错（模型幻觉出的 `Read-File` 之类）仍在 agent 层归一后再问这里。
///
/// # 放行的前提是「它自己有上限」——清单里每个名字都要能指出那一处在哪
///
/// | 工具 | 自己的上限 | 与统一预算（50 KiB）的关系 |
/// | --- | --- | --- |
/// | `read_file` | `fs::MAX_READ_BYTES` = 256 KiB | **5 倍，有意例外**（自带续读，理由见那里的文档） |
/// | `search_code` | 48 KiB（`MAX_RESULT_BYTES` 量级） | 小于统一预算 |
/// | `list_dir` | 500 项 | 远小于 |
///
/// `edit_file` **已从本名单删除**（2026-12 审查 P1）：它以前在这里，理由是「diff 预览按行裁剪」，
/// 而那只对 `output` 成立——失败报告把正文放在 `error` 里（`ExecuteResponse::err`），于是
/// 一条「200 KB 的 `old_string` 没命中」能把整段原文铺进上下文。现在它走统一预算（两个字段
/// 都裁）与落盘续读；碎片本身的裁剪在 `edit::shown`。
///
/// 往这张表里加名字**必须**同时说明它自己的上限在哪——否则就是往上下文里开一个
/// 无人把守的口子（旧实现在这里只有一个 512 KiB 的兜底，而它本身已经越线）。
pub fn self_truncating(tool: &str) -> bool {
    matches!(tool, "read_file" | "search_code" | "list_dir")
}

/// 一条工具结果**装不下的那部分往哪去**。
///
/// 这是 2026-11 那次「一个 MCP 返回 200 KB 直接爆上下文」之后补上的唯一入口：
/// 超预算时不再静默按字节切尾（切掉的半截**再也拿不回来**），而是把**完整原文**
/// 落盘并把路径交给模型（实现见 [`crate::tools::spill`]）。
///
/// # 参数
///
/// - `text`：完整的工具结果文本（原文，不是摘要）。
/// - `tool`：工具名，只用于落盘文件名与提示文案里的归属。
/// - `next_param`：续读参数键名（`"start_line"` / `"max_lines"` …）；`None` 时提示只给路径。
///
/// # 三条不变量
///
/// 1. **未超字节预算逐字节原样返回**（`stored == None`）：绝大多数调用走这条路径。
/// 2. 摘要取**头部**（[`Slice::Head`]）：工具结果多为结构化 JSON，`ok` / `error` /
///    判定所需的关键字段都在靠前处；被折到文件里的是靠后的正文。
/// 3. 落盘失败时摘要里必须写「只能看到这一段」——不说就会让模型以为手里是全部。
///
/// # 体积口径（`wire`）：按**模型读到的字节**计
///
/// 预算必须量「模型真正看到的那些字符」，而不是 `text.len()`：
///
/// - [`Wire::Read`]：这段文本本身就是模型读到的内容（工具消息正文），
///   体积就是 `text.len()`。**HTTP 层的再转义不算**——那是传输形态，模型读到的是解码后的串。
/// - [`Wire::JsonValue`]：这段文本会被**塞进一个 JSON 文档**，模型读到的是那个文档。
///   JSON 把 `"` 写成 `\"`、换行写成 `\n`，于是同样一段内容在模型眼里字符更多。
///   `prefix` 是同一份 JSON 里**其它键**已经占掉的字节（`{"ok":true,"output":` 之类），
///   裁剪是把摘要塞回文档里，不扣掉它就是「预算之外再加一项」。
///
/// # 差额有多大（别把它说成「翻倍」——实测不是）
///
/// - **多行正文**：每行多 1 字节（`\n` → `\\n`），而行数预算（2000 行）把它封在约 2 KB，
///   相对 50 KiB 可以忽略。所以「转义让预算翻倍」是错的判断。
/// - **引号/反斜杠密集的单行正文**（MCP 返回的 JSON、转义过的日志）：每个 `"` 多 1 字节，
///   实测可到 **1.3~1.5 倍**。这才是这个口径真正要管的情形，也是它存在的唯一理由。
///
/// 判据与裁剪都按这个口径走：`fit` 的字节预算被换算成等价的**原文长度**预算
/// （[`raw_budget_for`]），所以「说 50KB」与「实占 50KB」是同一件事。
pub fn fit_result(text: &str, tool: &str, next_param: Option<&str>, wire: Wire) -> ResultFit {
    let (budget, measure): (usize, fn(&str) -> usize) = match wire {
        Wire::Read => (MAX_RESULT_BYTES, verbatim_bytes),
        Wire::JsonValue { prefix } => (MAX_RESULT_BYTES.saturating_sub(prefix), wire_bytes),
    };
    // 把「按 wire 计的预算」换成「按原文长度计的预算」，之后全部交给 `fit` 一套逻辑
    // （行数预算、边界回退、续读提示都在那里，切成两份判据必然漂移）。
    let raw_budget = raw_budget_for(text, budget, measure);
    let f = fit(
        text,
        MAX_RESULT_LINES,
        raw_budget,
        Slice::Head,
        next_param,
        None,
        None,
    );
    if !f.truncated {
        return ResultFit {
            text: f.lines,
            stored: None,
        };
    }
    // **触顶但恰好就是全文**：行数正好等于上限、没有下一段可续、也没有被字节截短的行。
    // 这种情形一个字节也没丢，落盘与「上文只是开头」都是假事实：模型会据此再发一次
    // `read_file` 白跑一轮，临时目录还多留一份完整副本（2026-12 审查 P3）。
    if f.next_hint.is_none() && !f.line_clipped && f.shown_lines == f.total_lines {
        let mut out = f.lines;
        out.push_str(&format!(
            "\n\n（共 {} 行 / {}，正好触到单次 {MAX_RESULT_LINES} 行上限，**这就是全部内容**）",
            f.total_lines,
            fmt_size(f.total_bytes)
        ));
        return ResultFit {
            text: out,
            stored: None,
        };
    }
    let stored = crate::tools::spill::write_full(text, tool);
    // 体积读数必须在 `out` 被 `lines` 移走**之前**算好（`fmt_size(shown_bytes_of(&f.lines))`
    // 写在格式化参数里会撞上「移动后再借用」）。
    let shown_wire = measure(&f.lines);
    let mut out = f.lines;
    // 头部也可能被字节预算切在某一行中间：说清「最后一行不完整」，
    // 否则模型会把它当成一整行源码（典型后果：拿半行去 `edit_file`）。
    if f.line_clipped {
        out.push_str("\n…（末行不完整，完整内容见下方文件）");
    }
    out.push_str(&format!(
        "\n\n⚠ [{tool} 的结果超出单次上限（{} 行 / {}），上文只是开头，完整内容未丢弃]",
        MAX_RESULT_LINES,
        fmt_size(MAX_RESULT_BYTES)
    ));
    match &stored {
        Some(p) => {
            out.push_str(&format!(
                "：全文共 {} 行 / {}；上面这段按模型读到的体积计约 {}，已保存到 {p}\n\
                 读它：read_file path=\"{p}\" 配 start_line/end_line 分段取（行号可直接用）；\
                 找关键行用 search_code path=\"{p}\" pattern=\"error\"。",
                f.total_lines,
                fmt_size(f.total_bytes),
                fmt_size(shown_wire),
            ));
            if let Some(h) = &f.next_hint {
                out.push(' ');
                out.push_str(h);
            }
        }
        None => {
            out.push_str(&format!(
                "；但**落盘失败**，只能看到这一段（{} 行 / {}）。请缩小请求范围后重试，\
                 或让该工具把结果写进工作区文件。",
                f.shown_lines,
                fmt_size(f.shown_bytes)
            ));
        }
    }
    ResultFit { text: out, stored }
}

/// [`fit_result`] 的体积口径：模型**读到**这份文本时，它占多少字符。
#[derive(Clone, Copy)]
pub enum Wire {
    /// 这段文本本身就是模型读到的内容（体积 = `text.len()`）。
    Read,
    /// 这段文本会被塞进一个 JSON 文档，模型读到的是那个文档（换行/引号会被转义成
    /// `\n` / `\"`，字符数翻倍）。
    JsonValue {
        /// 同一份 JSON 里**其它键**已占的字节（`{"ok":true,"output":` 之类）。
        prefix: usize,
    },
}

/// [`Wire::Read`] 的体积函数（独立成项而不是闭包：闭包需要显式转 fn 指针，
/// 那样写出来的类型转换比它表达的意思更显眼）。
fn verbatim_bytes(text: &str) -> usize {
    text.len()
}

/// 在「按 `measure` 计的预算」下，原文最多能留多少字节。
///
/// `fit` 的字节预算按 `str::len` 判；口径换成 `measure` 之后，必须先把预算换算成
/// 等价的原文长度，否则「说 50KB」与「实占 50KB」会差一个转义系数（这正是本次的缺陷）。
///
/// 单调性：前缀越长，`measure` 不减，所以可以二分。二分点上回退到最近的字符边界
/// （回退只会让体积更小，不破坏「可行 / 不可行」的划分）。整段都在预算内时直接返回全长度。
fn raw_budget_for(text: &str, budget: usize, measure: fn(&str) -> usize) -> usize {
    if measure(text) <= budget {
        return text.len();
    }
    let mut ok = 0usize; // 空前缀一定可行（`""` 的两种口径都是 2 字节以内）
    let mut ng = text.len();
    while ng - ok > 1 {
        let mut mid = ok + (ng - ok) / 2;
        while mid > 0 && !text.is_char_boundary(mid) {
            mid -= 1;
        }
        if mid <= ok {
            break; // 相邻字符比剩余空隙还大：再多一个字符就超预算
        }
        if measure(&text[..mid]) <= budget {
            ok = mid;
        } else {
            ng = mid;
        }
    }
    ok
}

/// [`fit_result`] 的返回值。
pub struct ResultFit {
    /// 交给模型的那一份（摘要 + 续读提示；未超预算时就是原文）。
    pub text: String,
    /// 完整原文落盘后的路径；未超预算或落盘失败时为 `None`。
    pub stored: Option<String>,
}

/// 单条工具结果的**行数**预算（与 [`crate::tools::spill::MAX_LINES`] 同一处口径）。
pub const MAX_RESULT_LINES: usize = crate::tools::spill::MAX_LINES;

/// 单条工具结果的**字节**预算（与 [`crate::tools::spill::MAX_BYTES`] 同一处口径）。
///
/// 这条预算按**实际交付形态**（`serde_json` 转义后的体积）计，见 [`wire_bytes`]。
pub const MAX_RESULT_BYTES: usize = crate::tools::spill::MAX_BYTES;

/// 一条文本**作为 JSON 字符串值交付时**的字节数（含 JSON 转义）。
///
/// # 为什么不能直接用 `text.len()`
///
/// 工具结果最终几乎都以 JSON 形态进上下文与请求体：`serde_json` 会把 `"` 写成 `\"`、
/// 换行写成 `\n`、控制字符写成 `\uXXXX`。**引号密集的单行正文**（MCP 返回的 JSON、
/// 转义过的日志）实测可到原文的 1.3~1.5 倍——按未转义长度判「未超预算」的结果，
/// 实际占位就是预算的 1.3~1.5 倍。
///
/// 多行正文的差额则很小（每行多 1 字节，行数预算 2000 行封顶 ≈ 2 KB），
/// **不要**据此宣称「转义让预算翻倍」——实测不支持那个说法。
///
/// 拿不到转义长度时退回原长度（`serde_json::to_string` 对 `&str` 只有分配失败才会失败）。
pub fn wire_bytes(text: &str) -> usize {
    serde_json::to_string(text)
        .map(|s| s.len())
        .unwrap_or(text.len())
}

/// 单行截断：超过 `max_chars` 个字符时截断并加 `…`，返回是否截过。
///
/// 返回布尔值而不是只返回字符串：调用方要能说出一句「有 N 行被截断，看全文用 read_file」——
/// pi 的 `truncateLine` 同样返回 `{ text, wasTruncated }`，理由一样：
/// 逐行截断是**静默**的，不报出来就是「读不到 ≠ 没有」。
pub fn clamp_line(line: &str, max_chars: usize) -> (String, bool) {
    if line.chars().count() <= max_chars {
        return (line.to_string(), false);
    }
    let head: String = line.chars().take(max_chars).collect();
    (format!("{head}…"), true)
}

/// 人读的字节数（`512B` / `12.5KB` / `3.2MB`），与 pi 的 `formatSize` 同口径。
///
/// 存在的理由：截断提示里塞一个裸字节数（如 `12582912`）模型还得自己换算，
/// 而它要判断的是「我还要不要读」。KB/MB 这一档就够用。
pub fn fmt_size(bytes: usize) -> String {
    if bytes < 1024 {
        format!("{bytes}B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1}KB", bytes as f64 / 1024.0)
    } else {
        format!("{:.1}MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

#[cfg(test)]
mod tests;
