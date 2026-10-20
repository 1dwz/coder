// 设置页「MCP」「插件」两个分区的状态簇：清单 / 在途 / 插件编辑表单。
//
// 为什么抽成 hook（本文件从 App.jsx 抽出，行为逐条对应）：
// 这 5 个 useState + 8 个 handler 要在**四处**被触碰：进入设置页拉清单、切分区刷新、
// 每个 server 的重连/断开/启停、以及插件的新增/编辑/删除表单。散在 App 的三千多行里时，
// 「操作完成后要同时刷新清单**与工具列表**」这条口径每个 handler 各写一遍
// （6 处 `await refreshTools()`）——漏一处的症状是「设置页显示已连上，但模型仍然没有它的工具」，
// 不报错、也不会有任何界面提示。收拢到一处后这条口径只在一个文件里维持。
//
// 两个分区刻意放在**同一个 hook**：它们的操作形态完全同构（重连/断开/启停 + 在途标记 + 刷新），
// 差别只在端点与「插件多一个编辑表单」。分成两个 hook 会把 `refreshTools` 这条共同口径
// 再拆成两份，那正是要避免的漂移源。

import { useState } from 'react'
import { errorMessage } from './toolsCatalog.js'
import {
  getMcpServers, mcpAction, mcpSetEnabled,
  getPlugins, pluginAction, pluginSetEnabled, pluginUpsert, pluginDelete,
} from './api.js'

/// `onError` = 宿主的统一错误出口（`handleErr`）；
/// `refreshTools` = 工具清单刷新（外部工具的增删**必须**反映到下发集合，见文件头注释）。
export function useMcpPlugins({ onError, refreshTools }) {
  // `null` = 还没读到（含读取失败），数组 = 已知结果（空数组合法）。
  // 不能拿 `[]` 兼作失败：App 用 `length === 0` 渲染「未配置 MCP server」——那是**事实
  // 陈述**，而一次请求失败并不等于这个事实成立（2026-10-20 实测：拦住 `/api/mcp/servers`
  // 后该分区写「未配置 MCP server（%APPDATA%\coder\mcp.json）」、导航徽标变 `0`，而同一
  // 时刻后端返回 **6** 个 server）。判据同 `settingsCatalog.jsx::countOf`。
  const [mcpServers, setMcpServers] = useState(null)
  const [mcpErr, setMcpErr] = useState('')
  const [mcpBusy, setMcpBusy] = useState('')                // 正在操作（重连/断开/启停）的 server 名
  const [pluginServers, setPluginServers] = useState(null)
  const [pluginErr, setPluginErr] = useState('')
  const [pluginBusy, setPluginBusy] = useState('')          // 正在操作的插件名
  // 插件编辑表单：null = 关闭；{originalName?, name, url, enabled, varsKeys, vars}
  const [pluginEditor, setPluginEditor] = useState(null)

  // 失败落 `null` + 一条说明：分区据此说「读取失败」而不是「未配置」。
  // 重取入口是进入设置页 / 切到该分区（见 App 的 `refreshMcp` / `refreshPlugins` 调用点）。
  const refreshMcp = () => getMcpServers()
    .then((r) => { setMcpServers(r.servers || []); setMcpErr('') })
    .catch((e) => { setMcpServers(null); setMcpErr(errorMessage(e)) })
  const refreshPlugins = () => getPlugins()
    .then((r) => { setPluginServers(r.servers || []); setPluginErr('') })
    .catch((e) => { setPluginServers(null); setPluginErr(errorMessage(e)) })

  /// MCP 管理操作（连接状态改动）；完成后刷新状态与工具列表。
  ///
  /// **两个都必须刷**：只刷清单会让「已连接」与「模型手上的工具」分叉——
  /// 设置页说连上了，而下发的 `tools` 里没有它（`tool_defs()` 只取 Connected，
  /// 但工具清单是另一份缓存，由 `refreshTools` 重取）。
  async function mcpOp(name, op) {
    setMcpBusy(name)
    try {
      if (op === 'reconnect') await mcpAction(name, 'reconnect')
      else if (op === 'stop') await mcpAction(name, 'stop')
      await refreshMcp(); await refreshTools()
    } catch (e) { onError(e) }
    finally { setMcpBusy('') }
  }

  async function toggleMcpEnabled(name, enabled) {
    setMcpBusy(name)
    try {
      await mcpSetEnabled(name, enabled)
      await refreshMcp(); await refreshTools()
    } catch (e) { onError(e) }
    finally { setMcpBusy('') }
  }

  /// 插件管理操作（连接状态改动）；口径同 `mcpOp`。
  async function pluginOp(name, op) {
    setPluginBusy(name)
    try {
      if (op === 'reconnect') await pluginAction(name, 'reconnect')
      else if (op === 'stop') await pluginAction(name, 'stop')
      await refreshPlugins(); await refreshTools()
    } catch (e) { onError(e) }
    finally { setPluginBusy('') }
  }

  async function togglePluginEnabled(name, enabled) {
    setPluginBusy(name)
    try {
      await pluginSetEnabled(name, enabled)
      await refreshPlugins(); await refreshTools()
    } catch (e) { onError(e) }
    finally { setPluginBusy('') }
  }

  /// 新增/编辑插件（写回 plugins.json）：editor 为 null 时不显示表单。
  /// 保存成功用后端返回的 servers 刷新列表，并重拉工具列表。
  ///
  /// `cfg.original_name` 存在 = 重命名了已有插件：此时在途标记要用**原名**
  /// （列表里那一行还在原名下），用新名会把「正在操作」标到一条不存在的行上。
  async function savePlugin(cfg) {
    setPluginBusy(cfg.original_name || cfg.name)
    try {
      const r = await pluginUpsert(cfg)
      setPluginServers(r.servers || [])
      setPluginEditor(null)
      await refreshTools()
    } catch (e) { onError(e) }
    finally { setPluginBusy('') }
  }

  /// 删除插件（写回 plugins.json + 内存移除）：确认后调用，刷新列表与工具。
  ///
  /// 若正在编辑的正是被删的这个，表单必须一并关掉——否则表单里留着一条
  /// 已经不存在的插件定义，用户点保存会得到一个 404 或重建它。
  async function deletePlugin(s) {
    if (!window.confirm(`确定删除插件「${s.name}」？（会从 plugins.json 移除）`)) return
    setPluginBusy(s.name)
    try {
      const r = await pluginDelete(s.name)
      setPluginServers(r.servers || [])
      if (pluginEditor?.originalName === s.name) setPluginEditor(null)
      await refreshTools()
    } catch (e) { onError(e) }
    finally { setPluginBusy('') }
  }

  /// 打开「添加插件」表单（空草稿）。
  function startAddPlugin() {
    setPluginEditor({ name: '', url: '', enabled: true, varsKeys: [], vars: [] })
  }

  return {
    mcpServers, mcpErr, mcpBusy,
    pluginServers, pluginErr, pluginBusy, pluginEditor, setPluginEditor,
    refreshMcp, refreshPlugins,
    mcpOp, toggleMcpEnabled, pluginOp, togglePluginEnabled,
    savePlugin, deletePlugin, startAddPlugin,
  }
}
