//! 本地认证秘钥 token：真实值只留在本机配置里，模型与落库文本只见到**虚拟标识**。
//!
//! # 一句话判据
//!
//! **真实 token 只允许出现在两处**：本机配置文件 `<数据目录>/tokens.txt`，以及它被还原之后的
//! 实际执行（写进文件、拼进命令、填进配置）。其余所有文本——工具结果、消息落库、运行事件、
//! 日志、发往 LLM 的上下文、工具卡、system 的 env 段——一律只出现虚拟标识。
//!
//! # 配置格式
//!
//! `<数据目录>/tokens.txt`（不进版本库，UTF-8 无 BOM），每条一行，三段竖线分隔：
//!
//! ```text
//! github-pat|我的个人github token|ghp_xxxxxxxxxxxxxxxxxxxx
//! ```
//!
//! - 第 1 段：**前缀**（虚拟标识的名字前缀，如 `github-pat`）；
//! - 第 2 段：**展示名**（给模型看的一句话）；
//! - 第 3 段：**真实 token**（只在这里出现，绝不外泄）。
//!
//! 空行与 `#` 开头的注释行忽略；缺段 / 空段 / 真实值过短（短到替换会大面积误伤）的行**逐条**
//! 记一条 warn 并跳过——坏一行不该让整份配置失效，也不该悄悄当成「没配」。
//!
//! # 虚拟标识
//!
//! `github-pat-<sha256(真实token) 前 12 位小写 hex>|<展示名>`
//!
//! 由真实值派生（稳定：同一 token 永远同一个标识；不泄露：12 位 hex 不可逆），因此重启、
//! 换机器都不会让提示词里的标识漂移（漂移会击穿上游前缀缓存）。
//!
//! # 三个接入点（各一层，判据只在本模块）
//!
//! | 接入点 | 做什么 | 为什么是这里 |
//! |---|---|---|
//! | `tools::BuiltinTools::execute` | 入参 `virtual_to_real`、结果 `real_to_virtual` | 全部内置工具调用的唯一漏斗 |
//! | `agent::tool_round` | 结果再遮蔽一次 | MCP / 插件 / 队友等**不经过** execute 的工具的唯一出口 |
//! | `llm::http::build_request_with` | 整份消息再遮蔽一次 | 发往上游的最后一道闸（含外部注入的上下文） |
//!
//! 三处调用同一个 [`real_to_virtual`]，因此「哪些算真实 token」只有一份判据；任何一处漏接
//! 都由另两处兜住，而只要三处都在，「真实值进上下文」就没有路径。
//!
//! # 为什么替换是**逐字子串**而不是正则
//!
//! 真实 token 是长随机串，`str::replace` 只可能命中它本身，不会改写别的文本——这正是
//! 「替换不得改写其它文本」那条要求的机械保证。反过来，用正则或 JSON 反序列化再写回，
//! 就会出现「内容被重排 / 转义被改写」的副作用，而那正是最难发现的一类工具结果损坏。

use std::path::PathBuf;

use sha2::{Digest, Sha256};

/// 配置文件名（住在数据目录根下）。
pub const CONFIG_FILE: &str = "tokens.txt";

/// 真实值的最小长度。
///
/// 低于这个长度的「token」在长文本里几乎必然会误伤（替换一个 3 字符的串等于把正文改烂），
/// 而它也不可能是任何服务的真实凭据。这类行按坏行处理并点名。
pub const MIN_REAL_LEN: usize = 8;

/// 虚拟标识里 hash 取多少位（小写 hex）。
pub const HASH_HEX_LEN: usize = 12;

/// 一条配置：前缀 + 展示名 + 真实值。
///
/// `real` **不得**出现在任何 `Debug` / 日志 / 序列化里：本结构刻意不实现 `Debug`，
/// 免得有人顺手 `tracing::debug!(?entry)` 把真实值打进日志。
#[derive(Clone, PartialEq, Eq)]
pub struct TokenEntry {
    /// 第 1 段：虚拟标识的名字前缀（如 `github-pat`）。
    pub prefix: String,
    /// 第 2 段：给模型看的展示名。
    pub display: String,
    /// 第 3 段：真实 token。**只在本机配置与实际执行里出现。**
    pub real: String,
}

