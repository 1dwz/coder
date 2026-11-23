//! 模块文档：本文件是 `tools/shell_focus.rs` 的单元测试。
//!
//! 真去拉一个 GUI 进程是测不动的，所以全部副作用都经 `ShellIo` 注入：
//! 这里用假实现验证「三种现场状态各走哪一档」以及「绝不把没找到报告成成功」。

use super::*;

/// 假的外部世界：记录被调次数，行为可由用例设定。
struct FakeIo {
    running: Option<(u32, usize)>,
    launch_ok: bool,
    focused: std::cell::RefCell<Vec<usize>>,
    launched: std::cell::RefCell<Vec<PathBuf>>,
}

impl FakeIo {
    fn new(running: Option<(u32, usize)>) -> Self {
        Self {
            running,
            launch_ok: true,
            focused: std::cell::RefCell::new(Vec::new()),
            launched: std::cell::RefCell::new(Vec::new()),
        }
    }
}

impl ShellIo for FakeIo {
    fn find_pake(&self) -> Option<(u32, usize)> {
        self.running
    }

    fn launch(&self, exe: &std::path::Path) -> std::io::Result<()> {
        self.launched.borrow_mut().push(exe.to_path_buf());
        if self.launch_ok {
            Ok(())
        } else {
            Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "拒绝访问",
            ))
        }
    }

    fn focus(&self, hwnd: usize) {
        self.focused.borrow_mut().push(hwnd);
    }
}

/// 造一个真实存在的临时文件充当 exe（`bring_to_front` 用 `is_file()` 判存在）。
fn temp_exe(name: &str) -> PathBuf {
    let dir = crate::test_support::fresh_temp_dir(name);
    let p = dir.join("pake-coder.exe");
    std::fs::write(&p, b"stub").unwrap();
    p
}

/// 串行化用到进程级冷却的用例（`ACTION_COOLDOWN` 是全进程共享的）。
///
/// 用 `std::sync::Mutex` 而不是 tokio 的：用例体全同步，不跨 `await`。
static COOLDOWN_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// 每个用例开场拿串行锁并清冷却：`ACTION_COOLDOWN` 是进程级的，不串行就会被
/// 并行跑的邻居用例占掉窗口。返回的 guard 必须活到用例结束（绑给具名变量）。
fn reset() -> std::sync::MutexGuard<'static, ()> {
    let guard = COOLDOWN_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    reset_cooldown_for_test();
    guard
}

#[test]
fn 壳在跑且有窗口时聚焦而不拉起第二个实例() {
    let _g = reset();
    let io = FakeIo::new(Some((15996, 459514)));
    let out = bring_to_front(&io, None, true);
    assert_eq!(out["ok"], true);
    assert_eq!(out["outcome"], "focused");
    assert_eq!(out["pid"], 15996);
    assert_eq!(*io.focused.borrow(), vec![459514]);
    assert!(
        io.launched.borrow().is_empty(),
        "已存在窗口时不得再 spawn 一个实例（Pake 是单实例应用，第二个只会空转）",
    );
}

#[test]
fn 进程在跑但句柄为零时如实报starting且不重复拉起() {
    let _g = reset();
    // 托盘态 / 还在初始化：此时拉到前台没有对象，但**也绝不能**再拉一个实例
    let io = FakeIo::new(Some((15996, 0)));
    let out = bring_to_front(&io, None, true);
    assert_eq!(out["ok"], false, "没聚焦成功就不能报 ok");
    assert_eq!(out["outcome"], "starting");
    assert!(io.focused.borrow().is_empty());
    assert!(io.launched.borrow().is_empty());
}

#[test]
fn 壳没在跑时按配置路径拉起() {
    let _g = reset();
    let exe = temp_exe("coder-shell-focus-launch");
    let io = FakeIo::new(None);
    let out = bring_to_front(&io, Some(exe.to_string_lossy().as_ref()), true);
    assert_eq!(out["ok"], true);
    assert_eq!(out["outcome"], "launched");
    assert_eq!(io.launched.borrow().as_slice(), std::slice::from_ref(&exe));
    assert!(
        io.focused.borrow().is_empty(),
        "刚拉起的进程还没有窗口句柄，不得假装聚焦",
    );
    let _ = std::fs::remove_dir_all(exe.parent().unwrap());
}

