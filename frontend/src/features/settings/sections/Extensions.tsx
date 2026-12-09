import { useCommands, useRules, useSkills, useTools } from '@/state/query'
import { Badge, Button, Row } from '@/ui'
import { Clamp, Grid, KV, LoadError, Loading, Section, errText } from '@/features/settings/ui'
import { settingsTabInfo } from '@/features/settings/settingsModel'

/**
 * 「扩展」分区：项目规则 / 技能 / 命令（只读清单）。
 *
 * 为什么把这三份只读清单并入同一分区：它们回答的是同一类问题——
 * 「这个工作区里有哪些能被叫来干活的东西」。分开三个一级入口时，用户找「我加的那个
 * 技能为什么不在」要先猜它归哪一档；并在一起后，**看的东西在同一屏**。
 */
/** 错误对象 → 一句话（组件处处要它，收一处）。 */

export function ExtensionsSection({ cwd }: { cwd: string | null }) {
  return (
    <>
      <RulesSection cwd={cwd} />
      <CatalogSection cwd={cwd} />
    </>
  )
}

// ---------------------------------------------------------------------------
// 规则（只读）
// ---------------------------------------------------------------------------

/**
 * 项目规则清单（只读）。
 *
 * 为什么只读：规则是**工作区里的文件**（`AGENTS.md` + `.coder/rules/`），
 * 而「改规则」这件事的落点是编辑器 + `read_file`/`edit_file` 工具链。
 * 在设置里做一个半吊子的规则编辑器（没有 diff、没有语法检查）只会让人写出坏规则。
 * 这里回答的是「现在生效的有哪些、每个走哪一档」——那是排查「我的规则没生效」的第一问。
 *
 * ## 字段名一律取后端原值（驼峰的 `alwaysApply` / `source`）
 *
 * 2026-11 实测缺陷：这里曾读 `r.always_apply` 与 `r.path`，而后端发的是
 * `alwaysApply` 与 `source`。后果是三处**同时**发生且都不报错：
 * ① 所有规则（含 `alwaysApply: true` 的 AGENTS.md）都显示「按需」；
 * ② 路径列永远空白（`<code>` 里是 `undefined` 渲染出的空串）；
 * ③ `key={r.path}` 全为 `undefined` → React 重复 key 警告，行可能被静默吞掉。
 *
 * ## 档位用后端下发的 `apply`，不在前端重算
 *
 * 四档判定（always > glob > description > manual）的唯一实现在后端
 * `rules::Rule::apply`。前端若按 `alwaysApply` 自己推一遍，两边一旦分叉，
 * 界面就会展示一个「模型实际没收到正文」的虚假「恒生效」。徽标只是那个值的投影。
 */
function RulesSection({ cwd }: { cwd: string | null }) {
  const { data, isLoading, error, refetch } = useRules(cwd)
  return (
    <Section
      ico={settingsTabInfo('extensions').ico}
      title="项目规则"
      desc="AGENTS.md（恒全量）+ 全局与工作区两层的 .coder/rules/。同名时工作区那份胜出。"
      actions={
        <Button size="sm" tone="ghost" onClick={() => void refetch()}>
          刷新
        </Button>
      }
    >
      {!cwd ? (
        <p className="f-set__hint">先打开一个会话：规则按工作区解析。</p>
      ) : isLoading ? (
        <Loading what="规则" />
      ) : error || !data ? (
        <LoadError what="规则" error={errText(error)} onRetry={() => void refetch()} />
      ) : data.rules.length === 0 ? (
        <p className="f-set__hint">
          这个工作区没有规则文件。模型此刻只按内置身份（一句「我是谁」）与各工具自己的说明办事。
        </p>
      ) : (
        <ul className="f-set__list">
          {data.rules.map((r) => (
            // key 取**来源文件路径**（同层同名规则可能来自不同目录）。缺 path 时退到
            // 名称，两者都没有才用层+名——但**绝不**留 `undefined`（那就是重复 key）。
            <li key={r.source ?? `${r.layer ?? ''}/${r.name}`} className="f-set__row f-set__row--wrap">
              <span className="f-set__strong">{r.name}</span>
              <ApplyBadge apply={r.apply} alwaysApply={r.alwaysApply} />
              {r.layer ? <Badge tone="dim">{r.layer}</Badge> : null}
              <Clamp text={r.description || '（无一行介绍）'} />
              <span className="f-set__spacer" />
              <code className="f-set__path" title={r.source}>
                {r.source}
              </code>
            </li>
          ))}
        </ul>
      )}
    </Section>
  )
}