impl TokenEntry {
    /// 当前进程能看到的**虚拟标识前缀**（`github-pat-<hash12>`），不含展示名。
    ///
    /// 模型偶尔会只写这一段（例如把它拼进 `https://<token>@host/…` 这样的 URL），
    /// 因此还原时它也算一种合法写法（见 [`virtual_to_real`]）。
    pub fn virtual_name(&self) -> String {
        format!("{}-{}", self.prefix, hash12(&self.real))
    }

    /// 交给模型 / 落库的**完整虚拟标识**：`github-pat-<hash12>|<展示名>`。
    pub fn virtual_label(&self) -> String {
        format!("{}|{}", self.virtual_name(), self.display)
    }
}

/// 真实值的**前 12 位小写十六进制**摘要（`sha256(真实值)` 的前 6 字节）。
///
/// 之所以取摘要而不是自增序号：配置里删掉 / 重排一条时，其余条目的标识必须**保持不变**
/// （否则提示词一变就击穿上游前缀缓存，且历史里出现过的标识也对不上）。
fn hash12(real: &str) -> String {
    let digest = Sha256::digest(real.as_bytes());
    let mut out = String::with_capacity(digest.len() * 2);
    for b in digest.iter() {
        out.push_str(&format!("{b:02x}"));
    }
    out.truncate(HASH_HEX_LEN);
    out
}

/// 配置文件路径（`<数据目录>/tokens.txt`）。
///
/// 生产路径只有这一条：数据目录来自 `paths::data_dir()`（进程级 `CODER_DATA_DIR`）。
/// 用例经 [`pin_config_at`] 注入，**不改进程级环境变量**——见那一处的说明。
pub fn config_path() -> PathBuf {
    #[cfg(test)]
    if let Some(p) = test_override::current() {
        return p;
    }
    crate::platform::paths::data_dir().join(CONFIG_FILE)
}

// 用例注入的配置文件路径（只在测试构建里存在）。
//
// 为什么要有它：`load()` 的唯一生产路径是 `paths::data_dir()`，而那是**进程级**环境变量。
// 用例若直接改它（`CODER_DATA_DIR`），同一进程里其它读 data_dir 的用例会在那个窗口里读到
// 别人的临时目录，出现与它们自己毫无关系的间歇性失败（实测：`tools::limit` 的落盘副本与
// `ahk_lsp::assets` 的解包路径）。改成按线程 id 隔离的注入后，只有调用它的那条用例受影响，
// 其余用例仍读真实数据目录。
#[cfg(test)]
mod test_override {
    use std::path::PathBuf;
    use std::sync::Mutex;
    use std::thread::ThreadId;

    /// 谁注入的、注入的是哪条路径。
    ///
    /// 用「线程 id + `Mutex<Vec<_>>`」而不是 `thread_local!`：这里要的判据只是「是不是本线程
    /// 设的」，而 `thread_local!` 的 const 初始化在 clippy 1.100 下会报
    /// `missing_const_for_thread_local`（写成 `const { … }` 仍然报），等价隔离又不必关掉任何
    /// lint 的写法就是这个。
    ///
    /// **必须是一张表而不是一个槽**：用例在共享线程池上并行跑，单槽会被另一条用例的注入覆盖掉
    /// （症状是本用例的遮蔽忽然失效——实测全量跑时三条用例因此变红，单独跑却是绿的）。
    static PINNED: Mutex<Vec<(ThreadId, PathBuf)>> = Mutex::new(Vec::new());

    fn lock() -> std::sync::MutexGuard<'static, Vec<(ThreadId, PathBuf)>> {
        // 中毒也不影响判据（里面只是一条路径），照常取用。
        PINNED.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// 本线程注入的路径（没注入或别的线程注入的都不算）。
    pub(super) fn current() -> Option<PathBuf> {
        let me = std::thread::current().id();
        let guard = lock();
        guard
            .iter()
            .rev()
            .find(|(owner, _)| *owner == me)
            .map(|(_, path)| path.clone())
    }

