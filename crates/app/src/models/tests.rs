//! `models` 的判定口径测试：发现 / 元信息 / 选择与回退 / 落盘默认预设。
//!
//! 这一组测试都**不碰**真实数据目录：`pin_data_dir` 把 `CODER_DATA_DIR` 指向临时目录，
//! 而 `Models` 根是 `data_dir()/Models`——于是一个测试里写的预设不会漏到别的测试或用户机器上。

use super::*;
use crate::test_support::{fresh_temp_dir, open_db};
use tower::ServiceExt;

/// 在临时数据目录下写一个预设：`Models/<id>/system.md`（可选再带一个技能）。
fn write_preset(dir_tag: &str, id: &str, body: &str, skill: Option<&str>) {
    let dir = root().join(id);
    std::fs::create_dir_all(dir.join("skills")).unwrap();
    std::fs::write(dir.join(SYSTEM_FILE), body).unwrap();
    if let Some(name) = skill {
        let sd = dir.join("skills").join(name);
        std::fs::create_dir_all(&sd).unwrap();
        std::fs::write(
            sd.join("SKILL.md"),
            format!("---\nname: {name}\ndescription: 测试技能\n---\n正文"),
        )
        .unwrap();
    }
    let _ = dir_tag;
}

/// 一个带标题、说明与 lean 标记的预设能被完整识别，且**标记与说明不留在正文里**。
///
/// 反向对照：把 `strip_meta` 里的 `continue` 去掉（保留标记行），
/// 本用例的「正文不含标记」断言即红。
#[test]
fn 预设元信息被正确解析且标记不进正文() {
    let data = fresh_temp_dir("models-meta");
    let _pin = crate::test_support::pin_data_dir_at(&data);

    write_preset(
        "meta",
        "通用对话",
        "<!-- tier: lean -->\n<!-- desc: 目标还不明确时的对话档 -->\n# 通用对话\n\n你是对话助手。\n",
        Some("teach"),
    );

    let list = list();
    assert_eq!(list.len(), 1, "只应发现一个预设: {list:?}");
    let p = &list[0];
    assert_eq!(p.id, "通用对话");
    assert_eq!(p.name, "通用对话", "展示名取首行标题");
    assert_eq!(p.description, "目标还不明确时的对话档");
    assert_eq!(p.skill_count, 1, "skills/ 下带 SKILL.md 的子目录计一个");

    // 正文里不得残留标记与说明行：它们只是给宿主看的元信息。
    let body = role_body("通用对话").expect("应读到选中预设的正文");
    assert!(
        !body.contains("tier: lean"),
        "旧档位标记行必须被摘掉: {body}"
    );
    assert!(!body.contains("<!-- desc:"), "说明行必须被摘掉: {body}");
    assert!(body.starts_with("# 通用对话"), "{body}");
    assert!(body.contains("你是对话助手。"));
}

/// 没有 `system.md`、或正文为空白的目录**不算预设**（选中它什么都不会变，列出来只会误导）。
#[test]
fn 缺system_md或空正文的目录不算预设() {
    let data = fresh_temp_dir("models-empty");
    let _pin = crate::test_support::pin_data_dir_at(&data);

    std::fs::create_dir_all(root().join("只有技能").join("skills")).unwrap();
    std::fs::create_dir_all(root().join("空正文")).unwrap();
    std::fs::write(root().join("空正文").join(SYSTEM_FILE), "  \n\t\n").unwrap();
    write_preset("empty", "好的", "# 好的\n\n正文在。\n", None);

    let ids: Vec<String> = list().into_iter().map(|p| p.id).collect();
    assert_eq!(
        ids,
        vec!["好的".to_string()],
        "只有带可用正文的目录才算预设"
    );
}

/// 选中一个不存在的预设必须**报错**，不能静默改成别的：
/// 界面若显示「已切到 X」而实际跑的是默认，用户会以为自己改的东西没生效。
#[test]
fn 选中不存在的预设报错而不是静默降级() {
    let data = fresh_temp_dir("models-select-missing");
    let _pin = crate::test_support::pin_data_dir_at(&data);
    let db = open_db(&fresh_temp_dir("models-select-missing-db"));

    let err = select(&db, "不存在的预设").expect_err("必须报错");
    assert!(err.to_string().contains("不存在"), "{err}");
    assert_eq!(stored(&db), None, "失败的切换不得写进设置");
}

