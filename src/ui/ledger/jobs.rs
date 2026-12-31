//! The worker never stores HWNDs. The window drains results on a short timer
//! while active, coalescing a burst of rows into a single list update.
use super::*;
use std::time::{Duration, Instant};

pub(super) const POLL: usize = 1;
const MAX_RUNTIME: Duration = Duration::from_secs(120);

#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub(super) enum Phase {
    #[default]
    Waiting,
    Discovering(usize),
    Measuring {
        index: usize,
        visited: usize,
    },
    Done,
    Stopped,
    TimedOut,
    Failed,
}

impl Phase {
    pub fn running(self) -> bool {
        matches!(self, Self::Discovering(_) | Self::Measuring { .. })
    }
}

enum Reply {
    History(Result<History, String>),
    Step(space::Progress),
    Finished(bool, String),
}

pub(super) struct Worker {
    version: Arc<AtomicU64>,
    tx: Sender<u64>,
    rx: Receiver<(u64, Reply)>,
}

impl Worker {
    fn new(all: Arc<Vec<Entry>>, indices: Vec<usize>) -> std::io::Result<Self> {
        let (tx, requests) = mpsc::channel();
        let (out, rx) = mpsc::channel();
        let version = Arc::new(AtomicU64::new(0));
        let current = version.clone();
        std::thread::Builder::new()
            .name("space-report".into())
            .spawn(move || {
                for id in requests {
                    let obsolete = || current.load(Ordering::Relaxed) != id;
                    if obsolete() {
                        continue;
                    }
                    let started = Instant::now();
                    let _ = out.send((id, Reply::History(History::load(local::KEY))));
                    let cancelled = || obsolete() || started.elapsed() >= MAX_RUNTIME;
                    let done = space::scan(&all, &indices, &cancelled, |step| {
                        let _ = out.send((id, Reply::Step(step)));
                    });
                    if !obsolete() {
                        let _ = out.send((id, Reply::Finished(done, local::timestamp())));
                    }
                }
            })?;
        Ok(Self { version, tx, rx })
    }
    fn cancel(&self) {
        self.version.fetch_add(1, Ordering::Relaxed);
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.cancel();
    }
}

impl Window {
    pub(super) fn start(&self) {
        if self.phase.get().running() || self.indices.is_empty() {
            return;
        }
        self.manual.set(false);
        // Keep the user's view during an F5 scan. The worker re-reads the
        // baseline before any new measurements can reach the list.
        {
            let mut m = self.model.borrow_mut();
            *m = Model {
                filter: m.filter,
                history: std::mem::take(&mut m.history),
                period: std::mem::take(&mut m.period),
                time: local::timestamp(),
                tab: m.tab,
                ..Default::default()
            };
        }
        let ready = {
            let mut worker = self.worker.borrow_mut();
            if worker.is_none() {
                *worker = Worker::new(self.all.clone(), self.indices.clone()).ok();
            }
            worker.as_ref().is_some_and(|w| {
                let id = w.version.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
                w.tx.send(id).is_ok()
            })
        };
        if ready && unsafe { SetTimer(self.hwnd, POLL, 100, None) } != 0 {
            self.phase.set(Phase::Discovering(0));
        } else {
            self.worker.take();
            self.phase.set(Phase::Failed);
        }
        self.rebuild(false);
    }

    pub(super) fn stop(&self) {
        if !self.phase.get().running() {
            return;
        }
        if let Some(worker) = self.worker.borrow().as_ref() {
            worker.cancel();
        }
        unsafe { KillTimer(self.hwnd, POLL) };
        self.phase.set(Phase::Stopped);
        self.rebuild(true);
    }

    pub(super) fn poll(&self) {
        if !self.phase.get().running() {
            return;
        }
        // This includes the action buttons: a late result must not change
        // the target between mouse-down and mouse-up. GetCapture is scoped
        // to this UI thread.
        if !unsafe { GetCapture() }.is_null() {
            return;
        }
        let mut changed = false;
        let before = self.phase.get();
        {
            let worker = self.worker.borrow();
            let Some(worker) = worker.as_ref() else {
                return;
            };
            let mut m = self.model.borrow_mut();
            loop {
                let (id, reply) = match worker.rx.try_recv() {
                    Ok(pair) => pair,
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        self.phase.set(Phase::Failed);
                        break;
                    }
                };
                if worker.version.load(Ordering::Relaxed) != id {
                    continue;
                }
                match reply {
                    Reply::History(result) => {
                        m.load(result);
                        changed = true;
                    }
                    Reply::Step(space::Progress::Discovering(n)) => {
                        self.phase.set(Phase::Discovering(n))
                    }
                    Reply::Step(space::Progress::Measuring { index, visited }) => {
                        self.phase.set(Phase::Measuring { index, visited })
                    }
                    Reply::Step(space::Progress::Ready(row)) => {
                        m.rows.push(row);
                        changed = true;
                    }
                    Reply::Finished(done, time) => {
                        self.phase
                            .set(if done { Phase::Done } else { Phase::TimedOut });
                        m.time = time;
                        break;
                    }
                }
            }
        }
        if !self.phase.get().running() {
            unsafe { KillTimer(self.hwnd, POLL) };
            changed = true;
        }
        if changed {
            self.rebuild(self.manual.get());
        } else if before != self.phase.get() {
            invalidate(self.hwnd);
        }
    }
}

impl Model {
    pub(super) fn load(&mut self, value: Result<History, String>) {
        self.history = History::default();
        self.basis = None;
        self.load_error = None;
        match value {
            Ok(history) => self.history = history,
            Err(error) => self.load_error = Some(error),
        }
    }
}