    pub(super) fn pin(path: PathBuf) {
        let me = std::thread::current().id();
        let mut guard = lock();
        guard.retain(|(owner, _)| *owner != me);
        guard.push((me, path));
    }

    pub(super) fn unpin() {
        let me = std::thread::current().id();
        let mut guard = lock();
        guard.retain(|(owner, _)| *owner != me);
    }
}

/// 把配置文件指向 `path`，直到返回的守卫被 drop（测试用）。
#[cfg(test)]
pub(crate) fn pin_config_at(path: impl Into<PathBuf>) -> ConfigPin {
    test_override::pin(path.into());
    ConfigPin
}

/// [`pin_config_at`] 的守卫：drop 即恢复生产路径。
#[cfg(test)]
pub(crate) struct ConfigPin;

#[cfg(test)]
impl Drop for ConfigPin {
    fn drop(&mut self) {
        test_override::unpin();
    }
}

/// 解析配置正文，返回 `(条目, 坏行说明)`。
///
/// 坏行的说明只带**行号与原因**，绝不带行内容——那里面可能就是真实 token。
pub fn parse(text: &str) -> (Vec<TokenEntry>, Vec<String>) {
    let mut entries: Vec<TokenEntry> = Vec::new();
    let mut bad: Vec<String> = Vec::new();
    for (idx, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let parts: Vec<&str> = line.split('|').collect();
        if parts.len() != 3 {
            bad.push(format!(
                "第 {} 行：需要 3 段（前缀|展示名|真实 token），实得 {} 段",
                idx + 1,
                parts.len()
            ));
            continue;
        }
        let (prefix, display, real) = (parts[0].trim(), parts[1].trim(), parts[2].trim());
        if prefix.is_empty() || display.is_empty() || real.is_empty() {
            bad.push(format!("第 {} 行：三段都不许为空", idx + 1));
            continue;
        }
        if real.chars().count() < MIN_REAL_LEN {
            bad.push(format!(
                "第 {} 行：真实 token 不足 {MIN_REAL_LEN} 个字符（过短的串只会在正文里大面积误替换）",
                idx + 1
            ));
            continue;
        }
        // 真实值重复 → 保留第一条（同一份凭据挂两个展示名时，标识只该有一个，
        // 否则同一个真实值会被两个虚拟标识来回替换）。
        if entries.iter().any(|e| e.real == real) {
            bad.push(format!("第 {} 行：真实 token 与前文重复，已忽略", idx + 1));
            continue;
        }
        entries.push(TokenEntry {
            prefix: prefix.to_string(),
            display: display.to_string(),
            real: real.to_string(),
        });
    }
    (entries, bad)
}

/// 读取并校验本机配置。
///
/// 文件不存在 = 没配（返回空，不算错误：绝大多数机器上不会有这份文件）。读不出或坏行都只记
/// warn，不阻断任何流程——配置是附加能力，不该让一轮任务跑不起来。
///
/// **每次调用都重新读盘**：改配置随时生效，不需要重启（与 `mcp.json` 的热重载同一取向：
/// 一份用户手写的本机配置，缓存只会让「我改了呀」变成排查负担）。
pub fn load() -> Vec<TokenEntry> {
    let path = config_path();
    let raw = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(e) => {
            if e.kind() != std::io::ErrorKind::NotFound {
                warn_once(format!(
                    "读取 token 配置失败（本次按未配置处理）{}: {e}",
                    path.display()
                ));
            }
            return Vec::new();
        }
    };
    let decoded = crate::platform::encoding::decode_file_bytes(&raw);
    let (entries, bad) = parse(&decoded.text);
    for reason in &bad {
        // 只说行号与原因：行内容里可能就是真实 token。
        warn_once(format!("token 配置有一行不合法，已跳过（{reason}）"));
    }
    entries
}

