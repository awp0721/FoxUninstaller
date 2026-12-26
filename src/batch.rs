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
    pub reports: Vec<AppResult>,
    excluded: Vec<AppResult>,
    total: usize,
    stopped: bool,
    waiting_for_children: bool,
}

pub enum Outcome {
    Removed,
    Unverified(&'static str),
    Failed(String),
    Skipped(&'static str),
}

pub struct AppResult {
    pub name: String,
    pub version: String,
    pub scope: &'static str,
    pub outcome: Outcome,
}
impl AppResult {
    fn new(entry: &Entry, outcome: Outcome) -> Self {
        Self {
            name: entry.name.clone(),
            version: entry.version.clone(),
            scope: entry.scope(),
            outcome,
        }
    }
}

pub fn check_exit(entry: &Entry, result: Result<u32, &'static str>, msi: bool) -> Outcome {
    let code = match result {
        Ok(code) => code,
        Err(reason) => return Outcome::Unverified(reason),
    };
    let timer = Instant::now();
    let mut gone = code == 0 && registry::absent(&entry.source);
    // A service outside the job may still be updating the registration.
    while !gone && code == 0 && timer.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(250));
        gone = registry::absent(&entry.source);
    }
    Outcome::from_exit(code, msi, gone)
}

impl Outcome {
    fn from_exit(code: u32, msi: bool, gone: bool) -> Self {
        match (code, msi, gone) {
            (1602, true, _) => Self::Failed("用户取消了 Windows Installer 操作。".into()),
            (3010 | 1641, true, _) => {
                Self::Failed("Windows Installer 要求重启，已停止队列。".into())
            }
            (0, _, true) => Self::Removed,
            (0, _, false) => Self::Unverified("仍有卸载登记或无法复核。"),
            (c, _, _) => Self::Failed(format!("卸载器返回 {c}，已停止队列。请核实结果。")),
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
        self.total > 1 || self.reports.len() > 1
    }
    pub fn exclude(&mut self, entry: &Entry, why: &'static str) {
        self.excluded
            .push(AppResult::new(entry, Outcome::Skipped(why)));
    }
    pub fn wait_for_children(&mut self) {
        self.waiting_for_children = true;
    }
    pub fn progress(&self) -> String {
        if self.stopped {
            return "队列已停止，等待当前卸载任务结束…".into();
        }
        let phase = if self.waiting_for_children {
            "等待子进程退出"
        } else {
            "正在卸载"
        };
        match self.current.as_ref() {
            Some(e) => format!(
                "{phase}  {}/{}   ·   {}",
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
        self.waiting_for_children = false;
        self.current = self.waiting.pop_front();
        self.current.clone()
    }
    pub fn complete(&mut self, result: Outcome) {
        if let Some(entry) = self.current.take() {
            let report = AppResult::new(&entry, result);
            match report.outcome {
                Outcome::Removed => self.removed.push(entry),
                Outcome::Unverified(_) => {
                    self.stop();
                    self.deferred.push(entry);
                }
                _ => self.stop(),
            }
            self.reports.push(report);
        }
    }
    pub fn finalize(&mut self) {
        for entry in self.waiting.drain(..) {
            self.reports.push(AppResult::new(
                &entry,
                Outcome::Skipped("队列已停止，未执行。"),
            ));
        }
        self.reports.append(&mut self.excluded);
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
        q.wait_for_children();
        assert!(q.progress().contains("等待子进程退出"));
        assert!(q.begin_next().is_none());
        q.complete(Outcome::from_exit(0, false, true));
        assert_eq!(q.begin_next().unwrap().name, "乙");
        assert!(q.progress().contains("正在卸载"));
        q.stop();
        q.wait_for_children();
        assert!(q.progress().contains("队列已停止"));
        q.complete(Outcome::from_exit(0, true, true));
        assert!(q.begin_next().is_none());
        q.finalize();
        assert_eq!((q.removed.len(), q.reports.len()), (2, 3));
        assert!(matches!(q.reports[2].outcome, Outcome::Skipped(_)));
    }
    #[test]
    fn unverified_and_failed_exits_stop_the_queue() {
        for (code, gone) in [
            (0, false),
            (1602, false),
            (3010, true),
            (1641, true),
            (1, true),
        ] {
            let mut q = queue();
            q.begin_next();
            q.complete(Outcome::from_exit(code, true, gone));
            assert!(q.removed.is_empty() && q.begin_next().is_none());
            assert_eq!(!q.deferred.is_empty(), code == 0);
        }
    }
    #[test]
    fn tracking_failure_requires_manual_review() {
        let mut q = queue();
        let first = q.begin_next().unwrap();
        q.complete(check_exit(&first, Err("无法确认卸载进程组的状态。"), false));
        assert!(q.begin_next().is_none() && q.removed.is_empty());
        assert_eq!(q.deferred, [first]);
        assert!(matches!(q.reports[0].outcome, Outcome::Unverified(_)));
    }
}
