//! 文本工具：截断与安全落盘。
//!
//! 此前每个模块各写一份：`agent` / `system_prompt` / `plugins` 三处 `truncate_chars`
//! 逐字节相同，`agents` / `identity` 两处字节截断只差结尾提示语。
//! 提示语属调用方语义，故本模块只提供纯函数，拼接由调用方负责。

/// 原子替换文件内容：先写同目录临时文件，再 `rename` 覆盖目标。
///
/// 直接 `fs::write(目标)` 在中途崩溃/被杀时会留下半截文件；下一次启动解析失败会
/// **静默回退为空配置**（表现为 MCP server / 插件凭空消失）。同一文件系统内
/// `rename` 是原子的——要么旧文件完整，要么新文件完整。
///
/// # 边界：没有 `fsync`，**防进程被杀，不防断电**
///
/// 写完临时文件直接 `rename`，不调 `File::sync_all`。所以它保证的是「**进程**在任意时刻
/// 被杀都不会留下半截文件」——那正是本仓的真实事故形态（看门狗重启、自迭代构建）。
/// 断电/蓝屏时 rename 可能已提交而数据仍在页缓存，那种情况下文件可能变成空或半截。
///
/// 为什么接受这个取舍：本函数的落点是配置（`mcp.json` / `plugins.json` / 设置）与
/// 用户粘贴的临时文件，都能重做；而每次写都 `fsync` 会让「保存设置」多一次同步盘往返，
/// 在本仓最频繁的那些写入（工具结果落盘）上代价明显。**数据库那条路径不走本函数**
/// ——`rusqlite` 自己的事务与 journal 负责持久性，那里不能省。
pub fn write_atomic(path: &std::path::Path, contents: &str) -> anyhow::Result<()> {
    write_atomic_bytes(path, contents.as_bytes())
}

/// 同 [`write_atomic`]，但接受任意字节（粘贴内容不保证是合法 UTF-8）。
///
/// 为什么需要（2026-11-17）：`POST /api/paste` 把用户粘贴的原文（最多 5 MiB）写进
/// `<工作区>/.coder/tmp/paste<ts>.txt`，而它用的是裸 `std::fs::write` ——
/// 进程在写入中途被看门狗强杀就会留下**半截文件**，而那份内容正是用户指望
/// 能按路径读回来的东西。这是「原子写漏一处等于没有」的最后一个漏网者
/// （其余落盘点早已收敛到本模块）。
///
/// 单独一个字节入口而不是把 `write_atomic` 改成泛型：字符串版有 20+ 个调用点，
/// 改成 `impl AsRef<[u8]>` 会让「这里传的是什么」在调用侧不再自明。
pub fn write_atomic_bytes(path: &std::path::Path, contents: &[u8]) -> anyhow::Result<()> {
    let target = resolve_write_target(path);
    let tmp = temp_sibling(&target);
    std::fs::write(&tmp, contents)?;
    // rename 失败时清理临时文件（与 write_atomic_async 同语义），避免残留 .tmp 垃圾
    if let Err(e) = std::fs::rename(&tmp, &target) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e.into());
    }
    Ok(())
}

/// 原子写的真正落点：目标是符号链接/目录联接时解析到最终文件，避免 rename 把链接
/// 本身替换成普通文件（原目标内容不变、链接丢失）。
///
/// 只在 `symlink_metadata` 确实报链接时才 `canonicalize`；悬空链接按原路径处理（写它
/// 会失败或替换链接，由调用方收到错误）。
fn resolve_write_target(path: &std::path::Path) -> std::path::PathBuf {
    match std::fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_symlink() => {
            std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
        }
        _ => path.to_path_buf(),
    }
}

/// 异步版 [`resolve_write_target`]（用 `tokio::fs` 做 stat/canonicalize）。
async fn resolve_write_target_async(path: &std::path::Path) -> std::path::PathBuf {
    match tokio::fs::symlink_metadata(path).await {
        Ok(m) if m.file_type().is_symlink() => tokio::fs::canonicalize(path)
            .await
            .unwrap_or_else(|_| path.to_path_buf()),
        _ => path.to_path_buf(),
    }
}

