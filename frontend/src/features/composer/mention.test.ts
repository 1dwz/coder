import { describe, expect, it } from 'vitest'

import {
  SLASH_GROUPS,
  buildFileCandidates,
  buildSlashCandidates,
  detectTrigger,
  slashInsert,
  spliceTrigger,
} from '@/features/composer/mention'

/**
 * `/` 补全与 `@` 引用的纯逻辑。
 *
 * 2026-10-27 用户报「`/` 命令无反应，预期应出现 skills 和 command」——两个独立缺陷：
 * ① 候选只读了 `commands`（本机为空数组），没读 skills；
 * ② 触发判据 `/([@/])([\w./-]*)$/` 没有行首限制、也不排除路径里的斜杠。
 * ② 不是「多弹一个框」：Enter 是选中候选的键，`/api/health` + Enter 会把路径替换掉。
 */
describe('detectTrigger：/ 只认行首且 query 不含斜杠', () => {
  it('行首打 / 触发，query 为已输入部分', () => {
    expect(detectTrigger('/')).toEqual({ kind: '/', at: 0, query: '' })
    expect(detectTrigger('/go')).toEqual({ kind: '/', at: 0, query: 'go' })
  })

  it('换行后的行首也触发（旧判据只认整串开头，这条路走不通）', () => {
    expect(detectTrigger('第一行\n/go')).toEqual({ kind: '/', at: 4, query: 'go' })
  })

  it('句中斜杠不触发', () => {
    expect(detectTrigger('看看 /api/health 怎么实现')).toBeNull()
    expect(detectTrigger('修复bug/')).toBeNull()
  })

  it('路径里的斜杠不触发（否则 Enter 会吃掉整段路径）', () => {
    // 这两条是丢输入的护栏：`api/health` 含 `/`，不能被当作命令补全
    expect(detectTrigger('/api/health')).toBeNull()
    expect(detectTrigger('/api/')).toBeNull()
  })

  it('@ 的判据与 / 无关：正文后紧跟 @ 时由调用方补空格，空白后触发', () => {
    expect(detectTrigger('@')).toEqual({ kind: '@', at: 0, query: '' })
    expect(detectTrigger('改一下 @src/')).toEqual({ kind: '@', at: 4, query: 'src/' })
    // 中文正文直接贴 @（无空白）不算触发——旧树实测「修复bug@」既不弹也不被后端展开
    expect(detectTrigger('修复bug@')).toBeNull()
  })
})

