//! Serial uninstall queue. An exit code alone is never considered proof of removal.
use crate::{catalog::Entry, registry};
use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

#[derive(Default)]
pub struct Queue {
    waiting: VecDeque<Entry>,
    current: Option<Entry>,
    pub removed: Vec<Entry>,
    pub deferred: Vec<Entry>,
    pub reports: Vec<(String, String)>,
    total: usize,
    stopped: bool,
}

pub struct Outcome {
    pub absent: bool,
    deferred: bool,
    pub stop: bool,
    pub reason: String,
}

pub fn check_exit(entry: &Entry, code: Option<u32>, msi: bool) -> Outcome {
    let timer = Instant::now();
    let mut gone = registry::absent(&entry.source);
    // Some bootstrap processes hand work to another process. Give the registration a chance
    // to disappear, but never start another uninstaller based solely on a timeout.
    while !gone && code == Some(0) && timer.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(250));
        gone = registry::absent(&entry.source);
    }
    Outcome::new(code, msi, gone)
}

impl Outcome {
    pub fn new(code: Option<u32>, msi: bool, gone: bool) -> Self {
        let (stop, reason) = match (code, msi, gone) {
            (None, _, _) => (true, "无法跟踪卸载进程，已停止队列。".to_owned()),
            (Some(1602), true, _) => (true, "用户取消了 Windows Installer 操作。".to_owned()),
            (Some(3010 | 1641), true, _) => {
                (true, "Windows Installer 要求重启，已停止队列。".to_owned())
            }
            (Some(0), _, true) => (false, "卸载登记已移除。".to_owned()),
            (Some(0), _, false) => (
                true,
                "仍有卸载登记或无法复核。请等卸载器结束，按 F5 刷新后从菜单重新扫描。".to_owned(),
            ),
            (Some(c), _, _) => (true, format!("卸载器返回 {c}，已停止队列。请核实结果。")),
        };
        Self {
            absent: gone && code == Some(0),
            deferred: code.is_none() || (!gone && code == Some(0)),
            stop,
            reason,
        }
    }
}

impl Queue {
    pub fn new(entries: Vec<Entry>) -> Self {
        Self {
            total: entries.len(),
            waiting: entries.into(),
            ..Default::default()
        }
    }
    pub fn multiple(&self) -> bool {
        self.total > 1
    }
    pub fn progress(&self) -> String {
        if self.stopped {
            return "队列已停止，等待当前卸载器退出…".into();
        }
        match self.current.as_ref() {
            Some(e) => format!(
                "正在卸载  {}/{}   ·   {}",
                self.total - self.waiting.len(),
                self.total,
                e.name
            ),
            None => String::new(),
        }
    }
    pub fn can_stop(&self) -> bool {
        !self.waiting.is_empty() && !self.stopped
    }
    pub fn stop(&mut self) {
        self.stopped = true;
    }
    pub fn begin_next(&mut self) -> Option<Entry> {
        if self.stopped || self.current.is_some() {
            return None;
        }
        self.current = self.waiting.pop_front();
        self.current.clone()
    }
    pub fn complete(&mut self, result: Outcome) {
        if let Some(entry) = self.current.take() {
            self.reports.push((entry.name.clone(), result.reason));
            if result.absent {
                self.removed.push(entry);
            } else if result.deferred {
                self.deferred.push(entry);
            }
            if result.stop {
                self.stop();
            }
        }
    }
    pub fn fail(&mut self, reason: String) {
        self.complete(Outcome {
            absent: false,
            deferred: false,
            stop: true,
            reason,
        });
    }
    pub fn finalize(&mut self) {
        for entry in self.waiting.drain(..) {
            self.reports.push((entry.name, "未执行。".to_owned()));
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::fixture;
    fn queue() -> Queue {
        Queue::new(
            ["甲", "乙", "丙"]
                .into_iter()
                .map(|n| fixture(n, "", "", None, true))
                .collect(),
        )
    }
    #[test]
    fn serial_and_cancel_preserves_current() {
        let mut q = queue();
        assert_eq!(q.begin_next().unwrap().name, "甲");
        assert!(q.begin_next().is_none());
        q.complete(Outcome::new(Some(0), false, true));
        assert_eq!(q.begin_next().unwrap().name, "乙");
        q.stop();
        q.complete(Outcome::new(Some(0), true, true));
        assert!(q.begin_next().is_none());
        q.finalize();
        assert_eq!((q.removed.len(), q.reports.len()), (2, 3));
        assert_eq!(q.reports[2].1, "未执行。");
    }
    #[test]
    fn unverified_and_failed_exits_stop_the_queue() {
        for (code, gone) in [
            (None, true),
            (Some(0), false),
            (Some(1602), false),
            (Some(3010), true),
            (Some(1), true),
        ] {
            let mut q = queue();
            q.begin_next();
            q.complete(Outcome::new(code, true, gone));
            assert!(q.removed.is_empty() && q.begin_next().is_none());
            assert_eq!(!q.deferred.is_empty(), code.is_none() || code == Some(0));
        }
    }
}