/// 异步版原子写（用于 async 上下文，如工具执行路径）。
///
/// 与 [`write_atomic`] 同语义：写同目录唯一临时文件 → `tokio::fs::rename` 覆盖。
pub async fn write_atomic_async(path: &std::path::Path, contents: &[u8]) -> std::io::Result<()> {
    let target = resolve_write_target_async(path).await;
    let tmp = temp_sibling(&target);
    tokio::fs::write(&tmp, contents).await?;
    // rename 失败时清理临时文件，避免残留
    if let Err(e) = tokio::fs::rename(&tmp, &target).await {
        let _ = tokio::fs::remove_file(&tmp).await;
        return Err(e);
    }
    Ok(())
}

/// 生成目标文件的同目录临时文件名：`<名>.<pid>.<seq>.tmp`。
///
/// **不用 `with_extension("tmp")`**——那是「替换扩展名」：`a.json` 与 `a.toml` 会同争
/// `a.tmp`（并发写互相覆盖）、`data.db` 会变成语义可疑的 `data.tmp`。追加式命名保证
/// 与目标同名但不同扩展名的文件互不干扰，且 `pid`+进程内序号保证并发唯一。
fn temp_sibling(path: &std::path::Path) -> std::path::PathBuf {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".to_string());
    let tmp_name = format!(
        "{name}.{}.{:04x}.tmp",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed) & 0xffff
    );
    path.with_file_name(tmp_name)
}

/// 去掉 ANSI 颜色转义序列（CSI 形态：`ESC [` … 终止字节 `@`–`~`）。
///
/// # 为什么这必须是**全仓唯一实现**
///
/// 两个毫不相干的出口都要它，而两份实现迟早漂移——漂移的后果是「日志干净了、
/// 工具结果还在脏」这种只修了一半的假象。故实现只在此处，`logging::strip_ansi` 只是转出。
///
/// 1. **日志落盘**：落盘文件要被 grep、被日志工具解析、被贴进 issue，带颜色就是污染。
/// 2. **工具结果**：实测生产库 3245 条 `tool_result` 里 **229 条含 CSI**
///    （5495 个序列 / 约 57 KB），来源是 PowerShell 7 的 `Format-Table` 表头着色。
///    这类结果同时进**落库 + SSE 工具卡 + 之后每一轮 LLM 请求**，脏一次就一直付费。
///
/// **只吞完整 CSI**：不完整序列原样保留（宁留一个字符也不吞正文）；单独的 ESC 不是 CSI，
/// 同样原样保留。判据由 `text::tests` 钉住。
pub fn strip_ansi_bytes(buf: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(buf.len());
    let mut i = 0;
    while i < buf.len() {
        if buf[i] != 0x1b {
            out.push(buf[i]);
            i += 1;
            continue;
        }
        // 从这里开始是一个 ESC 序列。按 **ECMA-48 的形态**分派，而不是只认 CSI：
        // 只认 `ESC [` 时，OSC 超链接（`ls --color` / npm / git / cargo 在现代终端
        // 下都会发 `ESC ]8;;<url> ESC \ <text> ESC ]8;; ESC \`）会整段漏进输出——
        // 用户看到乱码 URL，模型把它当正文复述（2026-11-17 实测）。
        let Some(&kind) = buf.get(i + 1) else {
            out.push(buf[i]); // 孤立 ESC：原样保留
            break;
        };
        match kind {
            // CSI：跳到终止字节 0x40..=0x7E
            b'[' => {
                let mut j = i + 2;
                while j < buf.len() && !(0x40..=0x7e).contains(&buf[j]) {
                    j += 1;
                }
                if j < buf.len() {
                    i = j + 1;
                } else {
                    out.extend_from_slice(&buf[i..]); // 不完整：剩下的原样保留
                    break;
                }
            }
            // OSC：直到 ST（`ESC \`）或 BEL(0x07) 为止（两者都是规范允许的终止符）
            b']' => {
                let mut j = i + 2;
                let mut end = None;
                while j < buf.len() {
                    if buf[j] == 0x07 {
                        end = Some(j + 1);
                        break;
                    }
                    if buf[j] == 0x1b && buf.get(j + 1) == Some(&b'\\') {
                        end = Some(j + 2);
                        break;
                    }
                    j += 1;
                }
                match end {
                    Some(e) => i = e,
                    None => {
                        out.extend_from_slice(&buf[i..]); // 不完整：原样保留
                        break;
                    }
                }
            }
            // 其它双/三字节 ESC 序列（`ESC (` / `ESC )` / `ESC #` 之类带一个中间字节）
            b'(' | b')' | b'*' | b'+' | b'#' | b'%' | b'&' => {
                let j = i + 3; // ESC + 中间字节 + 一个终结字节
                if j <= buf.len() {
                    i = j;
                } else {
                    out.extend_from_slice(&buf[i..]);
                    break;
                }
            }
            // 其余**已知**的二字节 ESC 序列（`ESC =` 换键区 / `ESC >` 回主键区 /
            // `ESC 7` `ESC 8` 存恢复光标 / `ESC c` 复位 / `ESC M` `ESC E` 等）。
            // 只吞这张表里的：不认识的 `ESC x` 原样保留——**不猜作者意图**
            // （既有判据 `去ANSI只吞完整CSI序列不吞正文` 明写了这一条）。
            b'=' | b'>' | b'7' | b'8' | b'c' | b'M' | b'E' | b'D' | b'H' | b'N' | b'O' => i += 2,
            // 不认识的形态：原样保留 ESC 与其后所有内容，不再继续扫描（避免连环误吞）
            _ => {
                out.extend_from_slice(&buf[i..]);
                break;
            }
        }
    }
    out
}

