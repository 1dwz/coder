// 设置页**外壳**：左栏（返回 / 搜索 / 分组导航）+ 右栏头部（分区标题 + 各分区的操作按钮）。
//
// 从 App.jsx 抽出（2026-10-20）。外壳只承担**容器与头部**：内容区（按 `settingsTab` 分发的
// 各分区）留在 App.jsx，作为 `children` 传进来。
//
// 为什么这样切（第一版踩过）：把内容区一起搬进外壳后，外壳里引用了 SettingsGeneral /
// McpCard / AgentsSection 等十来个组件却没有也不该有 import —— `check-undefined`
// 当场报 `Unterminated JSX contents`。**抽「外壳」只抽容器与头部，内容归调用方。**
//
// 搬迁口径（见 .coder/memory/前端视图拆分.md）：按行切片搬原文、JSX 与文案一字不改、
// **props 用宿主原标识符名**（块内零改名，回归面收敛为「props 是否齐」）。

export function SettingsShell({
  closeSettings, settingsQuery, setSettingsQuery, navGroups, settingsTab, setSettingsTab,
  navBadge, tabInfo,
  startAddModel, refreshPlugins, startAddPlugin, refreshMcp, loadModes, current, modeBusy,
  refreshHealth,
  children,
}) {
  return (
    <div className="settings-page">
          <aside className="settings-side">
            <button className="settings-back" onClick={closeSettings}>
              <span className="sb-arrow">←</span> 返回应用
            </button>
            <div className="settings-search">
              <span className="ss-ico">🔍</span>
              <input
                className="ss-input"
                value={settingsQuery}
                placeholder="搜索设置…"
                onChange={(e) => setSettingsQuery(e.target.value)}
              />
              {settingsQuery && (
                <button className="ss-clear" title="清空搜索" onClick={() => setSettingsQuery('')}>
                  ✕
                </button>
              )}
            </div>
            <nav className="settings-nav">
              {navGroups.map((g) => (
                <div key={g.title} className="settings-group">
                  <div className="settings-group-title">{g.title}</div>
                  {g.items.map((it) => (
                    <button
                      key={it.key}
                      className={`settings-nav-item ${settingsTab === it.key ? 'active' : ''}`}
                      onClick={() => setSettingsTab(it.key)}
                    >
                      <span className="sni-ico">{it.ico}</span>
                      <span className="sni-label">{it.label}</span>
                      {navBadge(it.key) != null && <span className="badge">{navBadge(it.key)}</span>}
                    </button>
                  ))}
                </div>
              ))}
              {navGroups.length === 0 && (
                <p className="hint settings-nav-empty">没有匹配「{settingsQuery}」的设置项。</p>
              )}
            </nav>
          </aside>

          {/* 右栏：分区标题 + 内容 + 保存条。
              标题与说明都取自 `settingsModel::SETTINGS_GROUPS`（与侧栏同源），
              因此不会出现「侧栏叫 A、内容区标题叫 B」这种两处各写一份的漂移。 */}
          <section className="settings-main">

            <header className="settings-head">
              <div className="settings-head-text">
                <h2>{tabInfo.label}</h2>
                <p className="settings-head-desc">{tabInfo.desc}</p>
              </div>
              <span className="spacer" />
              {settingsTab === 'model' && (
                <button className="btn primary" onClick={startAddModel}>＋ 添加模型</button>
              )}       {settingsTab === 'plugin' && (
                <>
                  <button className="btn small" onClick={refreshPlugins} title="重新读取连接状态">刷新</button>
                  <button className="btn primary" onClick={startAddPlugin}>＋ 添加插件</button>
                </>
              )}
              {settingsTab === 'mcp' && (
                <button className="btn small" onClick={refreshMcp} title="重新读取连接状态">刷新</button>
              )}
              {settingsTab === 'modes' && (
                <button className="btn small" disabled={modeBusy === 'load' || !current?.cwd}
                  onClick={() => loadModes(current?.cwd || '')}
                  title="重新读取该工作区的 .coder/modes/ 目录">刷新</button>
              )}
              {settingsTab === 'storage' && (
                <button className="btn small" onClick={refreshHealth}>刷新</button>
              )}
            </header>

        <div className="settings-panel">
          {children}
        </div>
      </section>
    </div>
  )
}