/// 同一句告警在进程内只打一次。
///
/// 为什么需要：`load` 每次工具调用都跑，一条坏配置行会把同一句 warn 打成成百上千遍
/// （症状是日志被淹没、真问题反而看不见）。键里含行号与原因，改好一行它就自然不再出现。
/// 集合**有界**：条目数 ≤ 配置文件的行数，且只收坏行。
fn warn_once(msg: String) {
    use std::sync::{Mutex, OnceLock};
    static SEEN: OnceLock<Mutex<std::collections::HashSet<String>>> = OnceLock::new();
    let seen = SEEN.get_or_init(|| Mutex::new(std::collections::HashSet::new()));
    let Ok(mut seen) = seen.lock() else {
        return;
    };
    // 上限：正常配置的坏行屈指可数，这条上限只防「反复改配置、每次换一句坏话」的累积。
    // 到顶之后仍然照常告警，只是不再去重——内存有界优先于日志干净。
    const MAX_TRACKED: usize = 256;
    if seen.len() >= MAX_TRACKED {
        tracing::warn!("{msg}");
        return;
    }
    if seen.insert(msg.clone()) {
        tracing::warn!("{msg}");
    }
}

// ---------------------------------------------------------------------------
// 替换（真实 ↔ 虚拟）
// ---------------------------------------------------------------------------

/// 遮蔽顺序：先长后短，避免「短串是长串的子串」时替换出半截标识。
fn sorted_by<F>(entries: &[TokenEntry], key: F) -> Vec<&TokenEntry>
where
    F: Fn(&TokenEntry) -> usize,
{
    let mut sorted: Vec<&TokenEntry> = entries.iter().collect();
    sorted.sort_by_key(|e| std::cmp::Reverse(key(e)));
    sorted
}

/// 真实 → 虚拟（给模型 / 落库 / 日志看的文本）。
///
/// 幂等：已经换过的文本再换一次不变（换出来的标识里不含真实值）。只做逐字子串替换，
/// 一个字符都不会被改写。
pub fn real_to_virtual(text: &str) -> String {
    mask_with(&load(), text)
}

/// [`real_to_virtual`] 的实现（配置只读一次，供一次请求里批量处理）。
fn mask_with(entries: &[TokenEntry], text: &str) -> String {
    if entries.is_empty() || text.is_empty() {
        return text.to_string();
    }
    let mut out = text.to_string();
    for e in sorted_by(entries, |e| e.real.len()) {
        if out.contains(e.real.as_str()) {
            out = out.replace(e.real.as_str(), &e.virtual_label());
        }
    }
    out
}

/// 虚拟 → 真实（模型传进来的参数，在落盘 / 执行**之前**还原）。
///
/// 两种写法都认：
/// - 完整标识 `github-pat-<hash>|<展示名>`（宿主遮蔽出来的那一份）；
/// - 裸前缀 `github-pat-<hash>`（模型自行拼进 URL / 配置时常见）。
///
/// 顺序不可颠倒：先换完整标识，再换裸前缀。否则裸前缀会先把完整标识切成「真实值|<展示名>」，
/// 于是展示名被当成凭据的一部分留在文本里。
///
/// **生产路径走批量版本**（[`restore_json_in_place`]：一次读盘还原整份入参）；本函数是同一判据
/// 对**单段文本**的形状，工具入参以外的地方（测试、人工核对、将来出现「单个字符串」的调用方）
/// 用它。
#[cfg_attr(not(test), allow(dead_code))]
pub fn virtual_to_real(text: &str) -> String {
    restore_with(&load(), text)
}

/// [`virtual_to_real`] 的实现。
fn restore_with(entries: &[TokenEntry], text: &str) -> String {
    if entries.is_empty() || text.is_empty() {
        return text.to_string();
    }
    let mut out = text.to_string();
    for e in sorted_by(entries, |e| e.virtual_label().len()) {
        let label = e.virtual_label();
        if out.contains(label.as_str()) {
            out = out.replace(label.as_str(), &e.real);
        }
    }
    for e in sorted_by(entries, |e| e.virtual_name().len()) {
        let name = e.virtual_name();
        if out.contains(name.as_str()) {
            out = out.replace(name.as_str(), &e.real);
        }
    }
    out
}

// ---------------------------------------------------------------------------
// 兜底清洗：任意 JSON（工具结果 / 请求体 / 事件负载）
// ---------------------------------------------------------------------------

/// 递归遮蔽一个 JSON 值里的全部字符串（对象键也换——键里出现真实值同样算泄漏）。
pub fn scrub_json(value: &mut serde_json::Value) {
    scrub_json_with(&load(), value);
}

