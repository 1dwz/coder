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
    // 判据必须是「指向本测试所在的源文件」，**不能写死文件名**：
    // 这个用例原先住在 `panic_guard.rs` 里，断言 `loc.contains("panic_guard.rs")`；
    // 测试搬到 `panic_guard/tests.rs` 后，`location().file()` 变成 `panic_guard/tests.rs`，
    // 含不了 `panic_guard.rs` 了（作为子串也不成立：多了一个 `/` 前缀分隔的目录段）。
    // 用 `file!()` 让判据自动跟着文件走——它描述的是「位置指向触发 panic 的那个文件」，
    // 与测试住在哪里无关。
    let here = file!();
    assert!(
        loc.starts_with(here),
        "位置应指向本文件（期望以 {here} 开头）: {loc}"
    );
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
