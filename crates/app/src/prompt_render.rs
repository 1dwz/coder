//! system 装配：用 minijinja 把**角色 / 行为契约 / 工程事实 / 规则 / 记忆 / 环境**编排成 system 全文。
//!
//! # 为什么是模板引擎
//!
//! 旧实现只做两处 `str::replace`（`{{env}}` / `{{project_context}}`），且**宿主自己决定**
//! 缺段补在末尾。两个后果：① 想加一段新的系统内容就得改 Rust 拼接代码，装配知识散在
//! `agent::render_system` 里；② 「角色 / 规则 / 记忆」三者的相对位置由代码定，作者无法表达。
//!
//! 现在编排只在模板里（[`crate::prompt_builtin::SYSTEM_TEMPLATE`]）：加一段内容 = 加一个
//! 变量并在模板里放位置。Rust 只负责**取值**与**渲染**。
//!
//! # 变量
//!
//! | 变量 | 来源 |
//! |---|---|
//! | `role` | 内置 [`crate::prompt_builtin::DEFAULT_ROLE`]，可被 `.coder/system.md` / `.pi/system.md` 替换 |
//! | `instructions` | 内置 [`crate::prompt_builtin::DEFAULT_INSTRUCTIONS`]（不可覆盖） |
//! | `engineering_facts` | 内置 [`crate::prompt_builtin::ENGINEERING_FACTS`]（不可覆盖） |
//! | `rules` | `AGENTS.md` 全文 + 全局规则 + 工作区规则（按各自档位） |
//! | `memory` | 记忆库介绍行（正文按需 `read_file`） |
//! | `env` | 工作目录 + OS/ARCH + 本轮模型事实 |
//!
//! # 项目覆盖只替换角色
//!
//! `.coder/system.md`（或 `.pi/system.md`）**只替换 `role` 这一个变量**，行为契约 / 规则 /
//! 记忆 / 环境照常注入。这是有意的：项目要定制的是「你是什么角色、怎么称呼、怎么交付」，
//! 而行为契约与工作区事实是宿主与工作区各自的职责，把它们一起换掉等于让项目覆盖同时承担
//! 「维护契约」的职责——两份必然漂移，且丢掉的那份不会有任何报错。
//!
//! # 空值不留标记
//!
//! 任一变量为空时渲染成空串，模板里多余的换行由末尾 `trim` 收掉。整份结果逐字节稳定
//! （同一输入同一输出）：system 是上游 KV cache 的前缀，任何抖动都要付钱。

use minijinja::Environment;

/// system 模板的变量。
///
/// 全部借字符串：调用方手里已经是 `String`，这里再复制一份没有收益。
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemVars<'a> {
    /// 角色定义（内置默认，或项目覆盖）。
    pub role: &'a str,
    /// 行为契约（`prompt_builtin::DEFAULT_INSTRUCTIONS`）：任务连续性 / 反惰性 /
    /// 注入防护 / 动作分级 / 完成判定 / 交付质量。
    pub instructions: &'a str,
    /// 工程事实（`prompt_builtin::ENGINEERING_FACTS`）。
    pub engineering_facts: &'a str,
    /// 规则段（`AGENTS.md` + 全局 + 工作区）。
    pub rules: &'a str,
    /// 记忆库介绍行。
    pub memory: &'a str,
    /// 环境段（工作目录 / OS / 模型事实）。
    pub env: &'a str,
}

impl<'a> SystemVars<'a> {
    /// 用内置正文填好固定变量（行为契约 / 工程事实）。
    ///
    /// 这两段是「所有 agent 共享的行为要求与客观事实」——主 agent 与子代理都拿到同一份，
    /// 因此不需要由调用方逐个传入（拆成多个参数只会让每个调用点重复同样的常量名）。
    pub fn with_builtins(role: &'a str, rules: &'a str, memory: &'a str, env: &'a str) -> Self {
        Self {
            role,
            instructions: crate::prompt_builtin::DEFAULT_INSTRUCTIONS,
            engineering_facts: crate::prompt_builtin::ENGINEERING_FACTS,
            rules,
            memory,
            env,
        }
    }
}