/// 设置里存着的预设被删掉后，`selected` 回退内置默认（`None`），不 panic。
///
/// 删目录是合法动作；让它的后果是「服务起不来」不成比例。
#[test]
fn 选中预设被删除后回退内置默认() {
    let data = fresh_temp_dir("models-vanished");
    let _pin = crate::test_support::pin_data_dir_at(&data);
    let db = open_db(&fresh_temp_dir("models-vanished-db"));

    write_preset("vanished", "临时", "# 临时\n\n正文\n", None);
    assert_eq!(select(&db, "临时").unwrap().as_deref(), Some("临时"));
    std::fs::remove_dir_all(root().join("临时")).unwrap();

    assert_eq!(stored(&db).as_deref(), Some("临时"), "设置里的值还在");
    assert_eq!(selected(&db), None, "但实际可用的是内置默认");
    assert_eq!(role_body("临时"), None, "读不到正文，调用方取内置常量");
}

/// 落盘默认预设：与内置**身份 + 行为契约**逐字对应；**已存在时一个字节都不改**。
///
/// 反向对照：把 `seed_preset` 里的 `if file.exists() { return }` 删掉，
/// 本用例的「用户改动被保留」断言即红——那是升级回滚用户资产的缺陷。
#[test]
fn 落盘默认预设不覆盖用户已改过的副本() {
    let data = fresh_temp_dir("models-seed");
    let _pin = crate::test_support::pin_data_dir_at(&data);

    seed_default("BUILTIN_ROLE_BODY").unwrap();
    let file = preset_dir(SEEDED_DEFAULT_ID).join(SYSTEM_FILE);
    let first = std::fs::read_to_string(&file).unwrap();
    assert!(first.contains("BUILTIN_ROLE_BODY"), "{first}");
    assert!(first.starts_with("# 默认"), "带上展示标题: {first}");
    assert!(
        preset_dir(SEEDED_DEFAULT_ID).join("skills").is_dir(),
        "同时建出 skills/"
    );

    // 用户改过之后再 seed：不得回滚
    std::fs::write(&file, "# 默认\n\nUSER_EDITED\n").unwrap();
    seed_default("BUILTIN_ROLE_BODY").unwrap();
    let second = std::fs::read_to_string(&file).unwrap();
    assert_eq!(second, "# 默认\n\nUSER_EDITED\n", "已存在的副本不得被覆盖");

    // 落盘后的默认预设档位是 full：它与内置默认行为应当逐字一致
    let list = list();
    let p = list
        .iter()
        .find(|p| p.id == SEEDED_DEFAULT_ID)
        .expect("应有落盘副本");
    assert_eq!(p.name, "默认");
}

/// 落盘副本的正文必须**包含它自己引用的那些段**（否则 `see 【X】` 是死指针）。
///
/// 2026-11-18 操作者报的缺陷就是这个：`Models/default/system.md` 只落了
/// `DEFAULT_ROLE`，里面那句 `see 【Scope of Task Rejections】` 在文件里找不到。
/// （该段已于 2026-11-20 整段删除，段头引用不再存在；判据保留——它防的是**下一次**
/// 往身份段里写段头。）
///
/// 反向对照：把 `seed_default` 的 `body` 改回拼一段 `see 【不存在的段】`，本条即红。
#[test]
fn 落盘默认预设的正文自足不留悬空引用() {
    let data = fresh_temp_dir("models-seed-selfcontained");
    let _pin = crate::test_support::pin_data_dir_at(&data);

    seed_default(crate::prompt_builtin::DEFAULT_ROLE).unwrap();
    let text = std::fs::read_to_string(preset_dir(SEEDED_DEFAULT_ID).join(SYSTEM_FILE)).unwrap();

    // 正文里每一处 `【…】` 引用都必须在同一份文件里有对应的段头。
    // 只查 `see 【…】` 不够：同一个段头以后也可能被以别的句式引用。
    //
    // 切片按**字符**而不是字节：`】` 在 UTF-8 里占 3 字节，`find()` 返回的是字节偏移，
    // 直接拿它当区间末端会 panic（char boundary）。首版就是这么挂的。
    let chars: Vec<char> = text.chars().collect();
    let mut missing: Vec<String> = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] != '【' {
            i += 1;
            continue;
        }
        let Some(off) = chars[i..].iter().position(|c| *c == '】') else {
            break;
        };
        let head: String = chars[i..=i + off].iter().collect();
        // 段头自己是一整行（`【X】` 独立成行即定义），行内引用必须有对应定义。
        let defined = text.lines().any(|l| l.trim() == head);
        if !defined {
            missing.push(head);
        }
        i += off + 1;
    }
    assert!(
        missing.is_empty(),
        "落盘副本引用了自身不存在的段: {missing:?}\n正文:\n{text}"
    );
    assert!(
        text.contains(crate::prompt_builtin::DEFAULT_ROLE.trim()),
        "身份正文必须随副本一起落盘"
    );
}