/**
 * 四档徽标：文案与色调都从后端下发的 `apply` 派生（兜底才看 `alwaysApply`）。
 *
 * 为什么必须区分「按文件匹配」与「按需」：两者的差别是**要不要人做动作**——
 * glob 档只要模型读过匹配的文件就自动进正文，而 description/manual 档要模型自己
 * 想起来去 `read_file`。把两者都写成「按需」会让用户以为规则随时可能静默生效或失效，
 * 而这恰好是「我的规则没生效」最常见的自问。
 *
 * `title` 说明判定依据：档位是三个 frontmatter 字段交互出的结果，不是单个开关。
 */
function ApplyBadge({ apply, alwaysApply }: { apply?: string; alwaysApply?: boolean }) {
  // 后端未给 `apply` 时（旧后端）退化成只看 alwaysApply —— 与 Cursor 的第一档同义。
  const key = apply ?? (alwaysApply ? 'always' : 'manual')
  switch (key) {
    case 'always':
      return <Badge tone="ok" title="alwaysApply: true —— 每轮都注入正文">恒生效</Badge>
    case 'glob':
      return <Badge tone="warn" title="配置了 globs —— 本轮上下文里有文件命中时才注入正文">按文件</Badge>
    case 'description':
      return <Badge tone="dim" title="只有 description —— 仅列一行介绍，正文由模型按需 read_file">仅介绍</Badge>
    default:
      return <Badge tone="dim" title="三个字段都没有 —— 只在被显式提及时生效">需提及</Badge>
  }
}

// ---------------------------------------------------------------------------
// 技能 / 命令 / 工具（只读）
// ---------------------------------------------------------------------------

/**
 * 只读能力清单：技能、命令、工具。
 *
 * 「读不到 ≠ 没有」是这里的核心纪律：任一份清单读取失败时**不得**渲染成
 * 「暂无可加载技能」——那是把故障伪装成事实（旧树实测过：失败时徽标显示 0，
 * 而同一时刻后端返回 10 个）。
 */
