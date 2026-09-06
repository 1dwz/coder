# coder 项目长期记忆

## 项目定位
- AI 编程服务器（WorkBuddy 风格），Windows 专属，网页即 GUI。
- 架构：coder.exe 主进程（axum :7610，调度中枢）+ addon/xxx-tool.exe 插件（自带 HTTP 服务）+ data/data.db（SQLite WAL）。组件间全部 HTTP。

## 关键约定
- 插件协议（crates/common）：GET /manifest、POST /execute（args.cwd 由主进程注入做执行隔离）、GET /healthz；启动后 POST {CODER_MAIN_URL}/internal/register。
- 插件生命周期：主进程扫描 addon/ 自动拉起（随机空闲端口，env 注入 CODER_PLUGIN_PORT/CODER_MAIN_URL），5s 心跳，失败限流 10s 重启。
- 热替换：.new 哨兵文件（addon/xxx-tool.exe.new）——Windows 运行中 exe 无法覆盖；主程序 kill→旧 exe 改 .old→.new 改 .exe→重拉→新进程注册且心跳正常后自动删 .old。
- 会话 id = 32 位 hash(cwd) + "-" + yyyyMMdd-HHMMSS；侧边栏按 cwd 分组。
- LLM：OpenAI 兼容，settings 表可配（llm_base_url/api_key/model），base_url 空 = 内置 mock 模式。
- 前端 React+Vite 构建产物（frontend/dist）入库并 rust-embed 打包进 exe；改前端后需 npm run build 再 cargo build。
- 运行时布局：coder.exe 与 addon/、data/ 同级（工作目录相对路径）；env 可覆盖 CODER_PORT/CODER_DATA_DIR/CODER_ADDON_DIR。

## 踩坑记录
- Windows 运行中 exe 不能覆盖 → 用 .new 哨兵 + rename 方案（rename 运行中文件是允许的）。
- rust-embed folder 路径相对 crate 根：crates/app 里要写 ../../frontend/dist。
- rusqlite PoisonError 持有非 Send MutexGuard，不能直接 `?` 进 anyhow，需 map_err 转换。
- tokio 子进程超时终止：wait_with_output 会消耗 child，需先 take 管道再 wait。
- fs-tool 路径校验必须拒绝绝对路径（base.join(绝对路径) 会整体替换导致越界）。
