# Coder 项目索引

## 概览
Rust/Axum 后端 + React/Vite 前端的本地 AI 编程工具。文件与 shell 工具已直接编译进 `crates/app`，不再运行外部插件进程；应用 memory 功能已删除。

## 常用命令
- 后端检查：`cargo check --workspace`
- 后端测试：`cargo test --workspace`
- Release 构建：`cargo build --release --workspace`
- 前端构建：在 `frontend/` 执行 `npm run build`
- 完整发布：`pwsh ./build.ps1`

## 关键路径
- `crates/app/src/tools/`：内置文件与 shell 工具
- `crates/app/src/agent.rs`：Agent 循环与工具分发
- `crates/app/src/routes.rs`：HTTP API
- `frontend/src/`：React 前端
- `.pi/memory/`：Agent 私有项目事实与会话快照（不提交）

## 约定
- 会话 cwd 是文件和命令工具的执行隔离目录。
- `/api/tools` 返回内置工具清单，不存在插件注册接口。
- 详细项目事实见 `.pi/memory/facts.md`。

项目使用的外部库 https://github.com/64bit/async-openai