// 设置页「通用分区」：外观主题 / 技能目录 / 桌面通知 / 提示音 / 局域网访问。
//
// 从 App.jsx 抽出（2026-10-15）：它是设置页里最长的两个内联块之一（约 66 行）。
//
// 搬迁口径（见 .coder/memory/前端视图拆分.md）：按行切片搬原文、JSX 与文案一字不改、
// **props 用宿主原标识符名**（块内零改名，回归面收敛为「props 是否齐」）。
// 因此 props 名看起来偏「宿主味」（setSettings / putSettingsNow / themeCtl）是有意的：
// 重命名会让这次搬迁从「搬运」变成「改写」，风险不成比例。

import { THEMES, THEME_LABEL } from './theme.js'
import { LanCard } from './settingsCards.jsx'
import { permissionText } from './unseen.js'

export function SettingsGeneral({
  settings, setSettings, putSettingsNow,
  themeCtl, desktopNotify, toggleDesktopNotify, notifyPerm,
  soundOn, toggleSound, rotateLanTokenAndShow,
}) {
  return (
            <div className="settings-form">
              <label>外观主题</label>
              <div className="theme-seg" role="group" aria-label="外观主题">
                {THEMES.map((t) => (
                  <button
                    type="button"
                    key={t}
                    className={themeCtl.pref === t ? 'on' : ''}
                    aria-pressed={themeCtl.pref === t}
                    onClick={() => themeCtl.changeTheme(t)}
                  >
                    {THEME_LABEL[t]}
                  </button>
                ))}
              </div>
              <p className="hint">
                「跟随系统」按操作系统的明暗设置自动切换；选择立即生效并保存在本机。
              </p>

              <label>技能目录（Skills）</label>
              {/* 两个字段都是一改就落盘（`putSettingsNow`）：没有底部保存按钮了，
                  再走本地 `setSettings` 就等于「改了但没存」，而界面看不出区别。 */}
              <input value={settings.skills_dir || ''} placeholder="%APPDATA%\coder\skills"
                onChange={(e) => setSettings({ ...settings, skills_dir: e.target.value })}
                onBlur={(e) => putSettingsNow({ skills_dir: e.target.value })} />

              {/* 局域网访问：绑定 0.0.0.0 供同网段手机/平板访问，保存后立即生效；
                  非本机来源还需出示访问口令（见 settingsCards::LanCard 与后端 auth::gate） */}
              {/* 桌面通知：默认关，且**只有用户主动打开时**才申请权限。
                  权限状态如实回显（被浏览器拒绝时界面无法绕过，得去站点设置放行）。 */}
              <label className="chk">
                <input type="checkbox" checked={desktopNotify}
                  onChange={toggleDesktopNotify} />
                <span>
                  <b>任务在后台完成时发桌面通知</b>
                  <small>不勾选时只在浏览器标签页标题上显示未看条数（(N) 前缀），不弹系统通知。</small>
                </span>
              </label>
              <p className="hint">通知权限：{permissionText(notifyPerm)}</p>

              {/* 提示音：默认开、无需授权，与桌面通知是两个独立开关（见 sound.js 顶部）。 */}
              <label className="chk">
                <input type="checkbox" checked={soundOn} onChange={toggleSound} />
                <span>
                  <b>任务完成与需要作答时发出提示音</b>
                  <small>
                    默认开启，不需要任何浏览器授权。任务结束时响一次上行提示音，
                    模型提问（等你作答）时响一次提示音；两种声音刻意不同，便于区分。
                    浏览器要求页面被交互过才能出声，因此刚打开页面就切走时可能听不到。
                  </small>
                </span>
              </label>

              {/* 写路径限制：只约束 write_file / edit_file 的**写入目标**。
                  说明必须写清它不是沙箱（run_command 与读侧不受约束），否则这句会让人
                  以为整台机器被围起来了——`uiCopy.test.mjs` 对「沙箱」一词有否定式断言。 */}
              <label>写路径限制</label>
              <select
                className="purpose-select"
                value={settings.write_sandbox || 'off'}
                onChange={(e) => putSettingsNow({ write_sandbox: e.target.value })}
              >
                <option value="off">off（不限制，默认）</option>
                <option value="workspace">workspace（只允许写工作区内）</option>
              </select>
              <p className="hint">
                选 <b>workspace</b> 时 <code>write_file</code> / <code>edit_file</code> 的写入目标
                必须落在当前任务的工作区目录内，越界会被拒绝（拒绝信息里会给出解析后的绝对路径）。
                <b>它不是沙箱</b>：<code>read_file</code> / <code>list_dir</code> 仍可读任意路径，
                <code>run_command</code> 也不受它约束（命令内部能写任何位置）；要回退改动的损失，
                用任务级的文件快照撤销。
              </p>

              {/* 局域网开关同样是「改了就落盘」：`LanCard` 把新值交给 onPatch，
                  这里写本地读数（开关不能等防抖或失焦）并立即 PUT。 */}
              <LanCard
                settings={settings}
                onPatch={(p) => {
                  setSettings((s) => ({ ...s, ...p }))
                  putSettingsNow(p)
                }}
                onRotate={rotateLanTokenAndShow}
              />
            </div>
  )
}
