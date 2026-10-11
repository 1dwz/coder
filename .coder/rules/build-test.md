---
description: 构建、部署与自迭代的流程与门禁
inject: full
---
# 构建与自迭代

产物写 dist\coder\coder.exe.new;替换与重启由仓库外看门狗 C:\Program Files\RoboTask\RoboTask.exe 完成.
- 判据:coder.exe 的 ParentProcessId 指向 RoboTask.exe;Get-ScheduledTask/Get-Service 搜不到不等于没有.
- 不要手工替换/重启 coder.exe(会与 RoboTask 抢文件).
- 替换生效:target\release\coder.exe 与 dist\coder\coder.exe 的 Get-FileHash 相等,且 Get-Process coder 的 StartTime ≈ .new 的 LastWriteTime.
- **哈希相等只在「同一文件被复制」这一语境下有效,不代表「同一源码」**:Rust 构建非可复现,同源码两次 `cargo build --release` 产出的 PE 头 `TimeDateStamp`(偏移 0x88)不同,实测两份 22.1 MB 产物差 133 字节(0.0006%)、大小完全相同。因此**手工 `cargo build --release` 后再与 dist 比哈希必不相等**,别据此判定「没部署上」;要确认线上是否含当前源码,改为在两侧二进制里定位该源码特有的字符串并比对相同偏移处的字节。

# check.ps1

pwsh ./check.ps1;-Fast=fmt+clippy;-Backend=Rust 三项;-Frontend=前端;-E2E=追加端到端.
- 退出码=失败步骤数;一步失败不中断后续;clippy 用 -D warnings.
- -E2E 默认不跑:3 个 #[ignore] 用例打 LLM 网关 127.0.0.1:3099,离线必红.
- 只验证不部署(不产 .new);先 check 后 build.
- 退出码读法见 AGENTS.md「验证纪律」段(唯一出处):本段只记本脚本的判定口径。

# build.ps1

pwsh ./build.ps1;前端未改加 -SkipFrontend.
行为:检查 cargo/node/npm -> 构建前端 -> cargo build --release --workspace -> 复制 target\release\coder.exe 为 dist\coder\coder.exe.new -> 等 5 秒.
不终止任何进程,不覆盖 dist\coder\coder.exe.

# 前端改动验证

cd frontend->npm test->npm run test:e2e->npm run build.
静态检查:check-imports.mjs 用了没导入->ReferenceError;check-unused-imports.mjs 导了没用;check-undefined.mjs 未声明标识符;check-tdz.mjs 先引用后声明;check-imports.mjs 末段漏登记 src/*.test.mjs 与 src/*.e2e.mjs 进 package.json 两条 test 链(新增测试免改 package.json,门禁会红).
- 禁用"全文出现次数<=1"判 import 没人用.
- 验收:browser_navigate 到 http://127.0.0.1:7610,browser_evaluate 收集 window.onerror 与 console.error,断言 #root 非空.

# 自迭代闭环

改源码->pwsh ./build.ps1->看门狗替换 .new 重启->recover_runs 恢复未完成任务.
- recover_runs(crates/app/src/main.rs,bootstrap() 后、启动 HTTP 前):读 runs 表 pending/running,调 agent::spawn_run(state, run_id, true);必须用 spawn_run 而非裸 tokio::spawn(run_chat),否则 runs.status 永停 running 被 idx_runs_one_active 锁死会话.
- 上下文由 DB 消息重建,工具循环缺口由 heal_orphan_tool_calls 自愈.
- run_events 三层回收:活跃帧裁窗;finish_run 终态只留 outcome;周期维护清旧终态;终态正文必须同落 messages 表,只写事件不写消息刷新即丢.

# Pake 前端壳

- 图标 assets\app-icon.ico(换图标重跑打包);dist\pake 只留 Coder.msi,删 Coder.exe;服务端 dist\coder\coder.exe.
- 脚本 D:\MyFiles\workspace\skills\pake-webapp\scripts\build-pake.ps1(pi 技能库,非 coder 技能目录;coder 的实际技能目录与生效数以 .coder/memory/skills-subsystem.md 为准,勿在本文件复制其值).
- 执行前存 dist\coder\coder.exe 哈希,构建后比对.
- 冷编译约 3.3 分钟(用 run_background);Coder.msi 约 3.4 MB.
- 先注入 MSVC 环境(`C:\BuildTools\VC\Auxiliary\Build\vcvars64.bat`):`cmd /c call "C:\BuildTools\VC\Auxiliary\Build\vcvars64.bat" >nul && set` 逐行按首个 `=` 切分写入进程环境,再设 `$env:RUSTUP_TOOLCHAIN='stable-x86_64-pc-windows-msvc'` 与 `$env:PAKE_USE_CN_MIRROR='1'`。

```
pwsh D:\MyFiles\workspace\skills\pake-webapp\scripts\build-pake.ps1 -Url http://127.0.0.1:7610 -Name Coder -OutDir D:/MyFiles/workspace/rust/coder/dist/pake -Icon D:/MyFiles/workspace/rust/coder/assets/app-icon.ico -ExtraArgs "--show-system-tray --hide-on-close --keep-binary --min-width 800 --min-height 600"
Remove-Item D:/MyFiles/workspace/rust/coder/dist/pake/Coder.exe -Force -ErrorAction SilentlyContinue
```

验收:7610 通;退出码 0 且输出"打包成功";Coder.msi 最新;无 Coder.exe;服务端 coder.exe 未覆盖;安装后托盘正常,关闭隐藏到托盘.
