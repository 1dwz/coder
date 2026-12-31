//! 队友别名与自动编号。
//!
//! 夹具与 import 由父模块 `subagent::tests` 提供（`use super::*;`）。

use super::*;

/// 申请队友自动生成 `coder-0001` / `coder-0002`，按角色分别编号；删除后序号不复用。
///
/// 反向对照：把 `next_teammate_name` 改成「现有最大号 + 1」→ 删除 `coder-0001` 后
/// 新申请会再次得到 `coder-0001`，第三条断言红。
#[test]
fn 队友自动编号按角色单调且删除后不复用() {
    let _pin = crate::test_support::pin_data_dir("team-name-custom");
    let (state, parent, dir) = with_parent("team-name");
    let rroot = crate::prompt::roles::root();
    std::fs::create_dir_all(&rroot).unwrap();
    std::fs::write(
        rroot.join("helper.md"),
        "---\nname: 帮手\ndispatchable: true\n---\n帮手正文。\n",
    )
    .unwrap();
    let a = super::request(&state, &parent, 0, &json!({ "role": "general-purpose" }));
    assert_eq!(
        a["teammate"]["name"], "general-purpose-0001",
        "第一个队友: {a}"
    );
    let b = super::request(&state, &parent, 0, &json!({ "role": "general-purpose" }));
    assert_eq!(
        b["teammate"]["name"], "general-purpose-0002",
        "第二个队友: {b}"
    );
    let r = super::request(&state, &parent, 0, &json!({ "role": "helper" }));
    assert_eq!(r["teammate"]["name"], "helper-0001", "角色各自编号: {r}");

    let first = a["teammate"]["session_id"].as_str().expect("缺 session_id");
    let dismissed = super::dismiss(
        &state,
        &parent,
        0,
        &json!({ "teammate": "general-purpose-0001" }),
    );
    assert_eq!(dismissed["ok"], true, "空闲队友应可删除: {dismissed}");
    assert!(
        state.db.get_session(first).unwrap().is_none(),
        "会话应被删除"
    );

    let c = super::request(&state, &parent, 0, &json!({ "role": "general-purpose" }));
    assert_eq!(
        c["teammate"]["name"], "general-purpose-0003",
        "删除后不得复用序号（旧上下文里的 general-purpose-0001 不能指向新队友）: {c}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------- 队友生命周期

/// **别名按规则净化，自动号形状被拒绝**。
///
/// 守的失败模式：允许手填 `<角色>-0001` 就等于把「自动号删除后不复用」的保证交回给模型——
/// 旧上下文里的 `coder-0001` 会突然指向一个新队友，而两边都不报错。
///
/// 反向对照：把 `is_auto_name` 的判据删掉（永远返回 false）→ 第二条 `ok:false` 断言红。
#[test]
fn 队友别名净化并拒绝自动号形状() {
    let (state, parent, dir) = with_parent("team-alias");
    let named = super::request(&state, &parent, 0, &json!({ "name": "  My_Agent!!  " }));
    assert_eq!(named["ok"], true, "合法别名应成功: {named}");
    assert_eq!(
        named["teammate"]["name"], "my_agent",
        "别名必须先净化（小写、只留 [a-z0-9_-]）: {named}"
    );
    // `can_spawn` 的主语是**刚建出来的这个队友**，所以它住 `teammate` 对象里；顶层不再有它
    // （挂在顶层会被读成「我这个会话不能再带队」——而申请者此刻一定还能带队）。
    assert_eq!(
        named["teammate"]["can_spawn"], false,
        "`can_spawn` 要描述那个队友不能再带队: {named}"
    );
    assert!(
        named.get("can_spawn").is_none(),
        "顶层不许再带 `can_spawn`（主语错了：申请者本来就能带队）: {named}"
    );
    assert!(
        named["output"]
            .as_str()
            .unwrap_or_default()
            .contains("不提供队友工具"),
        "回执文案要说清「队友会话里不提供队友工具」: {named}"
    );

    let auto = super::request(&state, &parent, 0, &json!({ "name": "coder-0001" }));
    assert_eq!(auto["ok"], false, "自动号形状必须拒绝: {auto}");
    assert!(
        auto["error"]
            .as_str()
            .unwrap_or_default()
            .contains("自动号"),
        "错误要点名理由（否则模型只会换个字母再试）: {auto}"
    );

    let short = super::request(&state, &parent, 0, &json!({ "name": "a" }));
    assert_eq!(short["ok"], false, "过短必须拒绝: {short}");

    // 净化后为空（全是非法字符）同样拒绝，不许生成一个空标题。
    let empty = super::request(&state, &parent, 0, &json!({ "name": "!!!???" }));
    assert_eq!(empty["ok"], false, "净化后为空必须拒绝: {empty}");
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------- 申请队友：别名与 can_spawn

/// **自动号判据必须认含连字符的角色前缀，又不把普通别名误判成自动号**。
///
/// 守的失败模式（实测）：`is_auto_name` 的 `head` 之前不允许 `-`，而 `role_prefix` 保留
/// `-`，于是自定义角色 `rust-reviewer` 的自动号 `rust-reviewer-0001` 被判成「不是自动号」
/// → 别名能精确占用它 → 同名两个会话 → `resolve_teammate` 走到「名字对应多个队友」那条
/// `bail!`，四个工具对这个名字全部报错。
///
/// 反向对照：把 `'-'` 从 `head` 的允许集合里去掉 → 第一条断言红。
#[test]
fn 自动号判据认含连字符的角色前缀() {
    assert!(
        super::is_auto_name("rust-reviewer-0001"),
        "含连字符的角色前缀也是自动号（否则别名能占用它）"
    );
    assert!(super::is_auto_name("coder-0001"), "短前缀的自动号");
    assert!(
        super::is_auto_name("general-purpose-0001"),
        "缺省子代理的自动号（含连字符）"
    );
    assert!(!super::is_auto_name("review-a"), "尾部不是四位数字");
    assert!(!super::is_auto_name("a-b-123"), "三位数不算自动号");
    assert!(!super::is_auto_name("review"), "没有序号");
}

/// **别名重名要拒绝并点名冲突者**，不许静默加后缀、也不许覆盖。
///
/// 反向对照：把 `teammate_name` 里的重名检查删掉 → 本用例第一条 `ok:false` 断言红
/// （会建出两个都叫 `review` 的会话，之后 `assign_task(teammate="review")` 只能靠猜）。
#[test]
fn 队友别名重名要拒绝() {
    let (state, parent, dir) = with_parent("team-alias-dup");
    let first = super::request(&state, &parent, 0, &json!({ "name": "review" }));
    assert_eq!(first["ok"], true, "第一次应成功: {first}");
    let dup = super::request(&state, &parent, 0, &json!({ "name": "review" }));
    assert_eq!(dup["ok"], false, "重名必须拒绝: {dup}");
    let msg = dup["error"].as_str().unwrap_or_default();
    assert!(msg.contains("review"), "错误要点名冲突的名字: {msg}");
    assert!(
        msg.contains("dismiss_teammate"),
        "错误要给一条可执行的出路: {msg}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
