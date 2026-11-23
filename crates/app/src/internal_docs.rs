//! 内置文档的释放：`crates/common/build-in-docs/coder-*.md` → `<数据目录>/docs/`。
//!
//! # 它解决什么
//!
//! system 里那些「查一次就够」的事实（配置在哪、规则四档怎么判、记忆上限多少）不该每轮
//! 注入。它们被写成一份份 markdown，随版本内嵌进二进制，启动时释放到磁盘，模型判断需要时
//! 用 `read_file` 读。system 里只留一份**索引**（文件名 + 体积 + 一行触发条件）。
//!
//! **文件格式与规则、记忆统一**：首部 YAML frontmatter 的 `description` 就是索引里的
//! 触发条件，解析走同一个 [`crate::frontmatter`]（2026-11-19 从 `<!Hit:` 首行改过来）。
//!
//! 设计与判据见 `docs/DESIGN-prompt-modularization.md`；文件格式见
//! `docs/DESIGN-prompt-docs-format.md`。
//!
//! # 三条硬边界
//!
//! 1. **只碰 `coder-` 前缀**。`<数据目录>/docs/` 与用户共享：不带前缀的文件宿主**永不读、
//!    永不写、永不删**。落盘循环、清理循环、索引渲染三处都只看同一个判据
//!    [`is_host_doc`]——各写一份必然漂移，而漂移的表现是「用户的笔记被抹掉」。
//! 2. **每次启动整份覆盖**（与 `models::seed_default` 的「已存在一字不动」相反）：
//!    `coder-*` 是宿主发布的提示词内容，按旧说明书干活比「覆盖了用户的标注」贵得多。
//!    用户想长期保留的东西应写在不带前缀的文件里。
//! 3. **失败不阻塞启动**：目录不可写只 `warn!`（与日志落盘、预设播种同一原则）。
//!
//! # 为什么覆盖不需要版本比较
//!
//! 无条件幂等写之后，「落后于内置版本」这个状态不存在了，于是也不需要 `.version` 文件与
//! health 的 `stale` 字段——多一套版本比较就多一个会错的地方。

use std::collections::BTreeSet;

use common::EmbeddedDocs;

/// 宿主文档的文件名前缀。**这是宿主与用户文档的唯一分界线**。
pub const PREFIX: &str = "coder-";

/// 只认 `.md`（与规则、记忆同一扩展名口径）。
const EXT: &str = ".md";

/// 文件名是否归宿主所有。
///
/// 判据只看前缀，不看内容、不看目录深度——用户想保留什么，避开这个前缀即可。
pub fn is_host_doc(file_name: &str) -> bool {
    file_name.starts_with(PREFIX)
}

/// 内嵌的全部宿主文档名（已排序，逐字节稳定）。
fn embedded_names() -> Vec<String> {
    let mut names: Vec<String> = EmbeddedDocs::iter()
        .map(|n| n.to_string())
        .filter(|n| is_host_doc(n))
        .collect();
    names.sort();
    names
}

/// 把内置文档整份覆盖到 `<数据目录>/docs/`，并清掉内嵌清单里已删的旧 `coder-*`。
///
/// 返回实际写出的文件名（供日志与测试断言）。**调用方不得因为 `Err` 中断启动**。
pub fn release() -> anyhow::Result<Vec<String>> {
    let dir = crate::paths::docs_dir();
    std::fs::create_dir_all(&dir)?;
    let names = embedded_names();
    let mut written = Vec::with_capacity(names.len());
    for name in &names {
        let Some(file) = EmbeddedDocs::get(name) else {
            continue;
        };
        // 原子写：崩在半路不会留下半份 `coder-*.md` 被模型当完整说明书读。
        crate::text::write_atomic_bytes(&dir.join(name), &file.data)?;
        written.push(name.clone());
    }
    sweep_stale(&dir, &names);
    tracing::info!(dir = %dir.display(), count = written.len(), "已释放内置文档");
    Ok(written)
}

/// 删掉目录里**带 `coder-` 前缀但不在内嵌清单里**的旧文档（升级后清单变短的残留）。
///
/// 清理范围严格限定在 [`is_host_doc`]，且只在 `create_dir_all` 成功后的真实目录上执行。
/// 失败逐条 warn，不影响已写出的文件。
fn sweep_stale(dir: &std::path::Path, keep: &[String]) {
    let keep: BTreeSet<&str> = keep.iter().map(String::as_str).collect();
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if !is_host_doc(&name) || keep.contains(name.as_str()) {
            continue;
        }
        match std::fs::remove_file(e.path()) {
            Ok(()) => tracing::info!(file = %name, "已清理内嵌清单里已删除的旧宿主文档"),
            Err(err) => tracing::warn!(file = %name, "清理旧宿主文档失败: {err}"),
        }
    }
}

