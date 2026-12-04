# 第三方组件：AutoHotkey v2 语言服务（LSP server）

`server.js` 是 [thqby/vscode-autohotkey2-lsp](https://github.com/thqby/vscode-autohotkey2-lsp)
编译后的 **server 端 bundle**，原样随本仓分发，作为 `ahk_diagnostics` 工具与「写完 `.ahk`
自动跑一次诊断」的判据来源。本仓**未修改其源码**——产物与上游发布的 VS Code 扩展里的
`server/dist/server.js` 逐字节相同（见下方 sha256）。

| 项 | 值 |
| --- | --- |
| 上游 | https://github.com/thqby/vscode-autohotkey2-lsp |
| 版本 | `v3.1.2`（tag），提交 `67c53b208c83dc420a2d1bc9cfd494ce5c0152ba` |
| 许可证 | **LGPL-3.0**（全文见同目录 `LICENSE`） |
| 产出物 | `server/dist/server.js`，470725 字节 |
| sha256 | `14FC05E834B06F4498CDA9D8C41A11445A50AB4BD0B38E989D97B734A1538829` |

## 怎么重新生成

```powershell
git clone --depth 1 --branch v3.1.2 https://github.com/thqby/vscode-autohotkey2-lsp.git
cd vscode-autohotkey2-lsp
npm ci --no-audit --no-fund   # 装 esbuild 与运行期依赖
node esbuild.mjs              # 产物在 server/dist/server.js
```

上游 `package.json` 的 `build-cli`（`node esbuild.mjs --cli`）不是这个 bundle——它构建的是
**格式化 CLI**，与诊断无关。诊断能力只在 LSP server 里，所以必须走 `node esbuild.mjs`。

## 运行时形态

`crates/app/src/tools/ahk_lsp/assets.rs` 把它经 `rust-embed` 编进二进制，首次使用时解包到
`<数据目录>/ahk-lsp/<版本>/server.js`，再用 `node <该文件> --stdio` 起一个标准 LSP 会话。
需要 Node ≥ 18（本机实测 v24）。换版本就改 `assets.rs::BUNDLE_VERSION` 并替换本目录的文件。

## LGPL-3.0 义务的履行方式

- **许可证全文**随仓分发（`crates/app/resources/ahk-lsp/LICENSE`），用户的二进制里也带着它
  （`rust-embed` 一并打包）。
- **源码可获得**：上游仓库与精确提交号写在上表；本仓未做任何修改，因此上游该提交即对应源码。
- 若要修改该 bundle，必须同样公开修改后的源码——本仓不打算修改它。
