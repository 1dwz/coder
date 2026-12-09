---
name: token 遮蔽与虚拟标识
description: 改 / 排查本地认证 token（tokens.txt、虚拟标识、模型看到的 token 被换成 github-pat-<hash>）时读：三段配置格式、sha256 派生、还原与再遮蔽的三个接入点，以及「提示词里看不到 token」的排查顺序
summary: 真实 token 只住 <数据目录>/tokens.txt 与实际执行；其余文本一律只出现 github-pat-<sha256 前 12 位>|展示名
---

# token 遮蔽与虚拟标识

**适用**：要新增一种本机凭据、排查「模型说没有 token / 写进文件的是假串 / 结果里还是真 token」、
或要判断某段文本该不该被遮蔽时。

## 判据（一句话）

**真实 token 只允许出现在两处**：`<数据目录>/tokens.txt`，以及它被还原之后的实际执行
（写进文件、拼进命令、填进配置）。其余一切文本——工具结果、messages、run_events、日志、
发往上游的上下文、工具卡、system 的 env 段——只出现虚拟标识。

作者唯一：判据与替换实现都住 `crates/app/src/tokens/mod.rs`，接入点只调用它，不自带第二份。

## 配置

`<数据目录>/tokens.txt`，UTF-8 无 BOM，三段一行：`前缀|展示名|真实token`。
空行与 `#` 注释忽略；缺段 / 空段 / 真实值不足 8 字符 / 真实值重复 → 该行记 warn 并跳过
（坏一行不作废整份配置，也不静默当成没配）。**每次用到都重新读盘**：改完即生效，不用重启。

## 虚拟标识与两个方向

- `virtual_name` = `前缀-<sha256(真实值) 前 12 位小写 hex>`；`virtual_label` =
  `virtual_name|展示名`。由真实值派生 ⇒ 重启 / 换机器都不变（变了就击穿上游前缀缓存）。
- 遮蔽（真→虚）逐字子串替换，先长后短；不含 token 的文本一个字节都不动。
- 还原（虚→真）**先换完整标识、再换裸前缀**。顺序颠倒会把 `label` 切成「真实值|展示名」，
  展示名被当成凭据的一部分落进文件 / 命令。
- 兜底清洗是递归的（对象 / 数组 / **键名**都换）；还原只动值不动键（参数的键是 schema 名）。

## 三个接入点（漏一个就是一条泄漏路径）

| 位置 | 做什么 |
|---|---|
| `tools::BuiltinTools::execute` | 入参还原 + 结果遮蔽（`output` / `error`）+ 洗 `stored` 落盘副本 |
| `agent::tool_round` | 结果再遮蔽一次——MCP / 插件 / 队友 / 收尾这些**不经过** execute |
| `llm::http::build_request_with` | 整份消息再遮蔽一次——发往上游的最后一道闸 |

再遮蔽是幂等的，串三次的代价只是一次读盘。

## 排查顺序

1. 清单没出现：先看 `GET /api/prompt?cwd=…` 的 env 段。没有 → 文件不在
   `paths::data_dir()` 解析到的目录（`CODER_DATA_DIR` 会改它），或每行都不是三段。
2. 写进文件的是 `github-pat-…`：还原没生效——只有**内置工具**的入参会被还原（外部 MCP /
   插件的入参不还原，别指望它们），而内置工具的还原点只有 `BuiltinTools::execute` 一处。
3. 结果里还是真 token：先确认那条工具是不是内置的。内置 → 看 `scrub_response` 有没有被接；
   外部 → 看 `tool_round` 那一次兜底。
4. 上游收到真 token：只剩 `build_request_with` 那道闸，它挡的是「已序列化的消息」。
5. 日志里有真 token：只有 hook 的提示与反馈被显式遮蔽过；其它日志本仓不打印工具载荷。

## 反向对照（改坏了怎么发现）

`crates/app/src/tokens/tests.rs` 的 19 条用例各自写明「删掉哪一处会变红」，已逐一实测：
删 `scrub_response` → 读 / 检索用例红；删入参还原 → 写文件与命令用例红；删请求体遮蔽 →
上游用例红；删模板里的 `{{ tokens }}` → system 段用例红。

## 本机现状（2026-12-09 冒烟后）

`<数据目录>/tokens.txt` 里已有一条三段配置（`github-pat|我的个人github token|<真实值>`），
部署后 `GET /api/prompt?cwd=<工作区>` 的 env 段能见到 `ghp_9f3ab2c7d1e4f5a6b7c8d9e0f1a2b3c4d5e6`
与使用说明，整份响应里搜不到真实值；用该标识写文件 / 跑命令时磁盘与命令收到真实值，而工具结果
与回读只显示标识。要换凭据就改这一行的第 3 段（标识会随之变成新的 12 位 hash）。

## 踩过的坑

- **用例不得改进程级 `CODER_DATA_DIR`**：改了它，同一进程里其它读 `paths::data_dir()` 的用例
  会在那个窗口里读到本用例的临时目录（实测 `tools::limit` 的落盘副本与 `ahk_lsp::assets` 的
  解包路径间歇性红）。用 `tokens::pin_config_at`（线程局部注入，只在 test 构建存在）。
- 洗 `stored` 落盘副本必须走 `crate::text::write_atomic`：模型会立刻 `read_file` 回读它，
  裸写会读到半截内容，且 `text::tests::生产路径不得有裸文件写` 会红。
- 「命令里填了虚拟标识到底有没有被执行成真实值」不能靠结果里有没有虚拟标识判断——遮蔽会把
  两种情形抹平。要让命令自己比较（`$v -eq '<真实值>'` 输出 `True`）。