/// 一个可供渲染的文档条目：文件名 + 体积 + 触发条件。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocEntry {
    /// 文件名（含扩展名）。
    pub name: String,
    /// 字节数（索引里显示成 KB）。
    pub bytes: u64,
    /// frontmatter 里 `description` 的值；没写时为空串。
    pub desc: String,
}

/// 列出 `<数据目录>/docs/` 下的文档：宿主文档（`coder-*`）在前，用户文档在后。
///
/// 两组内部各自按文件名排序——输出进 system，抖动会击穿上游前缀缓存。
///
/// 读不到目录返回空表（那是「还没释放」，不是故障）；单个文件读失败跳过并 warn。
pub fn entries() -> Vec<DocEntry> {
    let mut host: Vec<DocEntry> = Vec::new();
    let mut user: Vec<DocEntry> = Vec::new();
    let Ok(rd) = std::fs::read_dir(crate::paths::docs_dir()) else {
        return Vec::new();
    };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') || !name.to_ascii_lowercase().ends_with(EXT) {
            continue;
        }
        let Ok(meta) = e.metadata() else { continue };
        if !meta.is_file() {
            continue;
        }
        let desc = match std::fs::read(e.path()) {
            Ok(bytes) => description_of(&crate::encoding::decode_file_bytes(&bytes).text),
            Err(err) => {
                tracing::warn!(file = %name, "读取文档首部失败（索引里不显示触发条件）: {err}");
                String::new()
            }
        };
        let entry = DocEntry {
            name: name.clone(),
            bytes: meta.len(),
            desc,
        };
        if is_host_doc(&name) {
            host.push(entry);
        } else {
            user.push(entry);
        }
    }
    host.sort_by(|a, b| a.name.cmp(&b.name));
    user.sort_by(|a, b| a.name.cmp(&b.name));
    host.extend(user);
    host
}

/// 从文件正文里取 frontmatter 的 `description`（与规则、记忆同一口径，见 [`crate::frontmatter`]）。
///
/// 只认**文件首部**：不以 `---` 开头的文件返回空串，正文里出现的 `description:` 不会被误取。
pub fn description_of(text: &str) -> String {
    let head = crate::frontmatter::split(text).head;
    crate::frontmatter::value(head, "description").unwrap_or_default()
}

/// 把文档清单渲染成 system 的 `<index>` 段正文（不含标签本身）。
///
/// 体积显示成一位小数的 KB（`0.6 KB`）：模型只需要「这份大概多长」，精确字节数没有信息量。
pub fn render_index(list: &[DocEntry]) -> String {
    if list.is_empty() {
        return String::new();
    }
    let mut out = String::from(
        "本目录是宿主随版本释放的说明书（`coder-*` 每次启动被整份覆盖）；其余是你自己的文档。\n\
         正文不在这里：需要时用 `read_file` 按文件名读取。\n",
    );
    let host: Vec<&DocEntry> = list.iter().filter(|d| is_host_doc(&d.name)).collect();
    let user: Vec<&DocEntry> = list.iter().filter(|d| !is_host_doc(&d.name)).collect();
    if !host.is_empty() {
        out.push_str("\n宿主文档：\n");
        for d in host {
            out.push_str(&render_line(d));
        }
    }
    if !user.is_empty() {
        out.push_str("\n你的文档：\n");
        for d in user {
            out.push_str(&render_line(d));
        }
    }
    out.trim_end().to_string()
}

/// 一条索引行：`- 文件名（0.6 KB）：触发条件`。
fn render_line(d: &DocEntry) -> String {
    let kb = d.bytes as f64 / 1024.0;
    if d.desc.is_empty() {
        // 没写 `description` 的用户文档：照实说缺什么，不编一个描述出来。
        format!(
            "- {}（{kb:.1} KB）：（无 description，按需自行判断）\n",
            d.name
        )
    } else {
        format!("- {}（{kb:.1} KB）：{}\n", d.name, d.desc)
    }
}

#[cfg(test)]
mod tests;
