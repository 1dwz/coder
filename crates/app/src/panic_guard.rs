//! panic 位置捕获：把「哪一行炸的」变成可落库的事实。
//!
//! ## 为什么单独成模块
//!
//! 这段原先住在 `agent/mod.rs`（3699 行的文件）里，但它与「agent 循环」毫无关系：
//! 它只被 5 处 `catch_unwind` 的收尾路径消费——`agent::spawn_run`、`main.rs` 两处、
//! `resident.rs`、`autopilot` 两处，且全部**只用到这三个函数**。
//! 抽出来的收益不只是行数：位置捕获的语义（装一次 hook / 取用即清空 / 载荷不可 Debug）
//! 属于「进程级诊断基础设施」，与 agent 的执行循环是两个关注点。
//!
//! ## 核心事实：`catch_unwind` 的载荷**不含位置**
//!
//! 默认 panic hook 的 `location()` 只打到 stderr，而本服务不收集 stderr。
//! 实测教训：线上 6 次 panic 落库全是一句
//! `start/end of range should be a character boundary`，没有文件行号
//! → 排查只能靠猜，曾把 `tools/edit` 的切片错误误判成 frontmatter 解析。
//! 因此必须在 panic **发生的那一刻**把 `panic_info.location()` 记下来。

use std::cell::RefCell;

// panic 位置（`文件:行:列`）的线程本地缓存：`catch_unwind` 捕获的载荷不含位置，
// 只能靠 hook 在 panic 发生的那一刻取 `panic_info.location()`。
//
// 为何用线程本地而非全局：多 run 并发时全局槽位会串味（A 的 panic 位置被 B 读走）。
thread_local! {
    static PANIC_LOCATION: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// 安装 panic hook：在 panic 发生瞬间记下 `文件:行:列`，供各收尾路径读取。
///
/// **进程启动时调用一次**（`main.rs`）。不要放进 `spawn_run`：那里每个 run 都
/// `take_hook`/`set_hook` 会在并发 run 之间互相覆盖、恢复错 hook（且 take 全局 hook
/// 与并行 await 天然不匹配）。hook 只额外记录位置，随后仍调用原 hook——
/// 默认 hook 的输出（含 backtrace）行为不变。
pub fn install_panic_location_hook() {
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let loc = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()));
        let _ = PANIC_LOCATION.try_with(|c| {
            if let Ok(mut slot) = c.try_borrow_mut() {
                *slot = loc;
            }
        });
        prev(info);
    }));
}

/// 取出并清除本线程最近一次 panic 的位置（`文件:行:列`）。
///
/// 取用即清空（`take`），避免上一个 run 的位置残留、误配给下一个 run。
/// **唯一实现**：任何收尾路径都必须走这里，不要就地 `PANIC_LOCATION.with(..)`——
/// 两处各写一次必然分叉（一处忘了 take，位置就会串到下一轮）。
/// 反向对照：把 `take()` 改成 `clone()` → `agent::tests::panic位置可被捕获并取出` 红。
pub fn take_panic_location() -> Option<String> {
    PANIC_LOCATION.with(|c| c.borrow_mut().take())
}

/// 从 `catch_unwind` 的 panic 载荷中提取可读文案（`&str` / `String` 两种常见形态）。
///
/// 对其它载荷类型（自定义 panic 值）返回占位文案——**不**尝试 Debug 格式化，
/// 因为 panic 载荷可能不实现 `Debug`，格式化本身会引发二次 panic。
pub fn panic_message(panic: &Box<dyn std::any::Any + Send>) -> String {
    if let Some(s) = panic.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = panic.downcast_ref::<String>() {
        s.clone()
    } else {
        "未知 panic 载荷".to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// hook 装好后，panic 的位置能被取出，且**取用即清空**。
    ///
    /// 顺序很关键：先装静音 hook（不让测试输出变噪音），再让
    /// `install_panic_location_hook` 在它之上链一层；否则原 hook 会打印整段 backtrace。
    #[test]
    fn 位置可被捕获并取出且取用即清空() {
        // 清掉可能由其它用例留下的位置
        let _ = take_panic_location();
        std::panic::set_hook(Box::new(|_| {}));
        install_panic_location_hook();
        let r = std::panic::catch_unwind(|| {
            panic!("用于测试的位置捕获");
        });
        assert!(r.is_err());
        let loc = take_panic_location();
        let loc = loc.expect("hook 必须记下位置");
        assert!(loc.contains("panic_guard.rs"), "位置应指向本文件: {loc}");
        assert!(loc.contains(':'), "格式必须是 文件:行:列: {loc}");
        // 取用即清空：第二次拿到 None（否则上一个 run 的位置会误配给下一个）
        assert!(take_panic_location().is_none(), "取用后必须清空");
        let _ = std::panic::take_hook();
    }

    #[test]
    fn 载荷是字符串与静态串时都能取出() {
        let boxed: Box<dyn std::any::Any + Send> = Box::new(String::from("owned"));
        assert_eq!(panic_message(&boxed), "owned");
        let boxed: Box<dyn std::any::Any + Send> = Box::new("static");
        assert_eq!(panic_message(&boxed), "static");
        // 非字符串载荷给占位文案，不尝试 Debug（可能不实现 Debug，会二次 panic）
        let boxed: Box<dyn std::any::Any + Send> = Box::new(42u8);
        assert_eq!(panic_message(&boxed), "未知 panic 载荷");
    }
}
