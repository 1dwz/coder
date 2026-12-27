/** 设置弹窗外壳：左侧分区导航 + 右侧正文。每个分区一个文件（都在 `sections/`）。 */
import { Agents } from './sections/Agents'
import { Extensions } from './sections/Extensions'
import { General } from './sections/General'
import { Inventory } from './sections/Inventory'
import { Models } from './sections/Models'
import { Preview } from './sections/Preview'
import { Runtime } from './sections/Runtime'
import { Schedules } from './sections/Schedules'
import type { SettingsTab } from './Settings.types'

export type { SettingsTab }

const TABS: readonly (readonly [SettingsTab, string])[] = [
  ['general', '通用'],
  ['models', '模型'],
  ['agents', '角色'],
  ['inventory', '能力'],
  ['preview', '提示词'],
  ['ext', '扩展'],
  ['schedules', '定时'],
  ['runtime', '运行'],
]

export function Settings({
  tab,
  onTab,
  sessionId,
  cwd,
  theme,
  onTheme,
  density,
  onDensity,
  fontScale,
  onFontScale,
  onOpenSession,
  registerCommit,
}: {
  tab: SettingsTab
  onTab: (t: SettingsTab) => void
  /** 当前会话：`/api/tools`、`/api/rules`、角色选用都按它取工作区/作用域。 */
  sessionId: string | null
  /** 当前会话的工作目录（定时任务表单的默认值）。 */
  cwd: string | null
  theme: string
  onTheme: (t: string) => void
  density: string
  onDensity: (d: string) => void
  fontScale: number
  onFontScale: (v: number) => void
  /** 「立即运行」建出新会话后跳过去（不在设置里凭空展示一条别的会话）。 */
  onOpenSession: (id: string) => void
  /** 当前分区把「保存未提交表单」的入口挂给设置弹窗底部「完成」（定时编辑用）。 */
  registerCommit?: (fn: (() => Promise<boolean>) | null) => void
}) {
  return (
    <div className="set">
      <nav className="set__nav" aria-label="设置分区">
        {TABS.map(([k, label]) => (
          <button
            key={k}
            type="button"
            className={`set__navitem${tab === k ? ' set__navitem--on' : ''}`}
            onClick={() => onTab(k)}
            aria-current={tab === k}
          >
            {label}
          </button>
        ))}
      </nav>
      <div className="set__body">
        {tab === 'general' ? (
          <General
            theme={theme}
            onTheme={onTheme}
            density={density}
            onDensity={onDensity}
            fontScale={fontScale}
            onFontScale={onFontScale}
          />
        ) : null}
        {tab === 'models' ? <Models /> : null}
        {tab === 'agents' ? <Agents sessionId={sessionId} /> : null}
        {tab === 'inventory' ? <Inventory sessionId={sessionId} /> : null}
        {tab === 'preview' ? <Preview cwd={cwd} sessionId={sessionId} /> : null}
        {tab === 'ext' ? <Extensions sessionId={sessionId} cwd={cwd} /> : null}
        {tab === 'schedules' ? (
          <Schedules
            sessionId={sessionId}
            cwd={cwd}
            onOpenSession={onOpenSession}
            registerCommit={registerCommit}
          />
        ) : null}
        {tab === 'runtime' ? (
          <Runtime sessionId={sessionId} onOpenSession={onOpenSession} />
        ) : null}
      </div>
    </div>
  )
}