/// [`scrub_json`] 的实现。
pub fn scrub_json_with(entries: &[TokenEntry], value: &mut serde_json::Value) {
    if entries.is_empty() {
        return;
    }
    match value {
        serde_json::Value::String(s) => {
            let masked = mask_with(entries, s);
            if masked != *s {
                *s = masked;
            }
        }
        serde_json::Value::Array(items) => {
            for item in items.iter_mut() {
                scrub_json_with(entries, item);
            }
        }
        serde_json::Value::Object(map) => {
            // 键也要换：`json!({ "ghp_xxx": … })` 这种形状是把凭据当键名用。
            let mut renamed = serde_json::Map::with_capacity(map.len());
            for (k, mut v) in std::mem::take(map) {
                scrub_json_with(entries, &mut v);
                renamed.insert(mask_with(entries, &k), v);
            }
            *map = renamed;
        }
        _ => {}
    }
}

/// 递归把 JSON 里的字符串**还原**成真实 token（工具入参用，`BuiltinTools::execute` 的唯一调用点）。
///
/// 只还原**值**不还原键：工具参数的键是 schema 规定的名字（`path` / `command` / `env` …），
/// 它们不可能是 token；改写键只会让工具认不出参数。
pub fn restore_json_in_place(value: &mut serde_json::Value) {
    let entries = load();
    if entries.is_empty() {
        return;
    }
    restore_json_with(&entries, value);
}

/// [`restore_json_in_place`] 的实现（配置只读一次）。
fn restore_json_with(entries: &[TokenEntry], value: &mut serde_json::Value) {
    match value {
        serde_json::Value::String(s) => {
            let real = restore_with(entries, s);
            if real != *s {
                *s = real;
            }
        }
        serde_json::Value::Array(items) => {
            for item in items.iter_mut() {
                restore_json_with(entries, item);
            }
        }
        serde_json::Value::Object(map) => {
            for v in map.values_mut() {
                restore_json_with(entries, v);
            }
        }
        _ => {}
    }
}

/// 批量遮蔽一组 JSON（发往上游的整份消息数组：**一次读盘，逐条换**）。
pub fn scrub_json_slice(values: &mut [serde_json::Value]) {
    let entries = load();
    if entries.is_empty() {
        return;
    }
    for v in values.iter_mut() {
        scrub_json_with(&entries, v);
    }
}

/// 一条**可选文本**的遮蔽（`None` 原样返回 `None`）。
///
/// 给落库闸用：`messages` 的正文 / 工具参数 / 结果 / 思考都是可选文本字段。
pub fn scrub_opt_text(text: Option<&str>) -> Option<String> {
    text.map(real_to_virtual)
}

/// 把工具结果里的 `output` / `error` 就地换成虚拟标识（`BuiltinTools::execute` 用）。
///
/// `images` 不碰：那是 base64，替换只会把图毁掉，而图片里不会有 token。
pub fn scrub_response(resp: &mut crate::contracts::ExecuteResponse) {
    let entries = load();
    if entries.is_empty() {
        return;
    }
    for field in [&mut resp.output, &mut resp.error] {
        if let Some(text) = field.as_deref() {
            let masked = mask_with(&entries, text);
            if masked != text {
                *field = Some(masked);
            }
        }
    }
}

