use super::*;

/// 造一个含 `names` 个技能的目录（每个 = 子目录 + 一份 SKILL.md）。
fn make_skill_dir(tag: &str, names: &[&str]) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("coder-skills-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for n in names {
        let sub = dir.join(n);
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(
            sub.join("SKILL.md"),
            format!("---\nname: {n}\ndescription: {n} 的说明\n---\n正文-{n}"),
        )
        .unwrap();
    }
    dir
}

fn db_with_skills(tag: &str, dir: &std::path::Path) -> (Db, PathBuf) {
    let data = std::env::temp_dir().join(format!("coder-skills-db-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&data);
    let db = Db::open(&data).unwrap();
    db.set_setting("skills_dir", dir.to_string_lossy().as_ref())
        .unwrap();
    (db, data)
}

#[test]
fn 全局技能被加载且正文可读() {
    let global = make_skill_dir("all", &["a", "b"]);
    let (db, data) = db_with_skills("all", &global);

    let scope = resolve_scope(&db, "", None);
    let names: Vec<String> = list_in_dirs(&scope).into_iter().map(|s| s.name).collect();
    assert_eq!(names, vec!["a", "b"]);
    assert!(load_body_in_scope(&scope, "a").unwrap().contains("正文-a"));
    assert!(load_body_in_scope(&scope, "missing").is_none());

    let r = execute_use_skill(&scope, &serde_json::json!({"name": "missing"}));
    assert!(!r.ok);
    assert!(
        r.error.as_deref().unwrap_or("").contains("不存在"),
        "{:?}",
        r.error
    );

    let _ = std::fs::remove_dir_all(&global);
    let _ = std::fs::remove_dir_all(&data);
}

#[test]
fn 技能目录不存在时清单为空() {
    let missing = std::env::temp_dir().join(format!("coder-skills-missing-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&missing);
    let (db, data) = db_with_skills("missing", &missing);
    let scope = resolve_scope(&db, "", None);
    assert!(list_in_dirs(&scope).is_empty());
    let _ = std::fs::remove_dir_all(&data);
}

// ---------------------------------------------------------------------------
// 工作区级技能（`.coder/skills` / `.pi/skills`）：三层优先级
// ---------------------------------------------------------------------------

/// 层标签与序列化名**必须一致**。
///
/// `dirs[].layer` 走 `label()`、`skills[].layer` 走 `Serialize`：两处一旦不一致，
/// 前端就得为同一个概念写两个分支，而写错不会报错——只会让界面把 `Workspace`
/// 当成未知层渲染。反向对照（已实测）：去掉 `#[serde(rename_all = "lowercase")]`
/// → 本用例红。
#[test]
fn 层标签与序列化名一致() {
    for l in [SkillLayer::Workspace, SkillLayer::Pi, SkillLayer::Global] {
        let j = serde_json::to_value(l).unwrap();
        assert_eq!(
            j.as_str(),
            Some(l.label()),
            "label() 与 serde 名字必须在同一处定义"
        );
    }
}

/// 作用域的三层顺序：`.coder/skills` → `.pi/skills` → 全局；`cwd` 为空只剩全局。
///
/// 这个顺序**就是**优先级（`list_in_dirs` 先出现者获胜），因此必须单独钉住：
/// 顺序写反的症状是「项目里那份技能不生效，模型用着全局的旧版」，而清单里名字一模一样，
/// 界面上完全看不出区别。
#[test]
fn 作用域顺序是工作区包pi再包全局() {
    let global = make_skill_dir("scope-order", &["g"]);
    let (db, data) = db_with_skills("scope-order", &global);
    let ws = std::env::temp_dir().join(format!("coder-skills-ws-order-{}", std::process::id()));
    let cwd = ws.to_string_lossy().into_owned();

    let layers = |scope: &Scope| -> Vec<(String, &'static str)> {
        scope
            .dirs
            .iter()
            .map(|(p, l)| (p.to_string_lossy().into_owned(), l.label()))
            .collect()
    };

    let scope = resolve_scope(&db, &cwd, None);
    assert_eq!(
        scope
            .dirs
            .iter()
            .map(|(_, l)| l.label())
            .collect::<Vec<_>>(),
        vec!["workspace", "pi", "global"],
        "层顺序即优先级，写反会让项目级技能静默失效: {:?}",
        layers(&scope)
    );
    assert!(
        scope.dirs[0].0.ends_with(".coder/skills") || scope.dirs[0].0.ends_with(r".coder\skills"),
        "第一层必须是 <.coder/skills>: {:?}",
        layers(&scope)
    );
    assert!(
        scope.dirs[2].0 == global,
        "最后一层必须是全局技能目录: {:?}",
        layers(&scope)
    );

    // cwd 为空（设置页没打开会话的形态）→ 只留全局那一层，不得凭空拼出 `<进程 cwd>/.coder/skills`
    let scope = resolve_scope(&db, "  ", None);
    assert_eq!(scope.dirs.len(), 1, "{:?}", layers(&scope));
    assert_eq!(scope.dirs[0].1, SkillLayer::Global);

    let _ = std::fs::remove_dir_all(&global);
    let _ = std::fs::remove_dir_all(&ws);
    let _ = std::fs::remove_dir_all(&data);
}

/// 三层**叠加**且同名时更具体的那层胜出；不同的技能全都保留。
///
/// 反向对照（已实测会红）：把 `resolve_scope` 的 `dirs` 顺序改成全局在前 → 同名项的
/// `layer` 变成 `global`、`body` 取到全局那份，本用例两条断言同时红。
#[test]
fn 工作区技能覆盖同名全局技能且不同的都保留() {
    let global = make_skill_dir("layer-global", &["shared", "only-global"]);
    let (db, data) = db_with_skills("layer-global", &global);
    let ws = std::env::temp_dir().join(format!("coder-skills-ws-layer-{}", std::process::id()));
    std::fs::create_dir_all(ws.join(".coder/skills")).unwrap();
    // 项目级：一份同名覆盖 + 一份本项目独有
    for (name, body) in [("shared", "项目级正文"), ("only-ws", "本项目独有")] {
        let d = ws.join(".coder/skills").join(name);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(
            d.join("SKILL.md"),
            format!("---\nname: {name}\ndescription: 项目级 {name}\n---\n{body}"),
        )
        .unwrap();
    }
    let cwd = ws.to_string_lossy().into_owned();
    let scope = resolve_scope(&db, &cwd, None);

    let all = list_in_dirs(&scope);
    let names: Vec<&str> = all.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(
        names,
        vec!["only-global", "only-ws", "shared"],
        "三层叠加后不得丢技能，也不得出同名两份"
    );

    // 同名那份必须是项目级的
    let shared = all.iter().find(|s| s.name == "shared").unwrap();
    assert_eq!(
        shared.layer,
        SkillLayer::Workspace,
        "同名技能必须以更具体那一层为准"
    );
    let body = load_body_in_scope(&scope, "shared").unwrap();
    assert!(body.contains("项目级正文"), "正文取错了层: {body}");
    assert!(!body.contains("正文-shared"), "全局那份不该被取到: {body}");

    // 只住全局的技能照常可加载（叠加 ≠ 二选一）
    assert!(load_body_in_scope(&scope, "only-global")
        .unwrap()
        .contains("正文-only-global"));

    let _ = std::fs::remove_dir_all(&global);
    let _ = std::fs::remove_dir_all(&ws);
    let _ = std::fs::remove_dir_all(&data);
}

/// `.pi/skills` 是**兼容层**：它参与叠加，但优先级低于 `.coder/skills`。
///
/// 与身份文件（`.coder/system.md` **整份压过** `.pi/system.md`）不同：技能是可叠加的资产，
/// `.pi/skills` 里那些不该因为项目也建了 `.coder/skills` 就整层消失。
#[test]
fn pi技能目录参与叠加且让位给coder() {
    let global = make_skill_dir("pi-layer", &["g"]);
    let (db, data) = db_with_skills("pi-layer", &global);
    let ws = std::env::temp_dir().join(format!("coder-skills-ws-pi-{}", std::process::id()));
    for base in [".coder/skills", ".pi/skills"] {
        for (name, body) in [
            ("dup", &format!("{base} 的正文")),
            ("only", &format!("{base} 独有")),
        ] {
            let d = ws.join(base).join(name);
            std::fs::create_dir_all(&d).unwrap();
            std::fs::write(
                d.join("SKILL.md"),
                format!("---\nname: {name}\n---\n{body}"),
            )
            .unwrap();
        }
    }
    // `.pi` 那份改成不同名字，才能验证「两层都参与」
    std::fs::rename(ws.join(".pi/skills/only"), ws.join(".pi/skills/only-pi")).unwrap();
    std::fs::write(
        ws.join(".pi/skills/only-pi/SKILL.md"),
        "---\nname: only-pi\n---\n.pi/skills 独有",
    )
    .unwrap();

    let cwd = ws.to_string_lossy().into_owned();
    let all = list_in_dirs(&resolve_scope(&db, &cwd, None));
    let names: Vec<&str> = all.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(
        names,
        vec!["dup", "g", "only", "only-pi"],
        ".pi 层必须参与（only-pi 在场），且同名只留一条"
    );
    // 同名 `dup` 与 `only` 都归 `.coder/skills`（它先扫）
    for n in ["dup", "only"] {
        assert_eq!(
            all.iter().find(|s| s.name == n).unwrap().layer,
            SkillLayer::Workspace,
            "`.coder/skills` 必须压过 `.pi/skills`: {n}"
        );
    }
    assert!(
        all.iter()
            .any(|s| s.name == "g" && s.layer == SkillLayer::Global),
        "全局层仍须在场"
    );

    let _ = std::fs::remove_dir_all(&global);
    let _ = std::fs::remove_dir_all(&ws);
    let _ = std::fs::remove_dir_all(&data);
}

/// `skills_dir` 只覆盖**全局**那一层，工作区两级不受它影响。
///
/// 这条是把「三层」与「设置页那个字段」的职责边界钉死：设置一个绝对路径就把整个技能
/// 发现范围搬到机器别处，是很容易在不报错的情况下发生的事故。
#[test]
fn 设置里的技能目录只覆盖全局层() {
    let global = make_skill_dir("override-global", &["g"]);
    let (db, data) = db_with_skills("override-global", &global);
    let ws = std::env::temp_dir().join(format!("coder-skills-ws-override-{}", std::process::id()));
    let d = ws.join(".coder/skills/project-only");
    std::fs::create_dir_all(&d).unwrap();
    std::fs::write(d.join("SKILL.md"), "---\nname: project-only\n---\n正文").unwrap();

    let cwd = ws.to_string_lossy().into_owned();
    let scope = resolve_scope(&db, &cwd, None);
    assert_eq!(scope.dirs.len(), 3, "覆盖设置不得减少层数");
    assert_eq!(scope.dirs[2].0, global, "全局那一层必须仍是 skills_dir");

    let names: Vec<String> = list_in_dirs(&scope).into_iter().map(|s| s.name).collect();
    assert!(
        names.contains(&"project-only".to_string()),
        "工作区技能不得被 skills_dir 覆盖掉: {names:?}"
    );

    let _ = std::fs::remove_dir_all(&global);
    let _ = std::fs::remove_dir_all(&ws);
    let _ = std::fs::remove_dir_all(&data);
}

// ---------------------------------------------------------------------------
// 文件触发：`globs` → 正文自动进 system（不需要模型先调 `use_skill`）
// ---------------------------------------------------------------------------

/// 造一个带 `globs` 的技能目录：`(目录名, globs 值, 正文)`，`globs` 传空串表示不写该字段。
fn make_skill_dir_with_globs(tag: &str, items: &[(&str, &str, &str)]) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("coder-skills-globs-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for (name, globs, body) in items {
        let sub = dir.join(name);
        std::fs::create_dir_all(&sub).unwrap();
        let globs_line = if globs.is_empty() {
            String::new()
        } else {
            format!("globs: {globs}\n")
        };
        std::fs::write(
            sub.join("SKILL.md"),
            format!("---\nname: {name}\ndescription: {name} 的说明\n{globs_line}---\n{body}"),
        )
        .unwrap();
    }
    dir
}

/// `globs` 命中「本会话读写过的文件」时，该技能被挑出来（正文由注入器补一条 `use_skill`）。
///
/// 两件必须同时成立：① 命中才触发（没写 `globs` 的永不触发）；② 没命中或扩展名不对时
/// 一个都不挑。正文怎么落地在 `agent::tests::命中globs时补一条use_skill调用对` 守。
///
/// 反向对照（已实测会红）：把 `triggered` 里的 `crate::glob::matches` 换成 `g == p`
/// （退化成字面比较），`**/*.ahk` 匹配不上 `scripts/a.ahk`，第一条断言即红。
#[test]
fn 文件命中globs时技能被挑出来() {
    let global = make_skill_dir_with_globs(
        "auto-hit",
        &[
            ("ahk", "**/*.ahk", "AHK_BODY_MARKER"),
            ("nostring", "", "PLAIN_BODY_MARKER"),
        ],
    );
    let (db, data) = db_with_skills("auto-hit", &global);
    let scope = resolve_scope(&db, "", None);

    // 上下文里没有文件 / 只有不相干的文件 → 谁都不触发
    assert!(triggered(&scope, &[]).is_empty());
    assert!(
        triggered(&scope, &["scripts/a.rs".to_string()]).is_empty(),
        "写了 globs 但没命中时不得触发"
    );

    // 读过 .ahk → 只有声明该 globs 的那个被挑出来（未写 globs 的仍在清单里按需加载）
    let hits = triggered(&scope, &["scripts/a.ahk".to_string()]);
    let names: Vec<&str> = hits.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, vec!["ahk"], "只有声明了 globs 的技能才触发");

    // 根目录下的文件同样命中（`**/` 允许零层目录）
    assert_eq!(
        triggered(&scope, &["a.ahk".to_string()]).len(),
        1,
        "`**/*.ahk` 必须命中根目录的 a.ahk"
    );

    let _ = std::fs::remove_dir_all(&global);
    let _ = std::fs::remove_dir_all(&data);
}

/// `globs` 支持逗号分隔多项，且**不需要** `**/` 前缀也能命中根目录文件。
///
/// 这条钉的是「用户的直觉写法」：`*.ahk` 与 `**/*.ahk` 在他们心里是同一件事，
/// 而 `glob::matches` 的 `*` 不跨 `/`——写 `*.ahk` 时子目录里的文件就命中不了。
/// 这里把**实际语义**钉住（只匹配根目录），避免以后有人「顺手放宽」而悄悄改变命中面。
#[test]
fn globs多项与单星语义() {
    let global = make_skill_dir_with_globs(
        "multi",
        &[("both", "**/*.ahk,**/*.ahk2", "B"), ("root", "*.ahk", "R")],
    );
    let (db, data) = db_with_skills("multi", &global);
    let scope = resolve_scope(&db, "", None);

    let names = |t: &str| -> Vec<String> {
        triggered(&scope, &[t.to_string()])
            .into_iter()
            .map(|s| s.name)
            .collect()
    };
    assert_eq!(names("a.ahk2"), vec!["both"], "多项里的第二项也要生效");
    assert_eq!(
        names("sub/a.ahk"),
        vec!["both"],
        "`*.ahk` 不跨目录，只有 `**/*.ahk` 能命中子目录"
    );
    assert_eq!(names("a.ahk"), vec!["both", "root"], "根目录两者都命中");

    let _ = std::fs::remove_dir_all(&global);
    let _ = std::fs::remove_dir_all(&data);
}

/// **仓内交付的技能必须能被真实解析器装进技能面**。
///
/// 为什么需要：`.coder/skills/*/SKILL.md` 是本仓签入的资产，但它们的不变量（frontmatter 能被
/// 解析、`name` 非空、描述不超上限、正文可加载）没有任何门禁在守——拼错 `---`、把
/// `description` 写成多行块、正文超 30 KB，都会**静默**变成「技能列不出来」或「正文被截断」，
/// 而磁盘上文件明明在。
///
/// 反向对照：把某个 SKILL.md 的 frontmatter 结束标记 `---` 删掉 → 本条红（name 为空）。
#[test]
fn 仓内技能全部能被真实解析器加载() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.coder/skills");
    if !root.is_dir() {
        return; // 新克隆的工作区可能还没有项目技能，不是缺陷
    }
    let dir = std::env::temp_dir().join(format!("coder-skill-selfcheck-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let db = crate::db::Db::open(&dir).unwrap();
    let cwd = root
        .parent()
        .and_then(|p| p.parent())
        .expect("定位到仓库根")
        .to_string_lossy()
        .to_string();
    let scope = resolve_scope(&db, &cwd, None);
    let skills = list_in_dirs(&scope);

    let mut checked = 0;
    for entry in std::fs::read_dir(&root).unwrap().flatten() {
        let skill_md = entry.path().join("SKILL.md");
        if !skill_md.is_file() {
            continue;
        }
        let dir_name = entry.file_name().to_string_lossy().to_string();
        let s = skills
            .iter()
            .find(|s| s.name == dir_name)
            .unwrap_or_else(|| {
                panic!(
                    "技能目录 {dir_name} 没被收录（清单里是 {:?}）——frontmatter 解析失败或缺 name",
                    skills.iter().map(|s| &s.name).collect::<Vec<_>>()
                )
            });
        assert!(
            s.description.chars().count() <= MAX_SKILL_DESC_CHARS,
            "{dir_name} 的描述 {} 字超过上限 {MAX_SKILL_DESC_CHARS}（超出部分被截断）",
            s.description.chars().count()
        );
        let body = load_body_in_scope(&scope, &dir_name)
            .unwrap_or_else(|| panic!("{dir_name} 的正文加载不出来"));
        assert!(
            body.len() <= DEFAULT_BODY_LIMIT,
            "{dir_name} 正文 {} 字节超过上限 {DEFAULT_BODY_LIMIT}",
            body.len()
        );
        // 正文不许为空：`frontmatter::split` 在「有开头没有结束分隔行」时把**整份文件**
        // 当头部、正文返回空串——那是静默失效（清单里列着、`use_skill` 却拿到空正文），
        // 只看字节上限永远发现不了。
        assert!(
            !body.trim().is_empty(),
            "{dir_name} 的正文为空——frontmatter 的结束分隔行 `---` 可能缺失，或正文写在了头里"
        );
        checked += 1;
    }
    assert!(
        checked > 0,
        "一个技能都没检查到——路径算错了，这条门禁在空转"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// **正文切分必须与 frontmatter 的权威实现同源**。
///
/// 缺陷形状（2026-11-21 实测）：`skills::body()` 自己用 `text.find("\n---")` + 固定偏移 4
/// 找结束分隔行，而 `frontmatter::split` 的判据是「某行 trim 后**恰为** `---`」。两者在
/// 「行内 `---`」上分叉：`description: x---中` 这样一行会让旧实现把 `---中` 当结束符，
/// 正文从「中」开始，**头里的其余键与正文开头一起消失**，且不报错。
///
/// 同一类偏移在 `frontmatter.rs` 的文件头里记过更严重的形态：偏移落在多字节字符内部
/// 直接 panic（"start/end of range should be a character boundary"），整个任务被强杀。
///
/// 反向对照：把 `body()` 改回自写的 `text.find("\n---")` → 第一条红。
#[test]
fn 正文切分与frontmatter权威解析同源() {
    // ① 行内 `---` 不得被当成结束分隔行
    let inline = "---\nname: a\ndescription: x---中\n---\n正文开头";
    assert_eq!(
        body(inline),
        "正文开头",
        "行内 `---` 被误判成结束分隔行（头里其余键与正文开头一起消失）"
    );
    // ② 正文里的水平分隔线必须原样保留（它在结束符之后）
    let hr = "---\nname: a\n---\n第一节\n---\n第二节";
    assert_eq!(
        body(hr),
        "第一节\n---\n第二节",
        "正文里的分隔线不得被当成结束符（否则后半段被吃掉）"
    );
    // ③ 没有结束分隔行：与权威解析一致——整份当头部，正文为空
    let no_end = "---\nname: a\n正文";
    assert_eq!(
        crate::frontmatter::split(no_end).body,
        "",
        "权威解析认为没有正文"
    );
    assert_eq!(
        body(no_end),
        "",
        "技能正文切分必须与 frontmatter::split 给出同一个答案"
    );
    // ④ CRLF 不得留下行首回车
    assert_eq!(body("---\r\nname: a\r\n---\r\n正文"), "正文");
    // ⑤ 正常文件
    assert_eq!(body("---\nname: a\ndescription: b\n---\n正文"), "正文");
}
