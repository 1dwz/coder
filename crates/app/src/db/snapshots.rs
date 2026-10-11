//! `file_snapshots` 表的数据访问（`impl Db` 的又一块）。
//!
//! 与 [`crate::snapshots`] 的分工：本文件只管**登记**（哪条任务动过哪个文件、镜像在哪），
//! 真正的字节复制/回滚在 `snapshots.rs`。分开是因为「写库」与「碰用户磁盘」是两类风险，
//! 前者失败可以让后者的成果作废，反过来不行。

use super::*;

/// 一条文件快照记录（`GET /api/runs/:id/changes` 的返回单元）。
#[derive(Debug, Clone, Serialize)]
pub struct FileSnapshot {
    pub id: i64,
    pub run_id: String,
    pub session_id: String,
    /// 被改动文件的**绝对路径**（与工具实际写入的那条路径同源，见 `snapshots::target_paths`）。
    pub path: String,
    /// `overwrite` / `create` / `skipped_large` / `failed`，取值含义见 [`create_schema`] 的建表注释。
    pub kind: String,
    /// 镜像文件路径；`create` 与不可镜像的两种取值为 None。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backup: Option<String>,
    /// 原文件字节数（None = 当时就没读到）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bytes: Option<i64>,
    pub created_at: String,
}

impl Db {
    /// 登记一条快照。**同任务同路径只保留最初那份**：
    /// `UNIQUE(run_id, path) ON CONFLICT IGNORE` 让重复登记变成 no-op，
    /// 于是撤销回到的是「任务开始前」而不是「上一轮之间」。
    ///
    /// 返回 `false` = 已有该路径的记录（未写入），`true` = 新增了。
    pub fn record_file_snapshot(
        &self,
        run_id: &str,
        session_id: &str,
        path: &str,
        kind: &str,
        backup: Option<&str>,
        bytes: Option<i64>,
    ) -> anyhow::Result<bool> {
        let ts = crate::clock::now_rfc3339();
        let inserted = self.lock()?.execute(
            "INSERT OR IGNORE INTO file_snapshots(run_id, session_id, path, kind, backup, bytes, created_at)
             VALUES(?1,?2,?3,?4,?5,?6,?7)",
            rusqlite::params![run_id, session_id, path, kind, backup, bytes, ts],
        )?;
        Ok(inserted > 0)
    }

    /// 该任务是否已登记过这个路径。**先问再复制**：同一任务反复改同一个文件时，
    /// 不先查就会白白复制一份再丢弃（镜像可能几十 MB）。
    pub fn has_file_snapshot(&self, run_id: &str, path: &str) -> anyhow::Result<bool> {
        let conn = self.lock()?;
        Ok(conn
            .query_row(
                "SELECT 1 FROM file_snapshots WHERE run_id=?1 AND path=?2 LIMIT 1",
                rusqlite::params![run_id, path],
                |_| Ok(()),
            )
            .is_ok())
    }

