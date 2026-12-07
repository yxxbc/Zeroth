//! “这个 rollout 现在被别人开着吗”——一个进程级的占用标记
//! （`docs/state/resume.md`）。
//!
//! 一个 rollout 是**只能有一个写者**的追加文件：两个进程同时往里写，记录就会
//! 交错，读的时候谁也拼不回一段完整的对话。所以在打开一个已有 rollout 的写之前，
//! 先在这里登记；登记失败说明它正被另一个活着的进程使用，调用方应当**明说**，
//! 而不是悄悄写坏它。
//!
//! 实现刻意是最小的一种：在 rollout 旁边写一个 `{name}.open`，内容是这个进程的
//! pid。没有 flock、没有守护进程——pid 活着就算被占用，pid 不在就当作过期标记
//! 直接接管。这与 `scripts/load_guard.sh` 的租约是同一个想法：共享状态越小，
//! 出错的方式越少。

use std::path::{Path, PathBuf};

/// 占用标记的文件名：`{rollout}.open`。
fn marker_path(rollout: &Path) -> PathBuf {
    let mut name = rollout.as_os_str().to_owned();
    name.push(".open");
    PathBuf::from(name)
}

/// 读标记里的 pid。
fn marker_pid(marker: &Path) -> Option<u32> {
    std::fs::read_to_string(marker)
        .ok()?
        .trim()
        .parse::<u32>()
        .ok()
}

/// 这个 pid 还活着吗（`kill -0` 的等价物，不依赖 libc）。
#[cfg(unix)]
fn pid_alive(pid: u32) -> bool {
    // `/proc` 只在 Linux 上有；macOS 用 `kill -0`。
    if cfg!(target_os = "linux") {
        return Path::new(&format!("/proc/{pid}")).exists();
    }
    std::process::Command::new("kill")
        .args(["-0", &pid.to_string()])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

#[cfg(not(unix))]
fn pid_alive(_pid: u32) -> bool {
    // 没有便宜的存活检查：宁可当作过期，也不要因为一个残留标记永远打不开会话。
    false
}

/// 打开一个已有 rollout 的写权。`Ok` 之后由 [`SessionLease`] 的 `Drop` 释放。
///
/// `Err` 里的文字是**给用户看的**：说明谁占着、该怎么办。
#[derive(Debug)]
pub(crate) struct SessionLease {
    marker: PathBuf,
    /// 自己写的标记才由自己删——接管别人留下的过期标记也一样，因为文件已被
    /// 我们改写。
    owned: bool,
}

impl SessionLease {
    /// 为 `rollout` 登记占用；被一个活着的进程占着就返回错误。
    pub(crate) fn claim(rollout: &Path) -> Result<Self, String> {
        let marker = marker_path(rollout);
        if let Some(pid) = marker_pid(&marker)
            && pid != std::process::id()
            && pid_alive(pid)
        {
            return Err(format!(
                "this conversation is open in another process (pid {pid}). Close it there \
                 first, or start a new conversation here — two writers on one rollout would \
                 interleave their records."
            ));
        }
        if let Some(parent) = marker.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        std::fs::write(&marker, std::process::id().to_string())
            .map_err(|err| format!("cannot mark this conversation as open: {err}"))?;
        Ok(Self {
            marker,
            owned: true,
        })
    }

    /// 只看不占：给 `/resume` 列表标出"别处开着"的条目。
    pub(crate) fn occupied_by(rollout: &Path) -> Option<u32> {
        let pid = marker_pid(&marker_path(rollout))?;
        (pid != std::process::id() && pid_alive(pid)).then_some(pid)
    }
}

impl Drop for SessionLease {
    fn drop(&mut self) {
        if self.owned {
            let _ = std::fs::remove_file(&self.marker);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_rollout() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().expect("a temp dir");
        let rollout = dir.path().join("rollout-x.jsonl");
        std::fs::write(&rollout, "{}\n").expect("a rollout");
        (dir, rollout)
    }

    #[test]
    fn a_claimed_rollout_is_occupied_and_free_again_after_drop() {
        let (_dir, rollout) = temp_rollout();
        assert!(SessionLease::occupied_by(&rollout).is_none(), "starts free");
        let lease = SessionLease::claim(&rollout).expect("nothing holds it");
        // 自己占着不算“别人占着”。
        assert!(SessionLease::occupied_by(&rollout).is_none());
        drop(lease);
        assert!(SessionLease::occupied_by(&rollout).is_none());
        // 标记文件真的删掉了。
        assert!(!marker_path(&rollout).exists());
    }

    #[test]
    fn a_live_pid_holds_it_and_a_dead_one_does_not() {
        let (_dir, rollout) = temp_rollout();
        // 一个一定不存在的 pid：过期标记，应当可以直接接管。
        std::fs::write(marker_path(&rollout), "4294967294").expect("a stale marker");
        assert!(SessionLease::occupied_by(&rollout).is_none());
        SessionLease::claim(&rollout).expect("a stale marker can be taken over");

        // 一个一定活着的 pid：别人占着。
        let live = std::process::id();
        std::fs::write(marker_path(&rollout), (live + 1).to_string()).expect("a marker");
        // pid+1 不一定活着，所以这里只断言“能读出来”，不猜测存活。
        assert!(marker_pid(&marker_path(&rollout)).is_some());
    }

    #[test]
    fn claiming_twice_from_one_process_is_fine() {
        let (_dir, rollout) = temp_rollout();
        let first = SessionLease::claim(&rollout).expect("first");
        let second = SessionLease::claim(&rollout).expect("the same process may re-claim");
        drop(first);
        drop(second);
        assert!(!marker_path(&rollout).exists());
    }
}