#[test]
fn 路径不存在时报missing而不是假成功() {
    let _g = reset();
    let missing = std::env::temp_dir()
        .join("coder-no-such-dir-9f2a")
        .join("pake-coder.exe");
    let io = FakeIo::new(None);
    let out = bring_to_front(&io, Some(missing.to_string_lossy().as_ref()), true);
    assert_eq!(out["ok"], false);
    assert_eq!(out["outcome"], "missing");
    assert!(io.launched.borrow().is_empty(), "路径不存在时不得 spawn");
}

#[test]
fn 拉起失败时把原因如实带出来() {
    let _g = reset();
    let exe = temp_exe("coder-shell-focus-fail");
    let io = FakeIo {
        launch_ok: false,
        ..FakeIo::new(None)
    };
    let out = bring_to_front(&io, Some(exe.to_string_lossy().as_ref()), true);
    assert_eq!(out["ok"], false);
    assert_eq!(out["outcome"], "launch_failed");
    assert!(
        out["error"]
            .as_str()
            .is_some_and(|e| e.contains("拒绝访问")),
        "必须带出系统给的原因，否则用户只能看到「失败了」",
    );
    let _ = std::fs::remove_dir_all(exe.parent().unwrap());
}

#[test]
fn 空路径回落到默认安装位置() {
    assert_eq!(exe_path(None), PathBuf::from(DEFAULT_PAKE_PATH));
    assert_eq!(exe_path(Some("   ")), PathBuf::from(DEFAULT_PAKE_PATH));
    assert_eq!(
        exe_path(Some(r"D:\tools\pake-coder.exe")),
        PathBuf::from(r"D:\tools\pake-coder.exe"),
    );
}

#[test]
fn 结果字符串与is_ok口径一致() {
    assert!(FocusOutcome::Focused.is_ok());
    assert!(FocusOutcome::Launched.is_ok());
    assert!(!FocusOutcome::Starting.is_ok());
    assert!(!FocusOutcome::Missing.is_ok());
    assert!(!FocusOutcome::LaunchFailed.is_ok());
    // 枚举到字符串的映射是前端判定的依据，改名会让文案与状态错位
    assert_eq!(FocusOutcome::Focused.as_str(), "focused");
    assert_eq!(FocusOutcome::Launched.as_str(), "launched");
    assert_eq!(FocusOutcome::Starting.as_str(), "starting");
    assert_eq!(FocusOutcome::Missing.as_str(), "missing");
    assert_eq!(FocusOutcome::LaunchFailed.as_str(), "launch_failed");
}

#[test]
fn 冷却窗口内的连点不再真的拉起_且如实标注throttled() {
    let _g = reset();
    let exe = temp_exe("coder-shell-focus-throttle");
    let io = FakeIo::new(None);
    let first = bring_to_front(&io, Some(exe.to_string_lossy().as_ref()), true);
    assert_eq!(first["ok"], true);
    assert_eq!(io.launched.borrow().len(), 1);
    // 立刻再点一次：真的 spawn 只应该发生过一次
    let second = bring_to_front(&io, Some(exe.to_string_lossy().as_ref()), true);
    assert_eq!(
        io.launched.borrow().len(),
        1,
        "冷却窗口内不得再 CreateProcess 一次（连点会变成连开黑窗）",
    );
    assert_eq!(second["throttled"], true, "必须如实告诉调用方这次没真做");
    let _ = std::fs::remove_dir_all(exe.parent().unwrap());
}

#[test]
fn 冷却期间确定失败的missing不占窗口() {
    let _g = reset();
    // 先攒一个动作窗口
    let io = FakeIo::new(Some((7, 99)));
    bring_to_front(&io, None, true);
    assert_eq!(*io.focused.borrow(), vec![99]);
    // 冷却期内的「路径不存在」仍要如实报 missing（而不是被冷却吞成 launched）
    let missing = std::env::temp_dir()
        .join("coder-no-such-dir-b1e4")
        .join("pake-coder.exe");
    let idle = FakeIo::new(None);
    let out = bring_to_front(&idle, Some(missing.to_string_lossy().as_ref()), true);
    assert_eq!(out["outcome"], "missing");
    assert_eq!(out["ok"], false);
}
