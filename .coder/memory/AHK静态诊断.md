---
name: AHK 静态诊断（内置 LSP）
description: 改 / 排查「写完 .ahk 自动报诊断」「ahk_diagnostics 工具」、或诊断结果可疑（干净脚本报『变量从未被赋值』、诊断永远为空）时读
summary: thqby 的 AHK2 语言服务随仓分发在 crates/app/resources/ahk-lsp，但本机 fork（D:\MyFiles\workspace\js\vscode-autohotkey2-lsp，v3.1.3 修改版）目录齐全时优先；必须扩展目录布局（ahkProvider.ahk + syntaxes），否则静默误报；诊断只在条数变化时推送，documentSymbol 是同步点
---

# 内置的 AHK v2 语言服务（`ahk_diagnostics`）

适用条件：改动 `crates/app/src/tools/ahk_lsp/`、排查「AHK 诊断结果不对」、
或要给别的语言接同类 LSP 方案。

## 位置与形态

| 项 | 值 |
| --- | --- |
| 随仓产物 | `crates/app/resources/ahk-lsp/`（`server/dist/server.js` + `ahkProvider.ahk` + `syntaxes/*`，共约 1.6 MB） |
| 来源 | thqby/vscode-autohotkey2-lsp `v3.1.2`（提交 `67c53b2`），LGPL-3.0，**未修改** |
| 本地 fork 覆盖（优先） | `assets::LOCAL_FORK_ROOT` = `D:\MyFiles\workspace\js\vscode-autohotkey2-lsp`（thqby v3.1.3 + inference / instance-member 修复）。`RUNTIME_FILES` 齐全时 `ensure_bundle` 直接返回它的 `server/dist/server.js`、**不解包**内嵌副本；缺文件 / 目录不在则回落。报告 banner 的版本跟着变（`LOCAL_FORK_VERSION` = 3.1.3） |
| 解包目标 | `<数据目录>/ahk-lsp/3.1.2/…`（`assets::BUNDLE_VERSION` 即目录名） |
| 运行 | `node <解包目录>/server/dist/server.js --stdio`，每文件一个进程 |
| 本机已装扩展（对照用） | `%USERPROFILE%\.vscode\extensions\thqby.vscode-autohotkey2-lsp-3.1.2` |

自建产物与官方扩展的 `server/dist/server.js` **sha256 相同**（`14FC05E8…8829`）——上游构建可复现。
重建：`npm ci && node esbuild.mjs`（`build-cli` 构建的是格式化 CLI，与诊断无关）。

**换了包内布局却不升 `BUNDLE_VERSION`，旧文件不会被清理**（解包只「缺了才写」，没有删除路径）：
2026-12-05 从「只放 `server.js`」改成还原扩展目录布局后，`<解包目录>/server.js` 就留成了
一个 470 KB 的孤文件——不影响行为，但要手工删一次。**真正换版本时升 `BUNDLE_VERSION` 即可**
（目录名变了，旧的整个目录成死数据，可手工清）。

## 四条实测结论（违反任何一条都会得到「看起来在跑、实际误报」）

1. **必须还原扩展的目录布局**。`server.js` 用 `resolve(__dirname, "../..")` 当上下文目录，
   从 `<上下文>/server/dist/ahkProvider.ahk` 起 AHK 子进程取内置函数清单，从
   `<上下文>/syntaxes/ahk2.d.ahk` 等取语言定义。只解包一个 `server.js`：
   语法错误照样报，但**内置函数全不认识**——干净脚本会得到
   `Variable 'MsgBox' appears to never be assigned a value`（warning + hint 各一条）。
   补上 `ahkProvider.ahk` + `ahk2.d.ahk` 即恢复；当前分发的是整份 `syntaxes/`（与编辑器一致）。
2. **诊断只在条数变化时推送**（上游 `lexer.ts::sendDiagnostics` 用 `last_diags` 去抖）：
   干净文件**收不到** `publishDiagnostics`，「没收到」与「还没解析完」不可区分。
   不能拿超时判「干净」。
3. **`documentSymbol` 是同步点**：`didOpen` 后不发请求，某些文件 25 秒都不出诊断；
   补一个 `documentSymbol` → 约 60 ms 响应，约 570 ms 后诊断到达。把「收到它的响应」当解析完成。
4. **`workspace/configuration` 必须回与 `items` 等长的 `{}` 数组**，回 `null` 时服务器不推诊断。

## 跨文件污染（因此一文件一进程）

同一份干净文件：单独起会话 → 0 诊断；在「刚诊断过一份语法错误文件」的会话里 →
多出一条假 `MsgBox` warning。这与既有的 `ahk-lsp-diagnostics-probe` 那条「看到诊断先怀疑会话状态」
同根。所以 `client::diagnose` 对每个文件独立 `spawn → handshake → check → kill`。

## 耗时读数（2026-12-05，本机 Node v24）

| 阶段 | 实测 |
| --- | --- |
| Node 启动 + 载入 1.6 MB 产物（`initialize` 响应） | 150~230 ms |
| `didOpen` → `documentSymbol` 响应 | 6~70 ms |
| `didOpen` → 诊断到达 | 约 540~580 ms（服务端 500 ms 去抖） |
| 单文件端到端 | **1.2~1.4 s** |

目录模式默认 20 个文件 ≈ 26 s；上限 50 个已接近 `run_command` 的 300 s 看门狗。

## 判据

- 触发：`write_file` / `edit_file` 成功且路径是 `.ahk` / `.ah2` / `.ahk2`（大小写不敏感），
  `dryRun` 不算；挂点在 `BuiltinTools::execute`（唯一漏斗）。
- 严重级：LSP 1 error / 2 warning / 3 info / 4 hint。**缺 `severity` 字段 = 错误**（语法错误就是这样），
  当成 hint 会被默认过滤掉。默认只报 ≤2，hint 条数写进结果。
- 「超时未判定」**不等于**「无诊断」：前者不宣称文件是干净的。
- `pipeline.rs` 把 `ahk_diagnostics` 归**只读**（`READ_ONLY_TOOLS`），工作区不存在时仍下发。

## 排查顺序

1. 工具结果里出现 `Variable 'Xxx' appears to never be assigned a value`（Xxx 是内置函数名）
   → 先怀疑解包目录缺 `ahkProvider.ahk` / `syntaxes/`（见结论 1），不是代码有问题。
2. 诊断永远为空 → 看 `CODER_NODE` / `node --version`；再看客户端有没有在 `didOpen` 后补
   `documentSymbol`（结论 3）。
3. 个别文件超时 → 用 `.tmp/` 探针单独跑那一个文件；若是大文件里的 `#Include` 递归，参考
   `ahk-lsp-diagnostics-probe` 那条「互 include 两个库容易让 parseScript 递归失控」。
