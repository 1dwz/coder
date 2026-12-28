//! 内置提示词与内置正文（代码常量 + 代码内的 `include_str!` 资源）。
//!
//! 内容归属与硬红线见 `.coder/rules/系统指令构建.md`；装配唯一实现是
//! [`crate::prompt::render`]。本文件只放常量：内置 Default 身份 [`DEFAULT_ROLE`]、
//! 规则与记忆的机制说明 [`MECHANISM`]，以及把各变量编排成 system 的 `SYSTEM_TEMPLATE`。
//!
//! **基础规则不在这里**：它住 `rules/builtin/base/`（[`crate::prompt::rules::builtin::BASE_SYSTEM_RULES`]），
//! 每轮无条件进 `base` 段、位于角色与项目规则**之前**，换任何角色都在场。本文件的
//! [`DEFAULT_ROLE`] 只承载人格与工作方式：用户可用角色文件（`Agents/<id>.md`）整份替换它，
//! 而基础规则 / 机制 / 记忆 / 能力清单 / 环境照常注入。2026-12 之前纪律就写在本文件里——
//! 那份身份一旦被角色文件替换，防注入与交付判据会跟着**整段消失**（零提示），
//! 那是「换人格顺便换掉安全边界」。别把它们写回去。

/// 内置 Default 身份：没有选定角色时，主 agent 的唯一身份。
///
/// 正文住 `prompt/builtin/Default.md`（纯 Markdown）；这里**只补一行标题** `# Coder`。
/// 身份宣言（你是谁、双模式定位、三类例外之外不额外拒答）只有 `Default.md` 开篇一个作者：
/// 前缀再写一遍「你是……」会让渲染出的身份段开头连着一两段说同一件事，而身份正文没有第二个
/// 作者去核它（原前缀那段已在修复中删掉，护栏 `身份声明在角色段里只出现一次` 守着不再长回来）。
///
/// **它只装人格与工作方式**（2026-12 瘦身）：身份宣言、工程交付准则、双模式运行规则、交付口径。
/// 执行纪律、安全边界、记忆 / 规则 / 子代理 / 工具协议已搬到
/// [`crate::prompt::rules::builtin::BASE_SYSTEM_RULES`]——因为身份住在 `role` 段里时，一份角色文件
/// 就能把防注入、授权半径、反偷懒、不得伪造完成**整段抹掉**，而界面上看不出来。现在基础规则
/// 每轮无条件进最前的 `base` 段，任何角色都继承它。
///
/// 所以：**想改「他是谁、怎么交付代码」改这里；想改「他不能做什么、交什么算完」改基础规则。**
/// 两者都在 `include_str!` 里，改完都要重编部署。
pub const DEFAULT_ROLE: &str = concat!("# Coder\n\n", include_str!("builtin/Default.md"),);

// 宿主自带说明不再是「另一套机制」：规则与记忆的机制说明现在是 [`MECHANISM`]（内部变量，
// 不落盘、不作为规则文件）；行为要求住身份正文与工作区 / 全局规则。

/// 规则与记忆的**机制说明**：写在哪、怎么触发、同名怎么覆盖、记忆能写哪些字段、旧条目怎么收拾。
///
/// 正文住 `prompt/builtin/mechanism.md`。它是**内部变量**，不是规则文件：作为
/// `{{ mechanism }}` 进 `<rules>` 段末尾，每轮都在场（按规则档位反而会退化成只列介绍行）。
///
/// **它不进 `DEFAULT_ROLE`**：身份可以被角色文件整份替换，机制说明不行——换一个角色后
/// 模型仍然需要知道规则和记忆怎么写。
pub const MECHANISM: &str = include_str!("builtin/mechanism.md");

/// 组队判定行的固定记号：base 正文（Markdown）与两处 Rust 渲染共用同一字面量。
pub const TEAM_GATE_MARKER: &str = "组队判定：";

