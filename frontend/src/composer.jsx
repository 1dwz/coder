// 输入区（composer）：待发送附件 + 输入框 + 底部按钮行。
//
// 为什么从 App.jsx 抽出（自 App 抽出，DOM/文案/交互逐条保持）：
// 这是主界面里最大的一块**视图**——附件缩略图、文本附件、@/斜杠补全弹层、输入框、
// 以及「压缩 / 长期目标 / 模式 / 模型 / 插入 / 排队 / 停止 / 发送」一整行按钮。
// 它与「一个任务怎么跑」的状态机无关，只依赖宿主传进来的数据与回调；
// 抽出后这一块的回归面从 4000 行缩到 300 行，且输入区自身的状态（拖拽高亮）就地收拢。
//
// 唯一的例外是 `dragOver`：它纯属输入区的视觉状态，没有任何宿主逻辑读它，
// 因此状态直接住在本组件里（多传一个 state + setter 只会增加两处漂移点）。

import React, { useEffect, useRef, useState } from 'react'
import { IcoChevron, IcoPlus, IcoUp } from './icons.jsx'
import { Fuzzy } from './fuzzy.jsx'
import { ACCEPT_IMAGE_ATTR, pickImageFiles } from './images.js'
import { composerHint } from './composerHint.js'
import { compactButtonState, compactTooltip } from './compactContext.js'
import { modeLabel } from './runModes.js'
import { detectMention, SLASH_GROUPS } from './mention.js'

/// 剪贴板大文本落盘阈值（字符数）：超过则写入 .coder/tmp 临时文件并显示为「文本附件」，
/// 避免长文本（日志/代码/文档）把输入框撑满。落盘动作由宿主实现（`onSaveLargePaste`）。
export const PASTE_TO_FILE_CHARS = 1200

/// 补全弹层里的一行（@ 文件 / 斜杠命令/技能同构）。抽出来是因为斜杠分组后
/// 「最近使用 / 命令 / 技能」三个分组都要渲染同一行结构。
function MentionRow({ it, active, onPick, onHover }) {
  return (
    <div
      className={`mention-item ${active ? 'active' : ''}`}
      onMouseDown={(e) => { e.preventDefault(); onPick() }}
      onMouseEnter={onHover}
    >
      <span className="mi-kind">{it.kind}</span>
      <span className="mi-title">{it.hl && it.hl.length ? <Fuzzy text={it.title} idx={it.hl} /> : it.title}</span>
      {it.sub && <span className="mi-sub">{it.sub}</span>}
    </div>
  )
}

