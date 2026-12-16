//! 变更与持久化：断开、重连、启用开关、增删、写回
//!

use crate::integrations::plugins::{
    Plugin, PluginConfig, PluginConfigFile, PluginManager, PluginStatus, TOOL_SEPARATOR,
};

use std::path::PathBuf;

impl PluginManager {
    /// 断开指定插件（Connected → Idle）。
    pub async fn disconnect(&self, name: &str) -> bool {
        let mut guard = self.plugins.write().await;
        let found = if let Some(p) = guard.iter_mut().find(|p| p.config.name == name) {
            // **必须递增代次**（2026-11-24 补齐，与 `mcp::disconnect` 对齐）：连接是异步的，
            // 在飞的那次握手回来时 `accepts_connect_result` 会校验代次——不递增的话，
            // 「点了断开，过一会它自己又连上」就会复现。`Plugin::generation` 的文档
            // 本来就写着「不校验代次会让在飞结果把刚置下的 Idle 又拨回 Connected」。
            p.generation = p.generation.wrapping_add(1);
            p.status = PluginStatus::Idle;
            tracing::info!(plugin = %name, "插件已断开");
            true
        } else {
            false
        };
        if found {
            // 断开使该插件的工具从下发集合消失：通知每个工具轮重建（与 mcp 侧同条）。
            self.bump_revision();
        }
        found
    }

    /// 断开并立即重连指定插件。
    ///
    /// 返回 `false` = 压根没这个名字（调用方据它回 404）。
    /// 旧签名无返回值，于是「重连一个已被删掉的插件」是一次静默空转——
    /// 端点无条件回 `ok:true`，界面刷新后状态字不变，用户分不清「该改配置」还是「该等」。
    pub async fn reconnect(&self, name: &str) -> bool {
        if !self.disconnect(name).await {
            return false;
        }
        self.connect_many(&[name.to_string()]).await;
        true
    }

    /// 启用/禁用插件：更新内存配置 → 写回 plugins.json → 禁用则断开、启用则立即连接。
    /// 禁用即断开（Idle）；启用立即连接（连接失败仅标记 Failed，不报错）。
    pub async fn set_enabled(&self, name: &str, enabled: bool) -> Result<(), String> {
        {
            let mut guard = self.plugins.write().await;
            let Some(p) = guard.iter_mut().find(|p| p.config.name == name) else {
                return Err(format!("未找到插件 `{name}`"));
            };
            p.config.enabled = enabled;
            if !enabled {
                // 同 `disconnect`：递增代次，否则在飞的连接会把这个刚禁用的插件
                // 静默恢复成 Connected——这与 MCP 侧 `set_enabled` 注释里写的是同一条不变量。
                p.generation = p.generation.wrapping_add(1);
                p.status = PluginStatus::Idle;
            }
        }
        self.persist_config()
            .await
            .map_err(|e| format!("写回 plugins.json 失败: {e}"))?;
        if enabled {
            tracing::info!(plugin = %name, "插件已启用，立即连接");
            self.connect_many(&[name.to_string()]).await;
        } else {
            // 禁用即断开：其工具必须从下一个工具轮起从下发集合消失。连接路径自己会在
            // 写回 Connected 时递增代次，禁用这条（直接置 Idle）得自己来（与 mcp 侧同条）。
            self.bump_revision();
            tracing::info!(plugin = %name, "插件已禁用");
        }
        Ok(())
    }