/// [`strip_ansi_bytes`] 的 `&str` 版本（工具结果净化用）。
///
/// 只在**确实含 ESC** 时才分配：热路径上绝大多数工具结果没有控制序列。
/// 删除的字节从 CSI 的 ESC 到终止字节，整段都是 ASCII，**不可能切在多字节字符中间**，
/// 故输出必然是合法 UTF-8；真出现非法结果（实现回归）时退回原串而不丢内容。
pub fn strip_ansi_str(s: &str) -> std::borrow::Cow<'_, str> {
    if !s.as_bytes().contains(&0x1b) {
        return std::borrow::Cow::Borrowed(s);
    }
    match String::from_utf8(strip_ansi_bytes(s.as_bytes())) {
        Ok(clean) => std::borrow::Cow::Owned(clean),
        Err(_) => std::borrow::Cow::Borrowed(s),
    }
}

/// 二进制嗅探：内容**前缀**含 NUL（`\0`）即判为二进制（与 `file(1)` 同一启发式）。
///
/// 只嗅探前 [`BINARY_SNIFF_BYTES`] 字节：配置/指令文件通常很小，前缀命中已足够，
/// 也避免为超大文件整体遍历。NUL 虽在 UTF-8 中合法（U+0000），但普通文本/Markdown
/// 配置里几乎不可能出现，用作二进制指标误判率极低。规则 / 模式 / 身份 /
/// @文件注入四个读入点共用这一个判据，不得各写一份（注意 `tools/exec` 有一处
/// **尾部**嗅探，方向相反，不要合并）。
pub fn looks_binary(bytes: &[u8]) -> bool {
    bytes.iter().take(BINARY_SNIFF_BYTES).any(|&b| b == 0)
}

/// 二进制嗅探的前缀长度（与读入点 8 KiB 的量级一致）。
pub const BINARY_SNIFF_BYTES: usize = 8192;

/// 按**字符数**截断；超长时保留 `max - 1` 个字符并补省略号 `…`。
///
/// 用于注入提示词的描述/错误文案：这些位置按「可见字符」计预算，
/// 且必须保持 UTF-8 合法（`chars()` 天然满足）。
pub fn truncate_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// 按**字节数**截断，截断点回退到最近的 UTF-8 字符边界。
///
/// 用于大段文件内容（指令、身份文件、工具结果）：按字节计上限更贴近实际体积，
/// 且绝不切出半个多字节字符。返回原串的切片，调用方按需拼提示语或 `.to_string()`。
pub fn truncate_bytes(s: &str, limit: usize) -> &str {
    if s.len() <= limit {
        return s;
    }
    let mut end = limit;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// 按字节截断并在**确实截断时**追加提示语（`note` 前会补一个换行）。
///
/// 未超限时逐字节返回原串、不加任何提示——调用方普遍用「结果是否为空」
/// 判断内容有无（如空定义应被跳过），无条件拼接提示语会把空内容变成非空。
pub fn truncate_bytes_with_note(s: &str, limit: usize, note: &str) -> String {
    if s.len() <= limit {
        return s.to_string();
    }
    format!("{}\n{note}", truncate_bytes(s, limit))
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod atomic_tests;