/// 支持图片输入时环境段里的那一行：**能力 + 可执行做法**（能看就别说看不了）。
const IMAGE_SUPPORTED_LINE: &str = "- 图片输入：支持 —— `read_file` 读图片会把图片作为多模态输入\
                                     直接发给你，你能看图（不要说自己看不了图片）";

/// 不支持图片输入时环境段里的那一行：说清哪条路走不通（读图直接报错），并给出出路——
/// 不得靠猜画面内容，需要图像信息就让用户换模型。
const IMAGE_UNSUPPORTED_LINE: &str = "- 图片输入：不支持 —— `read_file` 读图片会直接报错；\
                                      不要声称看过图片，也不要凭文件名或字节数猜测画面内容\
                                      （需要图像内容时告诉用户改用支持图片输入的模型）";

/// 生成 `env` 变量：工作目录（反斜杠归一为正斜杠）+ 操作系统/架构 + 当前模型事实。
///
/// 模型事实（[`crate::settings::ModelIdentity`]）由调用方传入**当前 run 解析出的那份配置**：
/// 渲染期不查库、不二次解析模型，否则就会出现「系统提示词说 A、实际请求用 B」——
/// 那正是本段要防的失效形态。`None`（未解析到可用模型）时只有前两行。
///
/// **刻意不含当前时间**：分钟级时间戳会让系统提示词每分钟变化一次，击穿上游 KV cache 前缀复用。
pub fn env_text(cwd: &str, model: Option<&crate::settings::ModelIdentity>) -> String {
    let cwd = cwd.trim().replace('\\', "/");
    let mut lines = vec![
        format!("- 工作目录：{cwd}"),
        format!(
            "- 操作系统：{} ({})",
            std::env::consts::OS,
            std::env::consts::ARCH
        ),
    ];
    if let Some(m) = model {
        let name = one_line(&m.name);
        // 名字为空的配置根本解析不出来（`settings::resolve_model` 只认非空名字）；
        // 这道门只是不让一个残缺的「- 模型：」标题行进入提示词。
        if !name.is_empty() {
            let upstream = one_line(&m.upstream);
            let ask = "被问到「你是什么模型」时以此为准";
            lines.push(if upstream.is_empty() || upstream == name {
                format!("- 模型：{name} —— {ask}")
            } else {
                format!("- 模型：{name}（上游模型 ID：{upstream}；{ask}）")
            });
            lines.push(if m.vision {
                IMAGE_SUPPORTED_LINE.to_string()
            } else {
                IMAGE_UNSUPPORTED_LINE.to_string()
            });
        }
    }
    lines.join("\n")
}

/// 把一个**片段**按变量渲染（不补任何缺失段）。
///
/// 与 [`render`] 的分工：
/// - [`render`] 渲染**整份模板**，失败时退回固定拼接（system 不能为空）；
/// - 本函数渲染**片段**（项目提供的角色段 / 追加段），失败时**按原文返回**并告警——
///   片段写错时丢掉它比丢掉整个 system 代价小得多。
///
/// 为什么要单独一个入口：角色 / 追加文件是用户写的，他们理应能用 `{{ env }}` 这类变量；
/// 而 [`render`] 接收的变量值本身必须按字面保留（否则变量值里的 `{{` 会被意外展开）。
/// 两者不是同一个契约，不能合并。
pub fn render_fragment(fragment: &str, vars: &SystemVars) -> String {
    let mut env = Environment::new();
    env.set_auto_escape_callback(|_| minijinja::AutoEscape::None);
    let out = env
        .template_from_str(fragment)
        .map_err(|e| e.to_string())
        .and_then(|t| {
            t.render(minijinja::context! {
                role => vars.role,
                instructions => vars.instructions,
                engineering_facts => vars.engineering_facts,
                rules => vars.rules,
                memory => vars.memory,
                env => vars.env,
            })
            .map_err(|e| e.to_string())
        });
    match out {
        Ok(s) => collapse_blank_runs(&s),
        Err(e) => {
            tracing::warn!("模板片段渲染失败，按原文保留: {e}");
            fragment.trim().to_string()
        }
    }
}