function CatalogSection({ cwd }: { cwd: string | null }) {
  const skills = useSkills(cwd)
  const commands = useCommands(cwd)
  const tools = useTools(cwd)

  return (
    <>
      <Section
        ico={settingsTabInfo('extensions').ico}
        title="技能与命令"
        desc="技能用 use_skill 按需加载正文；命令是流程指引，人用 /命令名，模型用 use_command。"
      >
        <Grid min="280px">
          <div className="f-set__col">
            <Row between className="f-set__col-head">
              <span className="f-set__strong">技能</span>
              {skills.error ? (
                <Badge tone="err">—</Badge>
              ) : (
                <Badge tone="dim">{skills.data ? String(skills.data.skills.length) : '…'}</Badge>
              )}
            </Row>
            {!cwd ? (
              <p className="f-set__hint">先打开一个会话：工作区级技能按工作区解析（此处只列全局那一层）。</p>
            ) : null}
            {skills.isLoading ? <Loading what="技能" /> : null}
            {skills.error ? <LoadError what="技能" error={errText(skills.error)} onRetry={() => void skills.refetch()} /> : null}
            {skills.data && skills.data.skills.length === 0 ? (
              <p className="f-set__hint">技能目录下没有任何 SKILL.md。</p>
            ) : null}
            <SkillList rows={skills.data?.skills ?? []} />
            {/* 两层目录的**真实探测**（顺序即优先级）：只列存在的那些，
                否则「我把技能放在 .coder/skills 里为何不生效」这个问题在界面上永远无从回答。
                不带 cwd 时后端只回全局一层，这里也就只显示一行。 */}
            {(skills.data?.dirs ?? []).filter((d) => d.exists).length > 0 ? (
              <ul className="f-set__list">
                {(skills.data?.dirs ?? [])
                  .filter((d) => d.exists)
                  .map((d) => (
                    <li key={d.layer} className="f-set__row f-set__row--wrap">
                      <Badge tone="dim">{LAYER_LABEL[d.layer] ?? d.layer}</Badge>
                      <code className="f-set__path" title={d.path}>
                        {d.path}
                      </code>
                    </li>
                  ))}
              </ul>
            ) : null}
          </div>
          <div className="f-set__col">
            <Row between className="f-set__col-head">
              <span className="f-set__strong">命令</span>
              {commands.error ? (
                <Badge tone="err">—</Badge>
              ) : (
                <Badge tone="dim">{commands.data ? String(commands.data.commands.length) : '…'}</Badge>
              )}
            </Row>
            {!cwd ? (
              <p className="f-set__hint">先打开一个会话：项目级命令按工作区解析。</p>
            ) : commands.isLoading ? (
              <Loading what="命令" />
            ) : commands.error ? (
              <LoadError what="命令" error={errText(commands.error)} onRetry={() => void commands.refetch()} />
            ) : (commands.data?.commands.length ?? 0) === 0 ? (
              <p className="f-set__hint">没有命令定义。</p>
            ) : (
              <ul className="f-set__list">
                {(commands.data?.commands ?? []).map((c) => (
                  <li key={c.name} className="f-set__row f-set__row--wrap">
                    <code>/{c.name}</code>
                    {/* 先写「什么时候用」（`when`），再写「它是什么」（`description`）：
                        两者的先后就是用户做选择时的判据顺序。旧实现只显示 description，
                        「deploy · 部署」「rollback · 回滚」这种平行描述无法区分。 */}
                    <span className="f-set__dim">{c.when || c.description || ''}</span>
                    {c.when && c.description ? (
                      <span className="f-set__dim">· {c.description}</span>
                    ) : null}
                    {c.source ? (
                      <code className="f-set__path" title={c.source}>
                        {c.source}
                      </code>
                    ) : null}
                  </li>
                ))}
              </ul>
            )}
          </div>
        </Grid>
      </Section>

      <Section
        ico={settingsTabInfo('extensions').ico}
        title="工具清单"
        desc="下发给模型的内置 / MCP / 插件工具（只读）。"
      >
        {tools.isLoading ? <Loading what="工具" /> : null}
        {tools.error ? <LoadError what="工具" error={errText(tools.error)} onRetry={() => void tools.refetch()} /> : null}
        {tools.data ? (
          <KV
            rows={[
              // 内置数取 `tools.length`：后端把内置清单放在 `tools` 里，而 `builtin`
              // 是个布尔开关（见 `ToolsResponse` 的注释）。旧写法 `builtin?.length` 恒
              // undefined、靠 `?? tools.length` 兜住——碰巧对，但换一天布局就会显示
              // `undefined 项`。
              { k: '内置', v: `${tools.data.tools.length} 项` },
              { k: 'MCP', v: `${tools.data.mcp_tools?.length ?? 0} 项` },
              { k: '插件', v: `${tools.data.plugin_tools?.length ?? 0} 项` },
              { k: '动态', v: `${tools.data.dynamic_tools?.length ?? 0} 项` },
            ]}
          />
        ) : null}
      </Section>
    </>
  )
}

/**
 * 技能清单。
 *
 * 技能名可以重名（同一个 SKILL.md 的备份目录会重复上报）。两处必须因此做对：
 * - `key` 用 `path`（只按 name 会触发 React 重复 key 警告并可能丢行）；
 * - 重名时补一段来源目录，否则两行看起来完全一样、无法分辨。
 */
function SkillList({ rows }: { rows: { name: string; description?: string; path?: string; layer?: string }[] }) {
  const counts = new Map<string, number>()
  for (const r of rows) counts.set(r.name, (counts.get(r.name) ?? 0) + 1)
  if (rows.length === 0) return null
  return (
    <ul className="f-set__list f-set__skills">
      {rows.map((r) => (
        <li key={r.path ?? r.name} className="f-set__row f-set__row--wrap">
          <span className="f-set__strong" title={r.path}>
            {r.name}
          </span>
          {r.layer ? <Badge tone="dim">{LAYER_LABEL[r.layer] ?? r.layer}</Badge> : null}
          {(counts.get(r.name) ?? 0) > 1 ? (
            <Badge tone="warn">{r.path ? parentDir(r.path) : '来源未知'}</Badge>
          ) : null}
          <Clamp text={r.description ?? ''} />
        </li>
      ))}
    </ul>
  )
}

/** 技能层的中文字面（值是后端 `SkillLayer::label`，别自己拼）。 */
const LAYER_LABEL: Record<string, string> = {
  workspace: '项目',
  global: '全局',
}

function parentDir(path: string): string {
  const parts = path.split(/[\\/]+/).filter(Boolean)
  return parts[parts.length - 2] ?? path
}

