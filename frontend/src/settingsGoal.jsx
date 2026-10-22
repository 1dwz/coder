// 设置页「提问与目标」分区：提问超时 + 长期目标的轮数上限 / 目标内提问时限 / token 预算。
//
// 从 App.jsx 抽出（2026-10-15，与 settingsGeneral 同一手法）：它是设置页外壳里最长的
// 内联块（61 行），整块只依赖三个宿主符号。
//
// 搬迁口径（见 .coder/memory/前端视图拆分.md）：按行切片搬原文、JSX 与文案一字不改、
// **props 用宿主原标识符名**（块内零改名，回归面收敛为「props 是否齐」）。

// ---- 提问与目标分区：提问超时自动回应 + 长期目标轮数/提问时限 ----
// 三个数字都在**失焦时**落盘（`putSettingsNow`）：它们在输入框里敲一位就应该存在本地，
// 但每敲一位都 PUT 会造出一串无意义写入（而输入框里的值可能是「1」，还没敲完）。
// 落盘后立即生效：提问超时在**下一次**提问的工具轮读取；目标轮数上限在**开启新目标**时快照；
// 目标内提问时限在目标轮的每次工具轮读取。
export function SettingsGoal({ settings, setSettings, putSettingsNow }) {
  return (
            <div className="settings-form">
              <label>普通对话：提问超时（秒）</label>
              <input
                type="number"
                min={10}
                max={86400}
                value={settings.ask_timeout_secs ?? 1800}
                onChange={(e) => setSettings({ ...settings, ask_timeout_secs: e.target.value === '' ? '' : Number(e.target.value) })}
                onBlur={(e) => putSettingsNow({ ask_timeout_secs: e.target.value === '' ? '' : Number(e.target.value) })}
              />
              <p className="hint">
                <code>ask_user_question</code> 等待用户作答的上限。超时即作废本次提问、由模型按自己的判断继续
                （并在交付说明里写明假设）。范围 10–86400 秒，默认 1800（30 分钟）。
              </p>

              <label>长期目标：轮数上限</label>
              <input
                type="number"
                min={1}
                max={500}
                value={settings.goal_max_turns ?? 50}
                onChange={(e) => setSettings({ ...settings, goal_max_turns: e.target.value === '' ? '' : Number(e.target.value) })}
                onBlur={(e) => putSettingsNow({ goal_max_turns: e.target.value === '' ? '' : Number(e.target.value) })}
              />
              <p className="hint">
                一个目标最多自动推进多少轮；达到上限仍未完成即<b>暂停</b>（可恢复并续期，不是判失败）。
                范围 1–500，默认 50。<b>开启目标时快照</b>，改这里不影响进行中的目标。
              </p>

              <label>长期目标：恢复时追加轮数</label>
              <input
                type="number"
                min={1}
                max={500}
                value={settings.goal_resume_turns ?? 50}
                onChange={(e) => setSettings({ ...settings, goal_resume_turns: e.target.value === '' ? '' : Number(e.target.value) })}
                onBlur={(e) => putSettingsNow({ goal_resume_turns: e.target.value === '' ? '' : Number(e.target.value) })}
              />
              <p className="hint">
                因<b>轮次配额耗尽</b>而暂停的目标，点「恢复」时给上限<b>追加</b>多少轮。范围 1–500，
                默认跟随轮数上限。只对「配额耗尽」的暂停生效——手动暂停/打断的恢复沿用原配额。
              </p>

              <label>长期目标：轮级失败重试次数</label>
              <input
                type="number"
                min={1}
                max={20}
                value={settings.goal_retry_attempts ?? 6}
                onChange={(e) => setSettings({ ...settings, goal_retry_attempts: e.target.value === '' ? '' : Number(e.target.value) })}
                onBlur={(e) => putSettingsNow({ goal_retry_attempts: e.target.value === '' ? '' : Number(e.target.value) })}
              />
              <p className="hint">
                目标某一轮执行失败后用<b>同一张阶梯</b>排期重试（3s / 5s / 10s / 60s / 120s / 300s），
                到点自动重开一轮且<b>不占轮数</b>；用尽才判失败。范围 1–20，默认 6（= 阶梯档数）。
                <b>改这里对进行中的目标立即生效</b>（与轮数上限/预算的快照口径不同）。
              </p>

              <label>长期目标：提问超时（秒）</label>
              <input
                type="number"
                min={10}
                max={86400}
                value={settings.goal_ask_timeout_secs ?? 120}
                onChange={(e) => setSettings({ ...settings, goal_ask_timeout_secs: e.target.value === '' ? '' : Number(e.target.value) })}
                onBlur={(e) => putSettingsNow({ goal_ask_timeout_secs: e.target.value === '' ? '' : Number(e.target.value) })}
              />
              <p className="hint">
                目标轮是无人值守场景：目标是「开启后不管、等报告」。因此目标内提问用<b>更短</b>的超时，
                避免一个提问把整个目标卡住半小时。范围 10–86400 秒，默认 120（2 分钟）。
              </p>

              <label>长期目标：token 预算</label>
              <input
                type="number"
                min={0}
                max={1000000000}
                step={1000}
                value={settings.goal_token_budget ?? 0}
                onChange={(e) => setSettings({ ...settings, goal_token_budget: e.target.value === '' ? '' : Number(e.target.value) })}
                onBlur={(e) => putSettingsNow({ goal_token_budget: e.target.value === '' ? 0 : Number(e.target.value) })}
              />
              <p className="hint">
                一个目标允许消耗的 tokens 上限（真实 LLM usage 合计，含缓存读取前的输入总量）。
                两轮之间检查，耗尽即判失败。<b>0 = 不设限</b>（默认）；<b>开启目标时快照</b>，
                改这里不影响进行中的目标。目标条展开后显示「tokens 已用/预算」。
              </p>

              <label>子代理：全进程并发上限</label>
              <input
                type="number"
                min={1}
                max={64}
                value={settings.subagent_max_concurrency ?? 8}
                onChange={(e) => setSettings({ ...settings, subagent_max_concurrency: e.target.value === '' ? '' : Number(e.target.value) })}
                onBlur={(e) => putSettingsNow({ subagent_max_concurrency: e.target.value === '' ? '' : Number(e.target.value) })}
              />
              <p className="hint">
                整个进程<b>同时</b>执行多少个子代理。一次 <code>spawn_subagent</code> 内的并发是另一个数
                （5），两者相乘才是负载上限；没有这一项时 N 个任务各派一批就是 5×N、全进程无上界。
                范围 1–64，默认 8。<b>保存后立即生效</b>，不必重启；调低不会打断在跑的子代理，
                只会让新的排队。调大前先看设置页「存储」里的实际占用。
              </p>

              <label>子代理：最大嵌套深度</label>
              <input
                type="number"
                min={1}
                max={3}
                value={settings.subagent_max_depth ?? 2}
                onChange={(e) => setSettings({ ...settings, subagent_max_depth: e.target.value === '' ? '' : Number(e.target.value) })}
                onBlur={(e) => putSettingsNow({ subagent_max_depth: e.target.value === '' ? 2 : Number(e.target.value) })}
              />
              <p className="hint">
                主 agent 派出的子代理深度为 1，孙代理为 2。默认 2（主 → 组长 → 工人）；
                设为 1 即禁止子代理再派生。范围 1–3，保存后对新的派发生效。
              </p>

              <label>子代理：单根委派预算</label>
              <input
                type="number"
                min={1}
                max={200}
                value={settings.subagent_max_runs_per_root ?? 50}
                onChange={(e) => setSettings({ ...settings, subagent_max_runs_per_root: e.target.value === '' ? '' : Number(e.target.value) })}
                onBlur={(e) => putSettingsNow({ subagent_max_runs_per_root: e.target.value === '' ? 50 : Number(e.target.value) })}
              />
              <p className="hint">
                一棵委派树（同一个根子代理）最多创建多少个子代理 run，默认 50，范围 1–200。
                用于防止层级委派把资源放大；超过预算的新派发会被拒绝。
              </p>
            </div>
  )
}