/// 把已渲染的 system 里的**环境段**就地换成新事实（模型热切换用）。
///
/// 只替换 [`env_text`] 的产物，system 的其余部分（角色 / 规则 / 记忆）逐字节不动——
/// 它们的快照语义是「每个 run 取一次」（改文件从下一个任务起生效），本函数不该顺带刷新它们。
///
/// 返回 `Some(新文本)` = 真的换掉了；`None` = 没换（旧环境段不在 `system` 里，或新旧相同）。
/// 调用方对 `None` 要自己拿主意：本函数无法区分这两种情形，而「system 说的模型 ≠ 本轮请求的
/// 模型」是必须避免的（模型会照着旧事实说自己看不了图片）。
pub fn refresh_env(
    system: &str,
    cwd: &str,
    old: Option<&crate::settings::ModelIdentity>,
    new: Option<&crate::settings::ModelIdentity>,
) -> Option<String> {
    let old_env = env_text(cwd, old);
    let new_env = env_text(cwd, new);
    if old_env == new_env || !system.contains(&old_env) {
        return None;
    }
    Some(system.replacen(&old_env, &new_env, 1))
}

/// 折成一行：内部任何空白（含换行 / 制表）压成单个空格——用户填的模型名若含换行，
/// 列表格式会当场散架（与 `mcp::McpServerConfig::when_use_text` 同一手法）。
fn one_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// 按模板渲染 system 全文。
///
/// 渲染失败**不返回空串**——空 system 会让模型完全失去约束，而这是最难发现的一种故障。
/// 失败时退回「角色 + 规则 + 记忆 + 环境」的固定拼接并 `error!` 告警：顺序与内置模板一致，
/// 作者的自定义编排丢了但内容没丢。
///
/// `auto_escape` 显式关掉：模板没有文件扩展名，minijinja 本不会转义，但把它写成显式设置
/// 是为了防止将来有人给模板起了个 `.html` 名字——那会把提示词里的 `<` `>` 全变成实体。
pub fn render(template: &str, vars: &SystemVars) -> String {
    let mut env = Environment::new();
    env.set_auto_escape_callback(|_| minijinja::AutoEscape::None);
    let rendered = env
        .template_from_str(template)
        .map_err(|e| e.to_string())
        .and_then(|t| {
            t.render(minijinja::context! {
                role => vars.role,
                instructions => vars.instructions,
                engineering_facts => vars.engineering_facts,
                rules => vars.rules,
                memory => vars.memory,
                env => vars.env,
            })
            .map_err(|e| e.to_string())
        });
    match rendered {
        Ok(out) => collapse_blank_runs(&out),
        Err(e) => {
            tracing::error!("system 模板渲染失败，退回固定拼接: {e}");
            fallback_join(vars)
        }
    }
}

/// 去首尾空白，并把**连续空行压成一个**（三个及以上 `\n` → 两个）。
///
/// 为什么必需：模板里变量之间各有一个空行，某个变量为空时就会留下 `\n\n\n\n`
/// ——提示词里一连串空行既浪费 token，也会让模型以为那里本该有内容（刚被删掉）。
/// 只压「三个以上」，保留正常的段间空行。
fn collapse_blank_runs(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut newlines = 0usize;
    for ch in s.trim().chars() {
        if ch == '\n' {
            newlines += 1;
            if newlines > 2 {
                continue;
            }
        } else {
            newlines = 0;
        }
        out.push(ch);
    }
    out
}