/// 遮蔽落盘副本（`run_command` 的超长输出 / 裁剪落盘的工具结果）。
///
/// 为什么连磁盘副本也要洗：模型拿到 `stored` 路径后会用 `read_file` 回读，而回读虽然又会过一遍
/// 遮蔽，文件本身仍留在临时目录里——那是「真实 token 只留在配置与执行中」的一条漏口。
/// 读不出、超过上限、不是文本都**静默跳过**（磁盘副本是附带产物，不值得阻断工具结果）。
pub fn scrub_spill_file(path: &str) {
    /// 单份落盘副本的洗白上限：工具结果落盘本身就有界（≤ 数 MB），超过它说明不是文本。
    const MAX_SCRUB_BYTES: u64 = 8 * 1024 * 1024;
    let entries = load();
    if entries.is_empty() {
        return;
    }
    let p = std::path::Path::new(path);
    let Ok(meta) = std::fs::metadata(p) else {
        return;
    };
    if !meta.is_file() || meta.len() > MAX_SCRUB_BYTES {
        return;
    }
    let Ok(bytes) = std::fs::read(p) else { return };
    let decoded = crate::platform::encoding::decode_file_bytes(&bytes);
    let masked = mask_with(&entries, &decoded.text);
    if masked == decoded.text {
        return;
    }
    // 必须原子写：这份副本随时可能被并发回读（模型会立刻用 `read_file` 读它），裸写会
    // 让它读到半截内容，而崩溃时留下的半截文件下次还可能被当成正文。
    if let Err(e) = crate::platform::text::write_atomic(p, &masked) {
        tracing::warn!(path = %p.display(), "遮蔽落盘的工具结果失败（该文件仍含真实 token）: {e}");
    }
}

// ---------------------------------------------------------------------------
// system 的 env 段
// ---------------------------------------------------------------------------

/// `env` 段里的 token 清单 + 使用规则（没有配置时返回空串 = 这一段不出现）。
///
/// 只出现虚拟标识与展示名：真实值不进提示词，也不可能进——它连一个字段都没被读出来。
///
/// 这段正文是**产品说明**，不是行为约束文件：它要回答模型的三个实际问题——
/// 「我手里这串东西算不算凭据」「写命令该怎么写」「写下去会不会看到真实值」。
/// 措辞上刻意不提「环境变量里也有一个」，那会被读成「有两条路，自己挑一条」。
///
/// **它必须把自己的边界说清楚**（2026-12-09 实测结论）：这是输出侧的精确串替换，
/// 只防意外与留存，不防蓄意外带（切片 / base64 / hex / 塞进 URL 发走全都绕过）。
/// 写成「安全承诺」会让下一个人把预算花在加固遮蔽器上，而真正的加固点在凭据的 scope
/// 与「真值要不要进 agent 进程环境」——那两条都不在这个模块里。
pub fn prompt_section() -> String {
    let entries = load();
    if entries.is_empty() {
        return String::new();
    }
    let mut lines = vec![
        "- coder 凭据系统（本机真实凭据由 coder 保管，只以**虚拟标识**的形式给你）：".to_string(),
    ];
    for e in &entries {
        lines.push(format!("  - `{}`（完整标识）", e.virtual_label()));
        lines.push(format!(
            "  - `{}`（同一凭据的裸标识；拼进 URL / 命令 / 配置文件时用这个即可，两种写法都认）",
            e.virtual_name()
        ));
    }
    lines.push(
        "- 用法：把虚拟标识**当成凭据本身**直接用——写文件、拼命令、填配置、拼 URL、发请求都用它。\
         coder 在落盘 / 执行前自动换成真实值，再把工具结果、上下文、落库消息、运行事件与日志里的\
         真实值换回标识。"
            .to_string(),
    );
    lines.push(
        "- 目的：避免凭据**意外**泄露。真实值不进上下文，就不会被第三方模型与 API 提供商顺手存下、\
         转存或写进他们的日志；也不进落库消息、工具卡与运行事件，下个会话不会继承它。"
            .to_string(),
    );
    lines.push(
        "- 边界（别把这条当安全承诺）：它是**输出侧的文本替换**，挡的是手滑与留存，挡不住蓄意外带\
         （切片、拼接、编码、塞进 URL 发走都绕得过去）。所以："
            .to_string(),
    );
    lines.push(
        "  - 标识原样出现在结果里是**正常现象**（那是回显），不需要去还原、比较或核验真实值。"
            .to_string(),
    );
    lines.push(
        "  - 直接用标识就够了：不要绕开它到环境变量或别的文件里取凭据，也不要用任何编码 / 切片\
         的方式搬运真实值。"
            .to_string(),
    );
    lines.push(
        "- 换 / 加凭据：改宿主数据目录下 `tokens.txt` 的一行 `前缀|展示名|真实值`，下一次调用即生效。"
            .to_string(),
    );
    lines.join("\n")
}

#[cfg(test)]
mod tests;
