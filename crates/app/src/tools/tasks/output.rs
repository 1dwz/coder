//! 后台任务的输出缓冲与管道采集（有界裁剪 / UTF-8 边界 / ANSI 读取侧剥离）。
//!
//! 为什么单独一个文件：这里回答「进程吐出来的字节怎么变成给模型看的那几行」——
//! 裁剪点、解码边界与读侧清洗各自都有失效形态；而 `mod.rs` 的主体是任务注册表与
//! 生命周期（登记 / 终态收敛 / 看门狗）。
//!
//! 搬出来**语义一行未改**：`append` 的裁剪与前移、`lines_view` 的四元组、采集的
//! 跨块解码与收尾 flush 全部照搬（只把 `OUT_*` 常量改成 `super::` 取）。

use std::sync::Arc;

use super::exec;
use super::{append_to, Task, OUT_TAIL_KEEP, OUT_TEXT_CAP};

/// 有界输出缓冲：超限保留尾部，记录总量供提示。
#[derive(Default)]
pub struct OutBuf {
    pub text: String,
    pub total_bytes: u64,
    pub trimmed: bool,
}

impl OutBuf {
    pub fn append(&mut self, s: &str) {
        self.total_bytes += s.len() as u64;
        self.text.push_str(s);
        if self.text.len() > OUT_TEXT_CAP {
            let mut cut = self.text.len() - OUT_TAIL_KEEP;
            while cut < self.text.len() && !self.text.is_char_boundary(cut) {
                cut += 1;
            }
            self.text.drain(..cut);
            self.trimmed = true;
        }
    }

    /// 按 head/tail 取最多 max 行，返回 (文本, 是否截断, 是否丢失了请求方向的内容, 该侧**真实总行数**)。
    ///
    /// 第三个返回值用于区分「行数超 max 的常规截断」与「缓冲区已因超上限被裁剪，
    /// 请求方向的头部内容**已不可恢复**」：`trimmed=true` 时头部已被 `drain` 丢弃，
    /// 此时 `head` 只能返回现存的起始部分（其实是中段），必须显式告知调用方，
    /// 否则会把中段内容冒充「开头」误导模型。
    ///
    /// 第四个返回值（2026-12 补）：调用方常常只拿 `max + 1` 行去判断「后面还有没有」，
    /// 再把那段交给 `tools::limit::fit` 算「全文 N 行」。fit 只看得到传给它的文本，
    /// 于是「全文 201 行 / 还有 1 行未给出」——而真正没给的是后面几千行。
    /// 真实总量必须由**持有完整缓冲区的那一侧**给出，所以在这里一并返回。
    ///
    /// **ANSI 在这里剥**：本方法是后台任务输出的唯一读取出口（`fmt_task` /
    /// `background_output` / `list_snapshots` / `finish` 取尾后回注会话四条路径全经它）。
    /// 剥在读取侧而不在 `append`：`total_bytes` 记的是进程真实产出，写入侧改写会让读数失真。
    /// 理由与判据见 `text::strip_ansi_str`。
    pub fn lines_view(&self, mode: &str, max: usize) -> (String, bool, bool, usize) {
        let lines: Vec<&str> = self.text.lines().collect();
        let total = lines.len();
        let truncated = total > max || self.trimmed;
        // 头部已被裁剪不可恢复：仅当请求 head 且发生过 trim 时为真
        let head_lost = mode == "head" && self.trimmed;
        let slice: Vec<&str> = if mode == "head" {
            lines.into_iter().take(max).collect()
        } else if total > max {
            lines[total - max..].to_vec()
        } else {
            lines
        };
        let joined = slice.join("\n");
        // 绝大多数输出不含 ESC，`strip_ansi_str` 会零分配直接借回原串。
        let text = match crate::platform::text::strip_ansi_str(&joined) {
            std::borrow::Cow::Borrowed(_) => joined,
            std::borrow::Cow::Owned(clean) => clean,
        };
        (text, truncated, head_lost, total)
    }
}

/// 输出管道归属：stdout / stderr，决定解码后写入哪个缓冲。
#[derive(Clone, Copy)]
pub(super) enum PipeKind {
    Stdout,
    Stderr,
}

/// 为一个输出管道启动采集任务：流式解码（跨块保持多字节字符完整，避免 8192 字节
/// 块边界切断 UTF-8 产生 U+FFFD）后追加进任务的有界缓冲。
///
/// stdout / stderr 共用同一实现，避免两份几乎相同的 reader 循环各自漂移。
pub(super) fn spawn_pipe_collector<R>(
    mut pipe: R,
    task: Arc<Task>,
    is_powershell: bool,
    kind: PipeKind,
) -> tokio::task::JoinHandle<()>
where
    R: tokio::io::AsyncRead + Unpin + Send + 'static,
{
    tokio::spawn(async move {
        use tokio::io::AsyncReadExt;
        let mut buf = [0u8; 8192];
        let mut dec = exec::PipeDecoder::new(is_powershell);
        loop {
            match pipe.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let text = dec.push(&buf[..n]);
                    if !text.is_empty() {
                        append_to(task.as_ref(), kind, &text);
                    }
                }
            }
        }
        let text = dec.finish();
        if !text.is_empty() {
            append_to(task.as_ref(), kind, &text);
        }
    })
}