export function Composer({
  // --- 会话与运行态 ---
  current, busy, narrow, hasInput,
  // --- 输入与附件（状态住在宿主：切会话要按会话恢复草稿 / 在飞回合要用到同一份） ---
  input, images, pastes, mention, mentionItems, mentionIdx,
  taRef, fileRef, pickerRef,
  setInput, setMention, setMentionIdx,
  removeImage, removePaste, applyMention, addImageFiles, saveLargePaste, insertTrigger,
  // --- 提交动作 ---
  onSend, onQueue, onInsert, onStop,
  // --- 上下文压缩 ---
  compact, onCompact,
  // --- 长期目标：Goal 输入模式（/goal 命令进入；目标条在 threadPane） ---
  goalMode, onExitGoalMode,
  // --- 模式选择 ---
  modes, modeState, modeReason, modeCur, setModeSel,
  // --- 模型切换 ---
  settings, activeModel, modelLabel, sessionModelOverride, effectiveModelName,
  modelPickerOpen, setModelPickerOpen, switchModel, openSettings,
}) {
  // 拖拽高亮：只有本组件读它（见文件头注释）。
  const [dragOver, setDragOver] = useState(false)
  // 模式选择器不再使用浏览器原生 select：它在深色主题下由系统绘制白色菜单，
  // 既与界面脱节，也只能显示一行名字，用户看不到模式说明和限制。菜单状态只在输入区使用。
  const [modePickerOpen, setModePickerOpen] = useState(false)
  const modePickerRef = useRef(null)
  const selectedMode = modeState.options.find((m) => m?.name === modeCur) || modeState.options[0] || null

  useEffect(() => {
    if (!modePickerOpen) return undefined
    const closeOnOutside = (e) => {
      if (modePickerRef.current && !modePickerRef.current.contains(e.target)) setModePickerOpen(false)
    }
    const closeOnEscape = (e) => {
      if (e.key === 'Escape') setModePickerOpen(false)
    }
    document.addEventListener('mousedown', closeOnOutside)
    document.addEventListener('keydown', closeOnEscape)
    return () => {
      document.removeEventListener('mousedown', closeOnOutside)
      document.removeEventListener('keydown', closeOnEscape)
    }
  }, [modePickerOpen])

  useEffect(() => {
    if (!modeState.selectable) setModePickerOpen(false)
  }, [modeState.selectable])

  return (
    <div className="composer-wrap">
      <div
        className={`composer ${dragOver ? 'drag-over' : ''} ${goalMode ? 'goal-mode' : ''}`}
        onDragOver={(e) => { e.preventDefault(); if (!dragOver) setDragOver(true) }}
        onDragLeave={(e) => {
          // 仅当真正离开 composer（而非内部子元素间移动）时清除高亮
          if (!e.currentTarget.contains(e.relatedTarget)) setDragOver(false)
        }}
        onDrop={(e) => {
          e.preventDefault(); setDragOver(false)
          addImageFiles(pickImageFiles(e.dataTransfer))
        }}
      >
        {images.length > 0 && (
          <div className="composer-images">
            {images.map((im, i) => (
              <div key={i} className="ci-thumb" title="点击图片可放大预览">
                <img src={im.url} alt="待发送图片" onClick={() => window.open(im.url, '_blank')} />
                <span className="ci-del" title="移除" onClick={() => removeImage(i)}>×</span>
              </div>
            ))}
          </div>
        )}
        {pastes.length > 0 && (
          <div className="composer-pastes">
            {pastes.map((p, i) => (
              <div key={p.path + i} className="cp-chip" title={`${p.path}（${p.bytes} 字节）`}>
                <span className="cp-ico">📄</span>
                <span className="cp-name">{p.path.split('/').pop()}</span>
                <span className="cp-size">{p.bytes > 1024 ? `${(p.bytes / 1024).toFixed(1)}KB` : `${p.bytes}B`}</span>
                <span className="cp-del" title="移除" onClick={() => removePaste(i)}>×</span>
              </div>
            ))}
          </div>
        )}
        {mention && mentionItems.length > 0 && (
          <div className="mention-pop">
            {mention.type === '/'
              ? SLASH_GROUPS.map(([group, label]) => {
                  const groupItems = mentionItems.filter((it) => it.group === group)
                  if (!groupItems.length) return null
                  return (
                    <div key={group} className="mention-group">
                      <div className="mg-label">{label}</div>
                      {groupItems.map((it) => (
                        <MentionRow
                          key={`${group}-${it.key}`}
                          it={it}
                          active={mentionItems[mentionIdx] === it}
                          onPick={() => applyMention(it)}
                          onHover={() => setMentionIdx(mentionItems.indexOf(it))}
                        />
                      ))}
                    </div>
                  )
                })
              : mentionItems.map((it, i) => (
                <MentionRow
                  key={it.key}
                  it={it}
                  active={i === mentionIdx}
                  onPick={() => applyMention(it)}
                  onHover={() => setMentionIdx(i)}
                />
              ))}
          </div>
        )}
        <div className="goal-input-row">
        {goalMode && (
          <span
            className={`goal-input-chip ${busy ? 'busy' : ''}`}
            title={busy
              ? 'Goal 模式：当前会话有任务在运行，停止它之后才能开启目标（Esc 退出）'
              : 'Goal 模式：发送即开启长期目标（Esc 退出）'}
          >
            <span className="gic-text">Goal</span>
            <button
              type="button"
              className="gic-exit"
              title="退出 Goal 模式（Esc）"
              onClick={onExitGoalMode}
            >
              ×
            </button>
          </span>
        )}
        <textarea
          ref={taRef}
          value={input}
          rows={2}
          placeholder={composerHint({ busy, narrow, goalMode })}
          onChange={(e) => {
            setInput(e.target.value)
            // Goal 模式只关掉 `/`（命令菜单与目标描述无关），**必须保留 `@` 文件引用**：
            // 旧实现整份 `setMention(null)`，于是 Goal 模式下按 @ 什么也弹不出来
            // （用户报的「输入框 goal 后无法使用 @文件」）——而「把 src/a.rs 改成 X」
            // 恰恰是最常见的目标描述写法。
            setMention(detectMention(e.target.value, e.target.selectionStart, { allowSlash: !goalMode }))
            setMentionIdx(0)
          }}
          onKeyDown={(e) => {
            // 补全弹层优先：它开着时方向键/Enter/Esc 只作用于候选。
            // Goal 模式下这条尤其重要——用户输入 `@` 想引用文件时，旧实现让 Esc 直接把
            // 整个目标输入退出并清空草稿，而用户本意只是关掉候选框。
            if (mention && mentionItems.length > 0) {
              if (e.key === 'ArrowDown') { e.preventDefault(); setMentionIdx((i) => (i + 1) % mentionItems.length); return }
              if (e.key === 'ArrowUp') { e.preventDefault(); setMentionIdx((i) => (i - 1 + mentionItems.length) % mentionItems.length); return }
              if (e.key === 'Enter' || e.key === 'Tab') { e.preventDefault(); applyMention(mentionItems[mentionIdx]); return }
              if (e.key === 'Escape') { e.preventDefault(); setMention(null); return }
            }
            // Goal 模式：Esc 退出（模态语义：放弃这条目标输入）。
            if (goalMode && e.key === 'Escape') {
              e.preventDefault()
              onExitGoalMode?.()
              return
            }
            if (e.key === 'Enter' && !e.shiftKey) {
              e.preventDefault()
              // Goal 模式：Enter 永远 = 开启目标。会话忙时发送按钮本就禁用
              //（后端对忙碌会话回 409），这里不做排队/插入——目标不能挂进队列。
              if (goalMode) {
                if (!busy) onSend()
                return
              }
              // 运行中：Enter = 排队（当前任务完成后自动开始下一个）；
              //         Ctrl+Enter = 插入（把内容并入当前任务，纠偏/补充）。
              // 空闲：Enter = 发送。
              if (busy) {
                if (e.ctrlKey || e.metaKey) onInsert()
                else onQueue()
              } else {
                onSend()
              }
            }
          }}
          onBlur={() => setTimeout(() => setMention(null), 150)}
          onPaste={(e) => {
            // 粘贴图片：剪贴板中截取的图/复制来的图片文件（PNG 等）。
            // 用 pickImageFiles 兼容 File.type 为空（截图工具/Office 等来源）的形态。
            const files = pickImageFiles(e.clipboardData)
            if (files.length) {
              e.preventDefault()   // 仅拦截图片粘贴；纯文本粘贴仍走默认行为
              addImageFiles(files)
              return
            }
            // 大文本粘贴：超过阈值 → 落盘为 .coder/tmp 临时文件并显示为文本附件，
            // 不让长文本塞满输入框。
            //
            // **默认粘贴只能在同步阶段拦下**（浏览器在处理器返回后立即执行默认行为，而落盘是
            // 异步的、不可能等结果再决定是否拦截）。因此是「先拦下，落盘失败再把文本放回输入框」：
            // 旧实现拦下后不看返回值，落盘失败（后端重启窗口 / 网络错误）时这段长文本
            // 既没进附件、也没进输入框——直接丢失。
            const text = e.clipboardData?.getData('text/plain') || ''
            if (text.length > PASTE_TO_FILE_CHARS) {
              e.preventDefault()
              Promise.resolve(saveLargePaste(text)).then((ok) => {
                if (ok) return // 已落盘为附件：输入框保持干净
                // 落盘失败（报错由宿主链路给出）：把内容还给输入框，等价于未拦截的默认粘贴
                setInput((prev) => (prev ? `${prev}\n${text}` : text))
              })
            }
          }}
        />
        </div>
        <div className="composer-bar">
          {/* 附件按钮（“+”）：移动端无法粘贴/拖拽图片，必须提供显式的点按入口。
              桌面端同样可用（等价于「粘贴/拖拽图片」这条既有链路）。 */}
          <input
            ref={fileRef}
            type="file"
            accept={ACCEPT_IMAGE_ATTR}
            multiple
            className="attach-input"
            onChange={(e) => {
              addImageFiles(e.target.files)
              e.target.value = ''   // 复位：同一文件可再次选择
            }}
          />
          <button
            type="button"
            className="icon-btn attach-btn"
            title="添加图片（从相册/文件选择）"
            aria-label="添加图片"
            onClick={() => fileRef.current?.click()}
          >
            <IcoPlus size={16} />
          </button>
          <span className="bar-hint">
            <span className="hint-key" title="引用工作目录中的文件" onClick={() => insertTrigger('@')}>@ 引用文件</span>
            {' · '}
            <span className="hint-key" title="斜杠命令与技能（如 /goal 开启长期目标）" onClick={() => insertTrigger('/')}>/ 命令</span>
          </span>
          <span className="spacer" />
          {/* 手动压缩上下文：把早期对话折叠成摘要，腾出上下文。
              与自动压缩同一条后端链路（同一摘要提示词、同一落库入口），
              所以检查点形状与自动产生的逐字节同构，不额外发明第二套压缩。

              运行中禁用不是「保守」，而是如实反映后端约束：agent 手里握着
              一份内存消息表，此刻改库会让它和 DB 分叉（下一轮把已取代的行又发一遍）。
              判据与文案的唯一实现见 `compactContext.js`。 */}
          {(() => {
            const cs = compactButtonState(compact, {
              busy,
              hasSession: !!current?.id,
            })
            return (
              <button
                type="button"
                className={`mode-chip compact-chip ${compact.phase === 'running' ? 'on' : ''}`}
                disabled={!cs.enabled}
                title={compactTooltip(compact, { busy, hasSession: !!current?.id })}
                onClick={() => { onCompact() }}
              >
                <span className="mc-ico">{compact.phase === 'running' ? '⏳' : '🗜'}</span>
                <span>{compact.phase === 'running' ? '压缩中' : '压缩上下文'}</span>
              </button>
            )
          })()}
          {/* 压缩结果的一行说明不放在这里（composer-bar 窄屏已经很挤），
              它与撤销说明同类，渲染在消息区下方那一行（见 `compact-note`）。 */}
          {/* 长期目标的开启入口已移到输入框的 `/goal` 斜杠命令（Goal 输入模式），
              进行中的目标由会话线程区的目标条接管，这里不再放按钮。 */}
          {/* 模式选择器——影响下一条提交/排队的任务。会话开始后锁定。
              不用原生 select：深色界面里系统白色菜单既突兀，又只装得下一行名字；
              自定义菜单同时展示模式说明、层级与能力限制，用户能在选择前知道差别。 */}
          {modes.length > 0 && (
            <div className="picker mode-picker" ref={modePickerRef}>
              <button
                type="button"
                className={`picker-btn mode ${modePickerOpen ? 'open' : ''} ${modeState.selectable ? '' : 'locked'}`}
                title={modeState.selectable ? '选择下一条任务的工作模式' : modeReason}
                disabled={!modeState.selectable}
                aria-haspopup="menu"
                aria-expanded={modePickerOpen}
                onClick={() => setModePickerOpen((v) => !v)}
              >
                <span className="pk-ico">{modeState.locked ? '🔒' : '⚙'}</span>
                <span className="pk-text">{modeLabel(selectedMode?.name || modeCur)}</span>
                <IcoChevron size={11} />
              </button>
              {modePickerOpen && (
                <div className="picker-pop mode-pop" role="menu" aria-label="选择工作模式">
                  <div className="pk-head">
                    <span className="pk-head-title">工作模式</span>
                    <span className="pk-count">{modeState.options.length}</span>
                  </div>
                  <div className="pk-sub">只影响下一条任务；本会话开始后会锁定。</div>
                  <div className="pk-list">
                    {modeState.options.map((m) => {
                      const active = m.name === modeCur
                      const tags = [
                        m.source === 'workspace' ? '项目级' : m.source === 'global' ? '全局' : '',
                        m.read_only ? '只读' : '',
                        m.external === false ? '不加载外部' : '',
                      ].filter(Boolean)
                      return (
                        <button
                          type="button"
                          key={m.name}
                          className={`pk-item mode-item ${active ? 'active' : ''}`}
                          role="menuitemradio"
                          aria-checked={active}
                          onClick={() => {
                            setModeSel(m.name === 'default' ? '' : m.name)
                            setModePickerOpen(false)
                          }}
                        >
                          <span className="pk-item-main">
                            <span className="pk-item-name">
                              {modeLabel(m.name)}
                              {tags.map((tag) => <span key={tag} className="mode-item-tag">{tag}</span>)}
                            </span>
                            <span className="pk-item-desc">{m.description || '未填写说明'}</span>
                          </span>
                          {active && <span className="active-tag">当前</span>}
                        </button>
                      )
                    })}
                  </div>
                </div>
              )}
            </div>
          )}
          {/* 模型切换：独立下拉，直接切换并持久化，不打开设置页 */}
          <div className="picker" ref={pickerRef}>
            <button
              type="button"
              className={`picker-btn model ${modelPickerOpen ? 'open' : ''}`}
              title={activeModel?.base_url || '切换模型'}
              onClick={() => setModelPickerOpen((v) => !v)}
            >
              <span className="pk-ico">✦</span>
              <span className="pk-text">{modelLabel}{sessionModelOverride ? ' *' : ''}</span>
              <IcoChevron size={11} />
            </button>
            {modelPickerOpen && (
              <div className="picker-pop model-pop">
                <div className="pk-head">
                  <span className="pk-head-title">切换模型</span>
                  <span className="pk-count">{(settings?.llm_models || []).length}</span>
                </div>
                <div className="pk-sub" title="模型选择按会话隔离：此处只影响当前会话">
                  {current ? `仅作用于当前会话（${sessionModelOverride ? '已独立指定' : '跟随全局'}）` : '未进入会话：设置为全局默认'}
                </div>
                <div className="pk-list">
                  {(settings?.llm_models || []).map((m) => {
                    const enabled = !!m.base_url?.trim()
                    return (
                      <button
                        type="button"
                        key={m.name || m.model || m.base_url}
                        className={`pk-item ${effectiveModelName === m.name ? 'active' : ''}`}
                        title={m.base_url || ''}
                        onClick={() => switchModel(m.name)}
                      >
                        <span className={`pk-dot ${enabled ? 'ok' : ''}`}
                          title={enabled ? '已启用' : '未启用（Base URL 为空）'} />
                        <span className="pk-item-main">
                          <span className="pk-item-name">{m.name || '未命名模型'}</span>
                          <span className="pk-item-desc">{m.model || m.base_url || '未配置模型 ID'}</span>
                        </span>
                        {effectiveModelName === m.name && <span className="active-tag">当前</span>}
                      </button>
                    )
                  })}
                  {(settings?.llm_models || []).length === 0 && (
                    <div className="pk-empty">未配置模型（当前为内置 mock，仅演示流程）</div>
                  )}
                </div>
                <button
                  type="button"
                  className="pk-foot"
                  onClick={() => { setModelPickerOpen(false); openSettings() }}
                >
                  ⚙ 管理模型…
                </button>
              </div>
            )}
          </div>
          {/* 按钮组：窄屏上它与「附件 / 只读 / 模型」不在同一行（.composer-bar 换行 +
              margin-left:auto 靠右）。原先它们抢一行，360px 屏上最后一个按钮
              （停止 / 发送）会被挤出屏幕 —— 看得见样式、点不到按钮。
              Goal 模式下不提供排队/插入：目标不能挂队列，会话忙时只能先停当前任务。 */}
          <div className="cb-actions">
          {busy ? (
            goalMode ? (
              <button className="send stop" title="会话忙：停止当前任务后再开启目标" onClick={onStop}><span className="stop-sq" /></button>
            ) : (
              <>
                <button className="send insert" title="插入到当前任务（Ctrl+Enter，下一轮生效）"
                  disabled={!hasInput} onClick={onInsert}>
                  <span className="insert-ico">↩</span>
                </button>
                <button className="send queue" title="排队执行（Enter）：当前任务完成后自动开始"
                  disabled={!hasInput} onClick={onQueue}>
                  <span className="queue-ico">≡</span>
                </button>
                <button className="send stop" title="停止" onClick={onStop}><span className="stop-sq" /></button>
              </>
            )
          ) : goalMode ? (
            <button className="send goal-send" title="开启目标" disabled={!input.trim()} onClick={onSend}><IcoUp /></button>
          ) : (
            <>
              <button className="send queue" title="排队执行：当前任务完成后自动开始"
                disabled={!hasInput} onClick={onQueue}>
                <span className="queue-ico">≡</span>
              </button>
              <button className="send" title="发送" disabled={!hasInput} onClick={onSend}><IcoUp /></button>
            </>
          )}
          </div>
        </div>
      </div>
    </div>
  )
}
