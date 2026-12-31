//! Confirmation, measurement and execution are separate phases. The detailed
//! comparison belongs to this window, never to the persistent recovery vault.
use super::*;
use cleanup::analysis::{Baseline, Report};
use std::{fmt::Write, sync::atomic::AtomicBool};

#[derive(Default)]
pub(super) struct Session {
    pending: RefCell<Option<Arc<AtomicBool>>>,
    active: RefCell<Option<Arc<Baseline>>>,
    previous: RefCell<Option<Arc<Baseline>>>,
    report: RefCell<Option<Arc<Report>>>,
}

impl Session {
    pub(super) fn preparing(&self) -> bool {
        self.pending
            .borrow()
            .as_ref()
            .is_some_and(|v| !v.load(Ordering::Relaxed))
    }
    pub(super) fn recorded(&self, entry: &Entry) -> bool {
        self.active
            .borrow()
            .as_ref()
            .is_some_and(|b| b.recorded(entry))
    }
    pub(super) fn cancel(&self) -> bool {
        if let Some(flag) = self.pending.borrow().as_ref() {
            flag.store(true, Ordering::Relaxed);
            true
        } else {
            false
        }
    }
    pub(super) fn finish(&self, replace: bool) {
        let baseline = self.active.take();
        if replace {
            self.previous.replace(baseline);
            self.report.take();
        }
    }
    pub(super) fn baseline(&self, mode: cleanup::Mode) -> Option<Arc<Baseline>> {
        if mode == cleanup::Mode::After {
            self.previous.borrow().clone()
        } else {
            None
        }
    }
    pub(super) fn remember(&self, report: Arc<Report>) {
        self.report.replace(Some(report));
    }
    pub(super) fn last(&self) -> Option<Arc<Report>> {
        self.report.borrow().clone()
    }
}

impl Ui {
    pub(super) fn prepare_uninstall(&self, queue: batch::Queue, chosen: Vec<Entry>) {
        if !self.idle() || chosen.is_empty() {
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        self.analysis.pending.replace(Some(cancel.clone()));
        self.queue.replace(queue);
        let catalog = self.catalog_snapshot();
        let tx = self.tx.clone();
        let hwnd = self.hwnd as isize;
        self.work(
            "智能卸载分析　正在记录卸载前的目录、登记和系统引用，可取消准备…",
            false,
            move || {
                let before = cleanup::analysis::capture(&chosen, &catalog, &cancel, || {
                    actions::notify(&tx, hwnd, Event::MeasuringBefore);
                });
                Event::Prepared(before.map(Arc::new))
            },
        );
        if !self.running.get() {
            self.analysis.pending.take();
            self.queue.take();
        }
    }

    pub(super) fn begin_prepared(&self, baseline: Option<Arc<Baseline>>) {
        let Some(flag) = self.analysis.pending.take() else {
            return;
        };
        if flag.load(Ordering::Relaxed) || baseline.is_none() {
            self.queue.take();
            self.worker_done();
            self.note("准备已取消，未启动任何卸载器。".into());
            return;
        }
        self.analysis.active.replace(baseline);
        // next_uninstall still checks the complete registration immediately
        // before each launch, including every later item in a batch.
        self.next_uninstall();
    }

    pub(super) fn show_analysis(&self, report: &Report, review: bool) -> bool {
        let button = if report.selectable > 0 {
            "核对残留"
        } else {
            "查看只读清单"
        };
        let hint = if review {
            "先看变化，再逐项核对归属。此页只读，关闭将保留全部剩余项目。"
        } else {
            "这是扫描结束时的只读记录。实际状态可能已变化，重新扫描后才能处理。"
        };
        self.analysis_review(hint, rows(report), review.then_some(button))
    }
}

pub(super) fn rows(report: &Report) -> Vec<review::Row> {
    use comparison::field;
    let counts = &report.counts;
    let mut overview = format!("扫描区间　{}\n\n", report.time);
    if let [app] = report.subjects.as_slice() {
        let _ = writeln!(
            overview,
            "{}　·　{}\n{}\n{}\n",
            field(&app.name),
            field(&app.version),
            app.registration,
            app.usage.brief
        );
    }
    if report.batch {
        overview.push_str(
            "按整批开始前和结束后的状态比较。只统计能复核的登记，无法把变化归因到某个卸载器。\n\n",
        );
    }
    let _ = writeln!(
        overview,
        "位置变化\n{}\n\n当前处理范围\n可选 {} 项　保留清单 {} 项　自动保护 {} 组\n只读线索 {} 组　重叠路径 {} 处",
        counts.summary(),
        report.selectable,
        report.kept,
        report.protected,
        report.readonly,
        report.shared
    );
    if !report.warning.is_empty() {
        let _ = writeln!(overview, "\n核实限制\n{}", report.warning);
    }
    overview.push_str("\n位置变化按引用地址统计，一个只读组可含多处引用。未再检出不代表已删除，仅后检出也不证明是卸载器新增。");
    if report.subjects.len() == 1 {
        overview.push_str("\n\n选择左侧软件名，查看安装目录和空间变化。");
    }
    let mut rows = vec![review::Row::receipt(
        "卸载前后对比".into(),
        format!(
            "总览\n{} 款软件　·　{} 项可选\n{overview}",
            report.subjects.len(),
            report.selectable
        ),
        false,
        vec![
            ("确认缺失", counts.missing),
            ("仍检出", counts.present),
            ("有变化", counts.changed),
            ("仅后检出", counts.only_after),
        ],
    )];
    let mut limit = 2048usize;
    for app in &report.subjects {
        let name = field(&app.name);
        let version = field(&app.version);
        let detail = format!(
            "{name}　·　{version}\n{}　·　{}\n\n{}\n\n{}\n\n位置变化\n{}\n\n{}",
            field(&app.publisher),
            app.scope,
            app.registration,
            app.usage.detail,
            app.counts.summary(),
            if app.items.is_empty() {
                "没有可逐项对比的位置。"
            } else {
                "下方清单按位置对照，仅展示证据，不会勾选或隔离任何内容。"
            }
        );
        rows.push(review::Row::change(
            name.clone(),
            format!(
                "软件\n{}　·　{} 处位置\n{detail}",
                app.scope,
                app.items.len()
            ),
            false,
        ));
        for item in app.items.iter().take(limit) {
            let address = field(&item.address);
            let namepart = address.rsplit('\\').next().unwrap_or(&address);
            let title = if namepart.is_empty() {
                item.kind.to_owned()
            } else {
                format!("{} · {namepart}", item.kind)
            };
            let evidence = if !item.had_after {
                "卸载前的核实记录"
            } else {
                "本次核实记录"
            };
            let mut detail = format!(
                "{}\n{name}\n{name}　·　{version}　·　{}\n\n{address}\n\n卸载前　{}\n卸载后　{}\n{}\n\n{evidence}\n{}",
                item.change.label(),
                app.scope,
                item.old,
                item.new,
                item.note,
                item.evidence
            );
            if let Some(previous) = &item.earlier_evidence {
                let _ = write!(detail, "\n\n卸载前的核实记录\n{previous}");
            }
            rows.push(review::Row::change(title, detail, false));
        }
        let omitted = app.items.len().saturating_sub(limit);
        if omitted > 0 {
            rows.push(review::Row::change("明细已限量".into(),format!("提示\n{name}\n还有 {omitted} 处引用已计入汇总。展示上限不改变残留清单或隔离权限。"),false));
        }
        limit = limit.saturating_sub(app.items.len());
    }
    rows
}
