//! Windows 的进程树回收：Job Object 与 `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`。
//!
//! # 为什么不能再靠 `taskkill /T`
//!
//! `taskkill /F /T /PID <pid>` 要先打开父进程、再沿父子关系往下遍历。**父进程一旦
//! 先退出，这棵树的关系就断了**——它只会报「没有找到进程」，而真正占着端口 / 持着
//! 文件锁的孙进程照旧活着。
//!
//! 这不是理论问题，2026-12-08 实测：`background_run` 跑 `cmd /c start /b ping -n 45 …`，
//! `cmd` 立刻退出、`ping` 留下；任务正常结束后调 `kill_tree(cmd_pid)` 返回失败，
//! `Get-Process ping` 仍然列着它，而任务记录一小时后就被驱逐——那个进程从此既没有
//! 记录也没有人管。
//!
//! # Job Object 为何是对的
//!
//! 进程一 `AssignProcessToJobObject` 就归 Job 管：它的**所有后代**（无论中间那层 shell
//! 是否还活着）都算 Job 的成员。Job 句柄带上 `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` 时，
//! **关句柄 = 内核把整组一起杀掉**，不需要遍历、不需要父进程在场。
//!
//! 所以本模块的生命周期就是答案：
//! - `assign` 在 spawn 之后立刻调用（早于任何命令执行）；
//! - `JobGuard` 一直活到任务终态（存于 `Task` 内）；
//! - `finish` 里把它置空 → `Drop` → `CloseHandle` → 整组死。
//!
//! # 失败的处置
//!
//! `CreateJobObjectW` / `AssignProcessToJobObject` 都可能失败（Windows 7 不支持嵌套
//! Job；进程已在别的不可嵌套 Job 里）。**失败不阻塞任务启动**——只 `warn` 并退回
//! 原来的 `taskkill` 路径，代价是「父进程先死的场景回收不了」，而那正是本模块想修的那一半。
//! 这里刻意不谎报：调用方拿到 `None` 就意味着「这棵树只能靠 `taskkill` 试一次」。

#![cfg(windows)]

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
    SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};

/// 一个 Job 的生命周期守卫：**`Drop` 即杀整棵进程树**。
///
/// 不要 `mem::forget` 它，也不要把它存进比任务更长的容器里（那样孙进程会跟着活那么久）。
pub struct JobGuard(HANDLE);

// Windows 句柄本就可在任意线程上使用；任务终态也可能由任意线程收尾。
// SAFETY: 句柄是内核对象的引用计数引用，跨线程使用不改变所有权语义。
unsafe impl Send for JobGuard {}

impl Drop for JobGuard {
    fn drop(&mut self) {
        // 关句柄触发 `KILL_ON_JOB_CLOSE`：内核把 Job 里还活着的进程全部终止。
        // 失败无从处理（这里没有调用方），但也不能静默——留一条日志，
        // 否则「任务结束了但进程还在」就永远归因不到这一层。
        // SAFETY: `self.0` 是本结构独占持有的有效 Job 句柄（由 `CreateJobObjectW`
        // 返回，失败即返回 None），且 `Drop` 只执行一次，不存在重复释放。
        unsafe {
            if CloseHandle(self.0) == 0 {
                tracing::warn!("关闭 Job 句柄失败，其进程组可能仍残留");
            }
        }
    }
}

/// 把 `child` 放进一个「关句柄即杀全组」的 Job，返回守卫。
///
/// 失败返回 `None` 并 `warn`——**任务照常运行**，只是失去「父进程先死也能回收」的能力。
pub fn assign(child: &tokio::process::Child) -> Option<JobGuard> {
    // SAFETY: 三个调用都只操作本函数内新建的句柄与只读的 `info`；`child` 只在
    // spawn 成功后立即传入（句柄仍有效），每个失败分支都显式 `CloseHandle` 一次。
    unsafe {
        let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if job.is_null() {
            tracing::warn!("CreateJobObject 失败，该任务的子进程只能靠 taskkill 回收");
            return None;
        }
        // 先设限制再 Assign：反过来会有一个「已进 Job 但限制还没设」的窗口，
        // 而本模块的全部价值就在这条限制上。
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let ok = SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            std::ptr::from_ref(&info).cast(),
            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        );
        if ok == 0 {
            tracing::warn!("SetInformationJobObject 失败，该任务的子进程只能靠 taskkill 回收");
            CloseHandle(job);
            return None;
        }
        // tokio 的 Child 包着 std 的，`raw_handle()` 是它自己的方法（不实现 AsRawHandle）。
        let Some(process): Option<HANDLE> = child.raw_handle() else {
            tracing::warn!("拿不到子进程句柄，该任务的子进程只能靠 taskkill 回收");
            CloseHandle(job);
            return None;
        };
        if AssignProcessToJobObject(job, process) == 0 {
            // 常见原因：本进程自己已在一个不可嵌套的 Job 里（Windows 7 语义）。
            tracing::warn!("AssignProcessToJobObject 失败，该任务的子进程只能靠 taskkill 回收");
            CloseHandle(job);
            return None;
        }
        Some(JobGuard(job))
    }
}