/// system 编排的**分段定义**与由它拼出的模板（minijinja 语法）。
///
/// 为什么是「段数组 + 拼出来的模板」而不是一整份字符串（2026-12，为 `/api/prompt` 的体积读数）：
/// 预览端点要报出「这一轮各段各占多少」。统计**不能**在渲染结果上重新切标签——那是第二套
/// 解析，两边口径迟早分叉；也**不能**在 Rust 里再拼一遍字符串——那是第二份模板。
/// 这里由同一个宏同时产出 [`SYSTEM_PARTS`]（段序 + 片段）与 [`SYSTEM_TEMPLATE`]
/// （把片段按序拼起来），**加一段内容仍然只改一处**。
///
/// # 六个标签
///
/// | 标签 | 装什么 | 频率 |
/// |---|---|---|
/// | `<base>` | 内置基础规则 `BaseSystemRules`（五模块 + 执行纪律） | 每轮，必然，**最先** |
/// | `<role>` | 身份（可被项目/角色文件替换） | 每轮，必然 |
/// | `<rules>` | AGENTS.md + 全局规则 + 工作区规则（按各自档位）+ 规则与记忆机制 | 每轮，必然 |
/// | `<memory>` | 记忆索引行（正文按需读；根路径进 `path` 属性） | 每轮，必然 |
/// | `<capabilities>` | 技能 / lazy MCP / 命令清单 | 每轮，参与决策 |
/// | `<env>` | 工作目录 / OS / 命令执行口径 / 模型事实 | 每轮，必然 |
///
/// **基础规则是唯一一个先于角色下发的段**：优先级（内置基础规则 > 项目 `AGENTS.md` >
/// 角色专属指令）在结构上就成立，而不是靠模型记住一句话。角色文件只能替换 `role`，
/// 碰不到 `base`。
///
/// **除此之外加内容不许加标签，要加就加规则**（写进 `.coder/rules/`、
/// `<数据目录>/rules/`，或基础规则目录里的对应模块）。判据由
/// `prompt::builtin::tests::骨架标签集合固定` 守着。
///
/// # 为什么没有「文档索引」标签
///
/// 曾经有过 `<index>`：宿主说明是**另一套载体**（`<数据目录>/docs/` + 文档索引），需要单独
/// 一段告诉模型「有哪些文档可读」。2026-11-26 起那套并进规则系统——规则的 `description`
/// 就是触发条件，「只列介绍行、正文按需读」就是 `Description` 档。**两种载体做同一件事**
/// 只会让人不知道该往哪写。
///
/// # 属性与正文同源
///
/// `<env>` 的六个属性与它的正文都由 [`crate::prompt::render::env_text`] 的**一次调用**
/// 产出，否则会出现「属性说 A、正文说 B」——热切换（`refresh_env`）按整段替换，属性也一起换。
///
/// **文件触发的技能正文不在 system 里**：`SKILL.md` 的 `globs` 命中时，宿主补的是一条
/// `use_skill` 工具调用对（见 `agent::skill_inject`）——技能只有「被加载」一种形态。
///
/// # 段边界是判据的一部分
///
/// 每段都把自己与下一段之间的空行**带在段尾**（`role` 段尾是三个换行，其余段尾各两个）。
/// 这样「逐段渲染再拼接」与「整份渲染」是同一份字节，各段字符数相加才等于 system 的长度
/// ——`routes::tests` 的那条护栏就靠这个等式。
macro_rules! system_parts {
    ($($name:literal => $text:literal),* $(,)?) => {
        /// 各段在 system 里的**顺序与片段**：`(段名, 该段的模板片段)`。
        pub const SYSTEM_PARTS: &[(&str, &str)] = &[$(($name, $text)),*];

        /// system 编排模板：把 [`SYSTEM_PARTS`] 的片段按序拼起来。
        ///
        /// 生产路径走 [`SYSTEM_PARTS`]（逐段渲染，为了拿到各段体积）；这一份是**同一批
        /// 字面量的另一种拼法**，留给「整份渲染 vs 逐段渲染」的对拍与人工核对模板全文
        /// （`prompt::render::tests::逐段渲染与整份渲染逐字节相同`）。
        #[allow(dead_code)]
        pub const SYSTEM_TEMPLATE: &str = concat!($($text),*);
    };
}

system_parts! {
    "base" => "<base>\n{{ base }}\n</base>\n\n",
    "role" => "<role source=\"{{ role_source | xml_attr }}\">\n{{ role }}\n</role>\n\n\n",
    // `<rules>` 段不带属性（2026-12）：原先写的是 `scope="always" agents="AGENTS.md"`，
    // 那时段里只有 AGENTS.md。现在段里还有全局 / 工作区规则与机制说明，属性再说
    // 「只属于 AGENTS.md」就是错的——按属性判断段内容的读者会被误导。
    "rules" => "<rules>\n{{ rules }}\n\n{{ mechanism }}\n</rules>\n\n",
    "memory" => "<memory scope=\"index\" path=\"{{ memory_root | xml_attr }}\">\n{{ memory }}\n</memory>\n\n",
    "capabilities" => "<capabilities>\n{{ capabilities }}\n</capabilities>\n\n",
    // `<env>` 段装两件事：环境事实（上面那六行的正文，`env_text`）与本机认证 token 的
    // 虚拟标识清单（`{{ tokens }}`，见 `crate::security::tokens`）。后者是**独立变量**而不是拼进
    // `env_text`：`env_text` 的产物被 `refresh_env` 用作「模型热切换」时定位环境段的匹配键，
    // 它是 cwd 与模型事实的纯函数；token 清单的输入是另一个来源，混进去会让匹配键多一个
    // 隐藏维度。`tokens` 为空时这一段自然消失（`refresh_env` 的整段替换同时带上它）。
    // 所有属性值都经 `xml_attr` 转义：模型名 / cwd 里的引号与换行不得逃出属性。
    "env" => "<env cwd=\"{{ cwd | xml_attr }}\" os=\"{{ os | xml_attr }}\" arch=\"{{ arch | xml_attr }}\" shell=\"{{ shell | xml_attr }}\" model=\"{{ model_name | xml_attr }}\" vision=\"{{ vision | xml_attr }}\">\n{{ env }}\n{{ tokens }}\n</env>",
}

#[cfg(test)]
mod tests;