/// 模板不可用时的兜底拼接：顺序与 [`crate::prompt_builtin::SYSTEM_TEMPLATE`] 一致。
fn fallback_join(vars: &SystemVars) -> String {
    [
        vars.role,
        vars.instructions,
        vars.engineering_facts,
        vars.rules,
        vars.memory,
        vars.env,
    ]
    .iter()
    .map(|s| s.trim())
    .filter(|s| !s.is_empty())
    .collect::<Vec<_>>()
    .join("\n\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vars<'a>(role: &'a str, rules: &'a str, memory: &'a str, env: &'a str) -> SystemVars<'a> {
        SystemVars::with_builtins(role, rules, memory, env)
    }

    /// 六个变量按模板位置落位，且模板里不留任何字面标记。
    ///
    /// 位置本身是契约：行为契约必须紧跟角色（角色被项目文件替换掉时，契约紧接着成为
    /// 第一条指令），工程事实在契约之后、项目规则之前（事实先于项目细则）。
    #[test]
    fn 变量按模板位置渲染() {
        let out = render(
            crate::prompt_builtin::SYSTEM_TEMPLATE,
            &vars("角色X", "规则Y", "记忆Z", "环境W"),
        );
        let (r, ru, m, e) = (
            out.find("角色X").expect("角色必须在场"),
            out.find("规则Y").expect("规则必须在场"),
            out.find("记忆Z").expect("记忆必须在场"),
            out.find("环境W").expect("环境必须在场"),
        );
        assert!(
            r < ru && ru < m && m < e,
            "顺序须为角色 → 规则 → 记忆 → 环境:\n{out}"
        );
        let facts = out
            .find(crate::prompt_builtin::ENGINEERING_FACTS)
            .expect("工程事实必须在场");
        assert!(
            r < facts && facts < ru,
            "工程事实须在角色之后、规则之前:\n{out}"
        );
        assert!(
            out.contains(crate::prompt_builtin::DEFAULT_INSTRUCTIONS),
            "行为契约必须在场（它不可被项目覆盖）:\n{out}"
        );
        for marker in ["{{", "}}", "{%"] {
            assert!(!out.contains(marker), "不得留下模板标记 {marker}: {out}");
        }
        assert!(out.contains("## 环境"), "环境段标题来自模板:\n{out}");
    }

    /// 空变量渲染成空串，不留空标题或孤立分隔。
    ///
    /// 反向对照：把 `render` 里的 `collapse_blank_runs` 换回 `trim`，`\n\n\n` 断言即红
    /// （模板里变量之间各有一个空行，空变量会留下四个连续换行）。
    #[test]
    fn 空变量不留空段() {
        let out = render(
            crate::prompt_builtin::SYSTEM_TEMPLATE,
            &vars("角色X", "", "", "环境W"),
        );
        assert!(out.contains("角色X") && out.contains("环境W"), "{out}");
        assert!(!out.contains("\n\n\n"), "空变量不得留下连续空行: {out:?}");
        assert_eq!(out, out.trim(), "结果必须去首尾空白");
    }

    /// 模板不可用时退回固定拼接：内容一个不丢、顺序与内置模板一致。
    ///
    /// 这是「模板写坏 = 模型失去全部约束」那条故障的兜底，必须真的验一遍。
    #[test]
    fn 模板写坏时退回固定拼接() {
        let out = render("{% if 未闭合 %}", &vars("角色X", "规则Y", "记忆Z", "环境W"));
        assert!(out.contains("角色X"), "{out}");
        assert!(out.contains("规则Y"), "{out}");
        assert!(out.contains("记忆Z"), "{out}");
        assert!(out.contains("环境W"), "{out}");
        assert!(
            out.find("角色X").unwrap() < out.find("规则Y").unwrap(),
            "兜底顺序须与内置模板一致: {out}"
        );
    }

    /// 角色正文里出现 `{{` 这类字面（讲解模板语法的文档就会）不得被当成模板再渲染一遍。
    ///
    /// 为什么重要：`role` 是**变量值**，不是模板源。若把它塞进模板再渲染，作者写一句
    /// `{{ env }}` 就会意外插进环境段——提示词里多出一份自己没要求的内容。
    #[test]
    fn 角色里的模板记号按字面保留() {
        let out = render(
            crate::prompt_builtin::SYSTEM_TEMPLATE,
            &vars("角色里提到 {{ env }} 这个记号", "", "", "环境W"),
        );
        assert!(out.contains("{{ env }}"), "变量值必须按字面保留:\n{out}");
    }

    /// 模型事实：给定时写明配置名 / 上游模型 ID / 图片能力；缺省时只有前两行。
    ///
    /// 反向对照：把 `env_text` 里 `if let Some(m) = model` 整块去掉，前四条断言即红。
    #[test]
    fn 环境段写明模型身份与图片能力() {
        let id = |name: &str, upstream: &str, vision: bool| crate::settings::ModelIdentity {
            name: name.into(),
            upstream: upstream.into(),
            vision,
        };

        let env = env_text(
            "D:/w",
            Some(&id("DeepSeek V4.1 Flash", "deepseek-v4.1-flash", true)),
        );
        assert!(
            env.contains("- 模型：DeepSeek V4.1 Flash（上游模型 ID：deepseek-v4.1-flash；"),
            "{env}"
        );
        assert!(env.contains(IMAGE_SUPPORTED_LINE), "{env}");
        assert!(
            !env.contains(IMAGE_UNSUPPORTED_LINE),
            "两态不得同时出现: {env}"
        );

        let env = env_text("D:/w", Some(&id("纯文本模型", "text-only", false)));
        assert!(env.contains(IMAGE_UNSUPPORTED_LINE), "{env}");
        assert!(env.contains("read_file"), "{env}");

        // 配置名与上游 id 相同（或 id 为空）→ 不写括号（否则两个名字重复一遍）
        let same = env_text("D:/w", Some(&id("glm-5.3", "glm-5.3", false)));
        assert!(same.contains("- 模型：glm-5.3 —— "), "{same}");
        assert!(!same.contains("上游模型 ID"), "{same}");
        let no_upstream = env_text("D:/w", Some(&id("glm-5.3", "   ", false)));
        assert!(!no_upstream.contains("上游模型 ID"), "{no_upstream}");

        // 名字里带换行 / 多余空白 → 仍是一行（不得撑破列表格式）
        let multiline = env_text("D:/w", Some(&id("name\n\nwith   spaces", "id", false)));
        let model_line = multiline
            .lines()
            .find(|l| l.starts_with("- 模型："))
            .expect("模型行必须在场");
        assert_eq!(
            model_line,
            "- 模型：name with spaces（上游模型 ID：id；被问到「你是什么模型」时以此为准）"
        );

        assert_eq!(
            env_text("D:/w", None),
            format!(
                "- 工作目录：D:/w\n- 操作系统：{} ({})",
                std::env::consts::OS,
                std::env::consts::ARCH
            )
        );
    }

    #[test]
    fn 环境文本无反斜杠无时间词() {
        let with_model = crate::settings::ModelIdentity {
            name: "m".into(),
            upstream: "id".into(),
            vision: true,
        };
        for env in [
            env_text("D:\\MyFiles\\proj", None),
            env_text("D:\\MyFiles\\proj", Some(&with_model)),
        ] {
            assert!(env.contains("D:/MyFiles/proj"));
            assert!(!env.contains('\\'));
            for bad in ["当前时间", "今天", "20"] {
                assert!(!env.contains(bad), "环境文本不得含时间词: {bad}");
            }
        }
    }

    /// 同一输入逐字节稳定：system 是 KV cache 前缀，抖动一次就要重算一次。
    #[test]
    fn 同一输入逐字节稳定() {
        let v = vars("r", "u", "m", "e");
        let t = crate::prompt_builtin::SYSTEM_TEMPLATE;
        assert_eq!(render(t, &v), render(t, &v));
    }

    /// 模型热切换只换环境段，其余逐字节不动。
    #[test]
    fn 刷新环境段不动其余部分() {
        let old = crate::settings::ModelIdentity {
            name: "旧模型".into(),
            upstream: "old".into(),
            vision: false,
        };
        let new = crate::settings::ModelIdentity {
            name: "新模型".into(),
            upstream: "new".into(),
            vision: true,
        };
        let before = render(
            crate::prompt_builtin::SYSTEM_TEMPLATE,
            &vars("角色X", "规则Y", "记忆Z", &env_text("D:/w", Some(&old))),
        );
        let after = refresh_env(&before, "D:/w", Some(&old), Some(&new)).expect("应当替换");
        assert!(after.contains("新模型"), "{after}");
        assert!(!after.contains("旧模型"), "{after}");
        assert!(after.contains("角色X") && after.contains("规则Y") && after.contains("记忆Z"));
        assert!(
            refresh_env(&after, "D:/w", Some(&old), Some(&new)).is_none(),
            "已替换过再调一次不该再换"
        );
    }
}