    /// 某条任务的全部快照，按登记顺序返回（回滚要**逆序**应用，见 `snapshots::undo`）。
    pub fn list_file_snapshots(&self, run_id: &str) -> anyhow::Result<Vec<FileSnapshot>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT id, run_id, session_id, path, kind, backup, bytes, created_at
               FROM file_snapshots WHERE run_id=?1 ORDER BY id ASC",
        )?;
        let rows = stmt
            .query_map([run_id], row_to_snapshot)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// 全局快照总字节数（镜像文件之和，`NULL` 按 0 计）。
    ///
    /// 保留策略据此判断是否超预算；只统计**登记过镜像路径**的行，
    /// `create`/`skipped_large` 本来就不占空间。
    pub fn snapshot_total_bytes(&self) -> anyhow::Result<i64> {
        let conn = self.lock()?;
        Ok(conn.query_row(
            "SELECT COALESCE(SUM(bytes), 0) FROM file_snapshots WHERE backup IS NOT NULL",
            [],
            |r| r.get::<_, i64>(0),
        )?)
    }

    /// 最旧的一批快照（按 `id` 升序，限量 `max`），供超预算时逐条淘汰。
    pub fn oldest_snapshots(&self, max: i64) -> anyhow::Result<Vec<FileSnapshot>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT id, run_id, session_id, path, kind, backup, bytes, created_at
               FROM file_snapshots WHERE backup IS NOT NULL ORDER BY id ASC LIMIT ?1",
        )?;
        let rows = stmt
            .query_map([max], row_to_snapshot)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// 删除一条快照登记（镜像文件由调用方负责删——文件系统操作不在这层的职责里）。
    pub fn delete_file_snapshot(&self, id: i64) -> anyhow::Result<()> {
        self.lock()?
            .execute("DELETE FROM file_snapshots WHERE id=?1", [id])?;
        Ok(())
    }

    /// 该会话里**最近一次留下文件快照、且已经结束**的 run id（撤销入口跨刷新恢复用）。
    ///
    /// 为什么要排除 pending/running：撤销端点对运行中的任务一律 409，若这里把它选出来，
    /// 界面就会先给一个点了必然失败的按钮。「按最后一条登记的顺序」而不是 `runs.created_at`，
    /// 是因为排队任务可能先创建后落笔——用户要撤销的永远是**最后一次动手**的那个任务。
    pub fn latest_snapshot_run_in_session(
        &self,
        session_id: &str,
    ) -> anyhow::Result<Option<String>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT fs.run_id FROM file_snapshots fs
               JOIN runs r ON r.id = fs.run_id
              WHERE fs.session_id = ?1
                AND r.status NOT IN ('pending','running')
              GROUP BY fs.run_id
              ORDER BY MAX(fs.id) DESC
              LIMIT 1",
        )?;
        let mut rows = stmt.query_map([session_id], |r| r.get::<_, String>(0))?;
        Ok(rows.next().transpose()?)
    }

    /// 当前**有登记**的全部 run id，供磁盘侧对账（`snapshots::prune_orphan_dirs`）。
    ///
    /// 一次 `SELECT DISTINCT` 换掉「逐目录查库」，维护轮里目录可能上百个。
    pub fn snapshot_run_ids(&self) -> anyhow::Result<Vec<String>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare("SELECT DISTINCT run_id FROM file_snapshots")?;
        let rows = stmt
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// 快照的整体读数（`{count, bytes}`），供健康端点暴露。
    ///
    /// 必须有：预算淘汰是静默的，光看数据目录大小说不清「还剩多少可撤销」以及
    /// 「是不是已经被预算清空了」。与 `messages.images_bytes` 同一教训——不可观测的
    /// 目录增长等于没有增长管理。
    pub fn snapshot_stats(&self) -> anyhow::Result<(i64, i64)> {
        let conn = self.lock()?;
        Ok(conn.query_row(
            "SELECT COUNT(*), COALESCE(SUM(bytes), 0)
               FROM file_snapshots WHERE backup IS NOT NULL",
            [],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)),
        )?)
    }

    /// 批量统计这些任务的改动登记：`run_id -> (登记文件数, 是否有可撤销项)`。
    ///
    /// 存在的理由是**不给 N+1**：任务列表一次要贴 100 条 run 的角标，逐条查就是
    /// 100 次取库锁 + 100 条 SQL。没有登记的任务**不出现在 map 里**（而不是回 0），
    /// 让调用方能区分「没动过手」与「还没查」。
    ///
    /// 可撤销判据用 [`crate::snapshots::is_recoverable`]，与 `GET /runs/:id/changes`
    /// 同一份规则；两个 `kind` 字面量走绑定参数，SQL 里不写字面量，避免规则漂移。
    pub fn file_change_counts(
        &self,
        run_ids: &[String],
    ) -> anyhow::Result<std::collections::HashMap<String, (i64, bool)>> {
        let mut out = std::collections::HashMap::new();
        if run_ids.is_empty() {
            return Ok(out);
        }
        let conn = self.lock()?;
        // ?1/?2 给两个 kind（SELECT 列表里先出现），?3.. 给 run_id 列表。
        let ph: Vec<String> = (0..run_ids.len()).map(|i| format!("?{}", i + 3)).collect();
        let sql = format!(
            "SELECT run_id, COUNT(*),
                    SUM(CASE WHEN kind = ?1 OR kind = ?2 THEN 1 ELSE 0 END)
               FROM file_snapshots
              WHERE run_id IN ({})
              GROUP BY run_id",
            ph.join(",")
        );
        let mut params: Vec<&dyn rusqlite::ToSql> = vec![
            &crate::snapshots::KIND_OVERWRITE,
            &crate::snapshots::KIND_CREATE,
        ];
        for id in run_ids {
            params.push(id);
        }
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(params.as_slice(), |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)? > 0,
            ))
        })?;
        for row in rows {
            let (id, total, undoable) = row?;
            out.insert(id, (total, undoable));
        }
        Ok(out)
    }
}

/// 会话删除时的级联：在**事务内**删掉这些会话的快照登记，并交出镜像路径。
///
/// 为什么拆成「事务内删登记 / 提交后删文件」两步：登记必须与其余会话数据同生同死
/// （回滚时不能出现「行没了、镜像还在」或反之）；而文件系统操作不该把长事务撑在库锁里
/// ——删除几百个镜像可能很慢，期间所有读写都会被阻塞。
///
/// 交出的路径由 [`crate::snapshots::remove_mirrors`] 在提交后清理。
pub(super) fn take_snapshot_backups_in_tx(
    conn: &Connection,
    session_ids: &[String],
) -> anyhow::Result<Vec<String>> {
    if session_ids.is_empty() {
        return Ok(Vec::new());
    }
    let placeholders = session_ids
        .iter()
        .map(|_| "?")
        .collect::<Vec<_>>()
        .join(",");
    let mut backups: Vec<String> = Vec::new();
    {
        let mut stmt = conn.prepare(&format!(
            "SELECT backup FROM file_snapshots WHERE session_id IN ({placeholders})"
        ))?;
        let rows = stmt.query_map(rusqlite::params_from_iter(session_ids.iter()), |r| {
            r.get::<_, Option<String>>(0)
        })?;
        for row in rows {
            if let Some(p) = row? {
                backups.push(p);
            }
        }
    }
    conn.execute(
        &format!("DELETE FROM file_snapshots WHERE session_id IN ({placeholders})"),
        rusqlite::params_from_iter(session_ids.iter()),
    )?;
    Ok(backups)
}

fn row_to_snapshot(r: &rusqlite::Row<'_>) -> rusqlite::Result<FileSnapshot> {
    Ok(FileSnapshot {
        id: r.get(0)?,
        run_id: r.get(1)?,
        session_id: r.get(2)?,
        path: r.get(3)?,
        kind: r.get(4)?,
        backup: r.get(5)?,
        bytes: r.get(6)?,
        created_at: r.get(7)?,
    })
}