/// 落盘副本不得与切换器里那条内置「默认」撞名（否则下拉出现两个『默认』）。
///
/// 反向对照：把 `SEEDED_DEFAULT_ID` 改回 `default` 并把标题改成 `默认`，本条即红。
#[test]
fn 落盘副本不与内置默认撞名() {
    let data = fresh_temp_dir("models-seed-noclash");
    let _pin = crate::test_support::pin_data_dir_at(&data);

    seed_default("BUILTIN_ROLE_BODY").unwrap();
    assert_ne!(
        SEEDED_DEFAULT_ID, "default",
        "目录名 default 曾是缺陷来源（与内置切换项同为『默认』）"
    );
    let names = list().into_iter().map(|p| p.name).collect::<Vec<_>>();
    assert_eq!(
        names.iter().filter(|n| n.as_str() == "默认").count(),
        1,
        "磁盘上只能有一份叫「默认」的预设: {names:?}"
    );
}

/// `tier` 只由正文里的标记决定；没有标记 = `Full`（默认不改变任何既有行为）。
#[test]
fn 预设正文里的旧档位标记被摘掉() {
    let data = fresh_temp_dir("models-tier-default");
    let _pin = crate::test_support::pin_data_dir_at(&data);
    // 旧版本的档位标记：档位轴已删，这行不能因此漏进提示词。
    write_preset(
        "tier",
        "普通",
        "<!-- tier: lean -->\n# 普通\n\n正文\n",
        None,
    );
    let p = read_preset(&preset_dir("普通")).expect("应读到预设");
    assert!(
        !p.description.contains("tier") && !p.name.contains("tier"),
        "元信息里不得出现标记行: {:?}",
        p
    );
}

/// `skills_dir_of` 与预设目录必须同源（拼错一处会让「预设技能」静默变成空层）。
#[test]
fn 预设技能目录与预设目录同源() {
    let data = fresh_temp_dir("models-skills-dir");
    let _pin = crate::test_support::pin_data_dir_at(&data);
    assert_eq!(skills_dir_of("x"), preset_dir("x").join("skills"));
    assert!(skills_dir_of("x").starts_with(root()));
}

/// 「设置页看到的正文」必须等于「模型实际收到的正文」。
///
/// # 为什么必须走真 `router()`
///
/// 初版这条用例直接调 `strip_meta`——于是把 `model_body` 改回「返回磁盘原文」，
/// 它**照样全绿**（反向对照实测）。那就是假绿：断言的是辅助函数，不是端点。
/// 这里改成真路由 + oneshot，库里的那一次修改才变得可测。
///
/// `GET /api/models/:id/body` 曾经返回磁盘原文（含 `<!-- desc: … -->`），
/// 而 `active_role` 返回的是摘掉标记的那份。两条读取路径各自看着都正常，
/// 差别只在「用户对着预览逐字比对模型行为」时暴露——而那时人会先怀疑模型。
///
/// 反向对照（已实测）：把 `model_body` 里的 `strip_meta` 改回 `text`，本条即红。
#[tokio::test]
async fn 预览正文与实际下发同源() {
    let data = fresh_temp_dir("models-body-same");
    let _pin = crate::test_support::pin_data_dir_at(&data);
    let raw = "<!-- desc: 说明行 -->\n# 甲\n\n正文\n";
    write_preset("same", "甲", raw, None);

    let (state, _dir) = crate::test_support::state("models-body-same-http");
    select(&state.db, "甲").unwrap();

    // ① 端点这一侧：真发一次请求（不含 URL 编码问题——端点名走 `%E7%94%B2`）
    let app = crate::routes::router().with_state(state.clone());
    let req = axum::http::Request::builder()
        .method("GET")
        .uri("/api/models/%E7%94%B2/body")
        .body(axum::body::Body::empty())
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), axum::http::StatusCode::OK, "预览端点应 200");
    let body = crate::test_support::json_body(resp).await;
    let shown = body["body"].as_str().expect("响应应有 body 字段");

    // ② 实际下发这一侧
    let sent =
        role_body(&crate::models::selected(&state.db).expect("应选中甲")).expect("应读到正文");

    assert_eq!(shown, sent, "预览与下发必须逐字相等");
    assert!(!shown.contains("<!-- desc:"), "预览不得带说明行: {shown}");
}
