# AHK 静态诊断（内置语言服务）

**定位：现状描述（2026-12-05 落地）。** 讲的是「为什么把 AutoHotkey v2 语言服务编进本仓、
它怎么被驱动、判据与上限在哪」。用户侧用法在
[`CONFIGURATION.md`](./CONFIGURATION.md) §6.1 的 `ahk_diagnostics` 一行。

## 一句话

`ahk_diagnostics` 工具 + 「写完 `.ahk` 自动跑一次」，都走同一条内置 LSP 会话：
模型不需要记得调任何工具，改完脚本就看见语法错误、未赋值变量、缺失的 `#Include`。

## 为什么内置，而不是用机器上已装的 VS Code 扩展

| 方案 | 代价 | 失效形态 |
| --- | --- | --- |
| 复用 `~/.vscode/extensions/thqby.vscode-autohotkey2-lsp-*/server/dist/server.js` | 零 | 换台没装扩展的机器就整体失效，而**失效与「代码没问题」在结果里不可区分** |
| 随仓分发一份（当前做法） | 二进制 +1.6 MB、`git` 多存一份产物 | 需要 Node ≥ 18 |

「诊断为空」与「诊断不可用」必须可区分，这是选后者的唯一理由。版本固定还带来一个附加好处：
诊断结果可复现，不受用户扩展版本影响。

来源、提交号、sha256、重建命令与 LGPL-3.0 义务的履行方式，全部住在
[`crates/app/resources/ahk-lsp/NOTICE.md`](../crates/app/resources/ahk-lsp/NOTICE.md)，
不在本文重复。

## 本机 fork 覆盖（`assets::LOCAL_FORK_ROOT`）

`assets::ensure_bundle` 在解包内嵌副本**之前**先看一个本地目录：

```text
D:\MyFiles\workspace\js\vscode-autohotkey2-lsp    （目录布局 = 扩展根：server/dist/server.js + ahkProvider.ahk + syntaxes/）
```

该目录的 `RUNTIME_FILES` 齐全时直接用它当语言服务（不解包，报告 banner 显示 `LOCAL_FORK_VERSION`
= 3.1.3），缺文件 / 目录不存在时回落内嵌 bundle。这份 fork 是 thqby v3.1.3 + inference /
instance-member 修复；改完 `node esbuild.mjs` 重出 `server/dist/server.js` 即生效（重起 coder 后），
不必把产物拷进 `resources/ahk-lsp/` 再重编译。判据必须「齐全」而不是「`server.js` 在」：
缺 `ahkProvider.ahk` / `syntaxes/` 时服务照常起来但静默误报（见上一节那张表）。

## 必须还原扩展的**目录布局**（这条是实测出来的）

`server.js` 里写着 `createConnection(..., resolve(__dirname, "../.."))`：它把「扩展根」当上下文目录，
然后

- 从 `<上下文>/server/dist/ahkProvider.ahk` 起一个 AHK 子进程取**内置函数清单**；
- 从 `<上下文>/syntaxes/ahk2.d.ahk`、`ahk2_common.json`、`winapi.d.ahk` 等载入语言定义。

**只解包一个 `server.js` 时它照常工作，但内置函数一个都不认识**：一份干净脚本会得到

```
3:1  warning  Variable 'MsgBox' appears to never be assigned a value
3:1  hint     The symbol is used only here
```

2026-12-05 实测对照（同一份干净脚本）：

| 解包内容 | 结果 |
| --- | --- |
| 只有 `server.js` | 2 条假诊断 |
| `+ ahkProvider.ahk`, `+ syntaxes/ahk2.d.ahk` | 0 条 |
| 再补齐其余 `syntaxes/*`（当前分发内容） | 0 条，且与装了扩展的 VS Code 逐条相同 |

所以解包的是**整份目录镜像**，入口固定在 `server/dist/server.js`。`assets::ENTRY` 一旦挪层，
症状不是报错而是**静默误报**——护栏 `解包路径带版本且入口在server_dist下` 守这一点。

## 协议层三条实测细节

1. **诊断只在条数变化时推送**（上游 `lexer.ts::sendDiagnostics` 用 `last_diags` 去抖）。
   干净文件**根本不会收到 `publishDiagnostics`**，于是「没收到」与「还没解析完」在协议层
   不可区分。用超时判「干净」会在慢机器上把真错误判成干净。
2. **`documentSymbol` 是可靠的同步点**：它强制服务器解析到位并顺带触发诊断。实测（28 KB 文件）：
   `didOpen` 后不发任何请求 → 25 秒内一条诊断都没有；同一份文件补一个 `documentSymbol`
   → 6 ms 拿到响应、约 570 ms 后拿到 8 条诊断。本模块把「收到该响应」当作解析完成，
   之后才开始计等待窗口（`Options::diag_wait`，默认 2 s）。
