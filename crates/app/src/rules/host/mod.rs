//! 宿主自带规则的释放：`crates/common/build-in-rules/coder-*.md` → `<数据目录>/rules/`。
//!
//! # 它解决什么
//!
//! system 里那些「查一次就够」的宿主说明（规则怎么写、记忆怎么用、任务怎么推进）不该每轮
//! 注入。它们写成普通规则文件，随版本内嵌进二进制，启动时释放到磁盘，再由**规则系统本身**
//! 按普通规则载入：带 `description` 的就只留一行介绍，模型判断需要时用 `read_file` 读正文。
//!
//! # 与仓库 `docs/` 无关
//!
//! 仓库根的 `docs/` 是给人读的设计说明，**不随二进制发布**，也不进 system。
//! 这里释放的是**给模型读**的说明，只此一套载体（曾经另有一套「释放文档 + `<index>` 索引」，
//! 2026-11-26 整份并入规则系统）。
//!
//! # 三条硬边界
//!
//! 1. **只碰 `coder-` 前缀**。`<数据目录>/rules/` 与用户共享：不带前缀的文件宿主**永不写、
//!    永不删**。释放循环与清理循环都只看同一个判据 [`is_host_rule`]——各写一份必然漂移，
//!    而漂移的表现是「用户的规则被抹掉」。
//! 2. **每次启动先删后写**：
//!    先把 `<数据目录>/rules/` 下所有 `coder-*.md` 删干净，再按内嵌清单整份写回。
//!    `coder-*` 是宿主发布的提示词内容，按旧说明书干活比「覆盖了用户的标注」贵得多。
//!    用户想长期保留的东西应写在不带前缀的文件里。
//! 3. **失败不阻塞启动**：目录不可写只 `warn!`（与日志落盘、预设播种同一原则）。
//!
//! # 为什么覆盖不需要版本比较
//!
//! 无条件幂等写之后，「落后于内置版本」这个状态不存在了，于是也不需要 `.version` 文件与
//! health 的 `stale` 字段——多一套版本比较就多一个会错的地方。

use common::EmbeddedRules;

/// 宿主规则的文件名前缀。**这是宿主与用户规则的唯一分界线**。
pub const PREFIX: &str = "coder-";

/// 只认 `.md`（与规则、记忆同一扩展名口径）。
const EXT: &str = ".md";

/// 文件名是否归宿主所有。
///
/// 判据只看前缀，不看内容、不看目录深度——用户想保留什么，避开这个前缀即可。
pub fn is_host_rule(file_name: &str) -> bool {
    file_name.starts_with(PREFIX)
}

/// 取一份宿主规则的内嵌原文（`file_name` 是落盘用的文件名，不带目录）。
///
/// 与 [`release`] 同一口径：只认 `coder-*.md`，取不到就是 `None`。测试用它核对
/// 「这份规则真的编译进了二进制」——内嵌清单是编译期快照，只看仓库里的文件会判绿。
#[cfg(test)]
pub fn embedded(base: &str) -> Option<String> {
    if !is_host_rule(base) || !base.to_ascii_lowercase().ends_with(EXT) {
        return None;
    }
    EmbeddedRules::iter()
        .find(|path| file_name(path).as_deref() == Some(base))
        .and_then(|path| EmbeddedRules::get(&path))
        .and_then(|file| String::from_utf8(file.data.into_owned()).ok())
}

/// 内嵌路径的文件名部分（`a/b/c.md` → `c.md`）。rust-embed 一律用 `/`。
///
/// 释放循环用它取落盘名：`get()` 要的是**完整路径**，而落盘与判据用**文件名**，
/// 两处各写一次变形就会漂移成「清单里 6 份、落盘 2 份」。
fn file_name(path: &str) -> Option<String> {
    path.rsplit('/').next().map(str::to_string)
}

/// 把宿主规则同步到 `<数据目录>/rules/`：**先删光 `coder-*.md`，再整份释放内嵌清单**。
///
/// 返回实际写出的文件名（供日志与测试断言）。**调用方不得因为 `Err` 中断启动**。
///
/// 为什么是「先删后写」而不是「逐份覆盖 + 事后清扫旧文件」（2026-11 操作者要求）：
/// 逐份覆盖只保证「这一版有的文件是对的」，上一版留下、这一版已删掉的文件必须另写一段
/// 清理循环兜——两段逻辑各看一次前缀就多一处漂移面。先清后写只有一个方向：
/// **磁盘 = 内嵌清单**，「清单有磁盘没」与「磁盘有清单没」两种不一致同时不存在。
///
/// 写的是**中文内容的规则文档**，必须先过 [`crate::text::looks_binary`] 的反面：判断二进制的
/// 那套启发式会把它们逐份判成二进制（实测 2026-11-26：6 份里只有 2 份没被拦住，落盘清单
/// 少 4 份且不报错）。这些文件是**我们自己**编译进二进制的文本，判据在这里没有任何价值。
pub fn release() -> anyhow::Result<Vec<String>> {
    let dir = crate::paths::rules_dir();
    std::fs::create_dir_all(&dir)?;
    clear_host_rules(&dir);
    let mut names: Vec<String> = Vec::new();
    for path in EmbeddedRules::iter().map(|n| n.to_string()) {
        let Some(base) = file_name(&path) else {
            continue;
        };
        if !is_host_rule(&base) || !base.to_ascii_lowercase().ends_with(EXT) {
            continue;
        }
        let Some(file) = EmbeddedRules::get(&path) else {
            tracing::warn!(path = %path, "内嵌条目取不到内容");
            continue;
        };
        // 原子写：崩在半路不会留下半份 `coder-*.md` 被模型当完整规则读。
        crate::text::write_atomic_bytes(&dir.join(&base), &file.data)?;
        names.push(base);
    }
    names.sort();
    tracing::info!(dir = %dir.display(), count = names.len(), "已释放宿主自带规则");
    Ok(names)
}

/// 删掉目录里**所有** `coder-*.md`（释放前的一次性清空）。
///
/// 范围严格限定在 [`is_host_rule`]：不带前缀的文件宿主**永不删**。失败逐条 warn，
/// 不因此中止释放——残留一份旧文件比整批新规则写不进去好得多。
fn clear_host_rules(dir: &std::path::Path) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if !is_host_rule(&name) {
            continue;
        }
        match std::fs::remove_file(e.path()) {
            Ok(()) => tracing::debug!(file = %name, "启动同步：已清掉旧宿主规则"),
            Err(err) => tracing::warn!(file = %name, "清旧宿主规则失败（将直接覆盖）: {err}"),
        }
    }
}

#[cfg(test)]
mod tests;