    /// 新增或编辑插件配置并写回 `plugins.json`。
    ///
    /// `original_name` 为 `Some(旧名)` 表示**编辑**该插件（允许改名，改名后按新名连接）；
    /// `None` 表示**新增**（名字已存在则报错，避免静默覆盖）。
    /// 校验：`name` 非空且不含分隔符 `__`；`url` 非空（trim 后）。
    /// 写入后：新增/改名 → 断开旧名（若有）并以新配置连接；仅改 url/vars → 重连以拉取新 manifest。
    pub async fn upsert_with_remove_vars(
        &self,
        config: PluginConfig,
        original_name: Option<&str>,
        remove_vars: &[String],
    ) -> Result<(), String> {
        let name = config.name.trim().to_string();
        if name.is_empty() {
            return Err("插件名不能为空".to_string());
        }
        if name.contains(TOOL_SEPARATOR) {
            return Err(format!("插件名不能包含 `{TOOL_SEPARATOR}`"));
        }
        if config.url.trim().is_empty() {
            return Err("插件 url 不能为空".to_string());
        }
        let mut new_config = config;
        new_config.name = name.clone();
        for key in remove_vars {
            new_config.vars.remove(key);
        }

        let old_name = {
            let mut guard = self.plugins.write().await;
            match original_name {
                Some(orig) => {
                    // 编辑：先做名字占用校验（先于可变借用），再定位条目
                    if orig != name && guard.iter().any(|p| p.config.name == name) {
                        return Err(format!("插件名 `{name}` 已存在"));
                    }
                    let Some(p) = guard.iter_mut().find(|p| p.config.name == orig) else {
                        return Err(format!("未找到插件 `{orig}`"));
                    };
                    // UI 不回显 secret 值：编辑时只用提交的非空值覆盖，保留未填写的已有变量。
                    let mut merged = p.config.vars.clone();
                    merged.extend(new_config.vars.clone());
                    for key in remove_vars {
                        merged.remove(key);
                    }
                    new_config.vars = merged;
                    p.config = new_config.clone();
                    p.status = PluginStatus::Idle; // 配置已变，置 Idle 待重连
                    orig.to_string()
                }
                None => {
                    if guard.iter().any(|p| p.config.name == name) {
                        return Err(format!("插件名 `{name}` 已存在"));
                    }
                    guard.push(Plugin {
                        config: new_config.clone(),
                        status: PluginStatus::Idle,
                        generation: 0,
                    });
                    name.clone()
                }
            }
        };
        // **工具集合可能已经变了**（新增 / 改名 / 启用 / 禁用 → 其工具从下发集合里出现或消失）：
        // 必须递增代次，否则当前 run 的 `CapabilitySnapshot` 不变、不会重建 schemas，
        // 模型继续被递着已不存在的 `ex__<name>__<tool>`，一调就失败（`plugins/mod.rs::revision`
        // 的文档写着「漏一处不会报错」）。
        //
        // 位置在**写盘之前**：内存此刻已经改完，而写盘可能失败（磁盘满 / 被占用）——
        // 那时界面报「保存失败」但内存已经是新集合，少递增一次就会让模型看到与内存不符的
        // 工具集合（磁盘与内存分叉只影响重启后的回退，不影响本次运行）。
        self.bump_revision();
        self.persist_config()
            .await
            .map_err(|e| format!("写回 plugins.json 失败: {e}"))?;
        tracing::info!(plugin = %name, original = %old_name, "插件配置已保存");
        // 启用态才连接（禁用态保持 Idle）
        if new_config.enabled {
            self.connect_many(std::slice::from_ref(&name)).await;
        }
        Ok(())
    }

    /// 删除插件（内存 + 写回 `plugins.json`）。返回是否找到该插件。
    pub async fn remove(&self, name: &str) -> Result<bool, String> {
        let removed = {
            let mut guard = self.plugins.write().await;
            let before = guard.len();
            guard.retain(|p| p.config.name != name);
            before != guard.len()
        };
        if !removed {
            return Ok(false);
        }
        // 删掉的插件，其工具必须从下一个工具轮起从下发集合消失：没递增代次时当前 run
        // 不会重建 schemas，模型会继续看到 `ex__<name>__<tool>` 并一调就失败
        // （与上面 `upsert` 同一理由，同一条纪律：变更必然伴随代次递增）。
        // 同样放在写盘之前：内存已删，写盘失败也不能让本次 run 继续拿着已删的工具。
        self.bump_revision();
        self.persist_config()
            .await
            .map_err(|e| format!("写回 plugins.json 失败: {e}"))?;
        tracing::info!(plugin = %name, "插件已删除");
        Ok(true)
    }

    /// 把当前内存配置写回 `plugins.json`（保持声明顺序）。
    ///
    /// **上一次读盘失败时拒写**（2026-12 对抗审查第十四轮 P1，不可逆数据丢失）：
    /// 写回是「以内存快照**整份覆盖**盘上那份」。若启动时 `plugins.json` 读不出来
    /// （语法错 / 字段类型错），内存里是空的，此时 `upsert` / `remove` 一执行就把
    /// 用户整份插件配置抹成 `{"plugins": []}`——写回成功、界面全绿、无副本。
    /// 真实序列：手改配置时把一个字段写成字符串 → 整份解析失败 → 用户在设置页
    /// 加一个插件 → 原有插件全部消失。
    async fn persist_config(&self) -> anyhow::Result<()> {
        if self.read_failed.load(std::sync::atomic::Ordering::Acquire) {
            anyhow::bail!(
                "plugins.json 当前读不出来（语法或字段类型错误），为免抹掉已有配置，\
                 本次改动没有写回。先修好 {} 再重试。",
                self.config_path().display()
            );
        }
        let guard = self.plugins.read().await;
        let cfg = PluginConfigFile {
            plugins: guard.iter().map(|p| p.config.clone()).collect(),
        };
        let json = serde_json::to_string_pretty(&cfg)?;
        let path = self.data_dir.join("plugins.json");
        // 原子写：半截 JSON 会让下次 load 静默回退为空配置（全部插件消失）
        crate::platform::text::write_atomic(&path, &json)?;
        Ok(())
    }

    /// 配置文件路径（供日志/调试）。
    pub fn config_path(&self) -> PathBuf {
        self.data_dir.join("plugins.json")
    }
}