describe('buildSlashCandidates：技能与流程命令都要出现', () => {
  const skills = [
    { name: '7dtd-mod-dev', description: '七日杀模组开发' },
    { name: 'android-devices', description: '安卓设备清单' },
  ]
  const commands = [{ name: 'check', description: '跑全部门禁', when: '提交前' }]

  it('同时返回目标、命令与技能三组（用户报的「应出现 skills command」）', () => {
    const items = buildSlashCandidates('', skills, commands)
    const groups = new Set(items.map((i) => i.group))
    expect(groups.has('goal')).toBe(true)
    expect(groups.has('command')).toBe(true)
    expect(groups.has('skill')).toBe(true)
    expect(items.filter((i) => i.group === 'skill')).toHaveLength(2)
    expect(items.filter((i) => i.group === 'command')).toHaveLength(1)
    expect(items.filter((i) => i.group === 'goal')).toHaveLength(5)
  })

  it('即使 /api/commands 为空，技能与目标仍然出候选（本机真实状态）', () => {
    // 本机 `/api/commands` 实测返回 `{"commands":[]}`：内置表已清空、也无定义文件。
    // 旧实现只读这一个来源 → 菜单**恒为空** → 用户看到「/ 无反应」。
    const items = buildSlashCandidates('', skills, [])
    expect(items.filter((i) => i.group === 'skill')).toHaveLength(2)
    expect(items.filter((i) => i.group === 'goal')).toHaveLength(5)
  })

  it('/goal 与其子命令可被发现与过滤（真机反馈「没看到入口」）', () => {
    // 反向对照：把 GOAL_CANDIDATES 循环删掉 → 这两条红。
    const all = buildSlashCandidates('goal', [], [])
    expect(all.map((i) => i.key)).toEqual([
      'goal',
      'goal-pause',
      'goal-resume',
      'goal-clear',
      'goal-view',
    ])
    expect(all[0]?.insert).toBe('/goal ')
    expect(buildSlashCandidates('暂停', [], []).map((i) => i.key)).toEqual(['goal-pause'])
    expect(buildSlashCandidates('清除', [], []).map((i) => i.key)).toEqual(['goal-clear'])
  })

  it('命令的说明拼上 when（选之前就能看出用途）', () => {
    const [c] = buildSlashCandidates('check', [], commands)
    expect(c?.hint).toBe('跑全部门禁 · 提交前')
  })

  it('按 query 过滤名字与说明，大小写不敏感', () => {
    expect(buildSlashCandidates('ANDROID', skills, commands).map((i) => i.key)).toEqual(['android-devices'])
    expect(buildSlashCandidates('门禁', skills, commands).map((i) => i.key)).toEqual(['check'])
    expect(buildSlashCandidates('不存在的名字', skills, commands)).toEqual([])
  })

  it('插入文本是 /name 加尾随空格（继续写正文不必手打空格）', () => {
    expect(slashInsert('check')).toBe('/check ')
    const [c] = buildSlashCandidates('check', [], commands)
    expect(c?.insert).toBe('/check ')
  })

  it('分组顺序与 SLASH_GROUPS 同源（目标 → 命令 → 技能）', () => {
    expect(SLASH_GROUPS.map(([g]) => g)).toEqual(['goal', 'command', 'skill'])
    const items = buildSlashCandidates('', skills, commands)
    const firstSkill = items.findIndex((i) => i.group === 'skill')
    const lastCommand = items.map((i) => i.group).lastIndexOf('command')
    const firstGoal = items.findIndex((i) => i.group === 'goal')
    const lastGoal = items.map((i) => i.group).lastIndexOf('goal')
    expect(lastGoal).toBeLessThan(firstSkill)
    expect(lastCommand).toBeLessThan(firstSkill)
    expect(firstGoal).toBe(0)
  })

  it('每组有上限（避免几百条技能把输入区顶掉）', () => {
    const many = Array.from({ length: 50 }, (_, i) => ({ name: `s${i}` }))
    expect(buildSlashCandidates('', many, [], 8).filter((i) => i.group === 'skill')).toHaveLength(8)
  })
})

describe('buildFileCandidates', () => {
  it('按路径包含匹配，插入 @path 加空格', () => {
    const items = buildFileCandidates('composer', ['src/features/composer/Composer.tsx', 'a.ts'])
    expect(items).toHaveLength(1)
    expect(items[0]?.insert).toBe('@src/features/composer/Composer.tsx ')
    expect(items[0]?.group).toBeNull()
  })

  /**
   * 缺省上限必须等于界面用到的那个值（`Composer.FILE_CANDIDATE_LIMIT = 8`）。
   *
   * 界面靠 `candidates.length === FILE_CANDIDATE_LIMIT` 判「列表被截了、要不要提示」。
   * 两边漂移的症状很隐蔽：只在「刚好 N 条」时静默不提示（或少提示一次），
   * 而大仓库里这恰好是最常见的形态。
   *
   * 反向对照：把这里的缺省值改成 5 → 本用例红（实际返回 8 条）。
   */
  it('缺省上限与界面判据同值（都是 8）', () => {
    const files = Array.from({ length: 20 }, (_, i) => `file-${i}.ts`)
    expect(buildFileCandidates('', files)).toHaveLength(8)
  })
})

describe('spliceTrigger：替换触发段', () => {
  it('只替换「触发符 + query」，前后文本原样保留', () => {
    const t = { kind: '/' as const, at: 4, query: 'go' }
    expect(spliceTrigger('第一行\n/go', t, '/检查 ')).toBe('第一行\n/检查 ')
  })

  it('@ 同理', () => {
    const t = { kind: '@' as const, at: 3, query: 'src' }
    expect(spliceTrigger('看看 @src', t, '@src/a.ts ')).toBe('看看 @src/a.ts ')
  })

  it('query 为空时只替换触发符本身', () => {
    expect(spliceTrigger('/', { kind: '/', at: 0, query: '' }, '/check ')).toBe('/check ')
  })
})