3. **`workspace/configuration` 必须回与 `items` 等长的 `{}` 数组**。回 `null` 时服务器
   不推诊断，看起来像「一切正常」。

这三条都写在 `client.rs` 的模块文档里（离代码近），本文只交代为什么它们是判据的一部分。

## 一个文件一个进程

常驻一个 server 能省下每次约 150 ms 的启动，但会引入**跨文件污染**：实测同一份干净文件
在「刚诊断过一份语法错误文件」的会话里会多出一条假 warning。这与
`.coder/memory/` 里那条「看到可疑诊断先怀疑会话状态」同根。

因此每个文件一个 `kill_on_drop` 的子进程，用完即杀。单文件端到端 1.2~1.4 s，其中启动
0.15 s、诊断约 0.6 s，其余是协议等待窗口。进程与句柄都是**有界**的（7x24 标准）。

## 自动那一路挂在哪

挂点是 `tools::BuiltinTools::execute`——**全部内置工具调用的唯一漏斗**。

判据（都在 `ahk_lsp::after_write`，逐条可查）：

1. 工具名是 `write_file` / `edit_file`；
2. 结果为成功（失败写入没有落盘，诊断的是旧内容）；
3. 被改路径是 `.ahk` / `.ah2` / `.ahk2`（大小写不敏感）；
4. `edit_file` 的 `dryRun` 不诊断（磁盘零改动）。

命中就**追加**到同一条工具结果的 `output` 后面（不是新消息）：诊断属于那次写入的结论，
分开成两条会失去因果顺序，还多花一次上下文。

「自动」做在这里而不是写进提示词，是因为后者只能靠模型自觉——而「改完没检查」恰恰是
没有痕迹可查的失败形态。同理，位置选 `execute` 而不是每个工具内部：那是唯一不需要
以后每次新增写类工具都记得接一遍的地方。

## 判据与上限（有界性）

| 项 | 值 | 为什么 |
| --- | --- | --- |
| 单文件超时 | 12 s | 握手/解析异常时不让一次调用挂死 |
| 整批总时限 | 120 s | `per_file × max_files` 会超过工具看门狗的 300 s，那时整批被杀且一条结果都拿不到；过了总时限的文件标「未判定」 |
| 单文件诊断等待 | 2 s（+400 ms 收尾） | 服务端 500 ms 去抖；收尾窗口防第二批 |
| 目录模式默认/上限文件数 | 20 / 50 | 单文件约 1.3 s，50 个已接近看门狗上限 |
| 目录递归深度 | 2 层 | `.ahk` 项目一般两层内；更深的一律不扫 |
| 扫描目录项上限 | 2000 | 内存有界：千万级目录不该先把 `Vec` 撑爆 |
| 诊断条数 | 只按 `min_severity` 过滤（缺省只报错误+警告） | hint（「这个符号只在这里用到」）是噪音，条数写进结果 |
| 单条消息长度 | 300 字符 | `#Include` 缺失会把整条绝对路径塞进消息 |

**「超时未判定」与「无诊断」是两个词**，呈现层不许合并（护栏
`超时未判定不得渲染成无诊断`）。前者下一步是「换个方式查」，后者是「没问题」。

## 明确不做

- **不改文件**：只读诊断。LSP 的 code action / 自动修复会让「谁改了这个文件」失去唯一来源
  （`edit_file` 的原子写与改动记账是那条链的判据）。
- **不做常驻 server**，也不做文件监视：后者带来无界的后台开销与重复报告；判据是「写入动作」，
  它天然有界。
- **不做 `ahk` v1 方言的额外判断**：语言服务按 `#Requires` 自己决定，本模块不重复实现。
- **不把诊断结果落库**：它不是会话事实，只是那次工具调用的输出。

## 怎么验证

```powershell
# 判据（纯函数：URI 编码 / 诊断解析 / 路径提取 / 目录收集 / 报告文案）
cargo test -p app --lib ahk_lsp

# 真实链路（需要 Node ≥ 18，走 --ignored）
cargo test -p app --lib -- --ignored ahk_lsp
```

真实那条同时守「上游产物能用」与「文件之间不串味」（夹具故意让脏文件排在干净文件前面）。
反向对照做过四条（`is_ahk` 去掉小写化 / 删掉超时分支 / `after_write` 去掉失败早退 /
入口挪出 `server/dist`），每条都点名它自己的用例。
