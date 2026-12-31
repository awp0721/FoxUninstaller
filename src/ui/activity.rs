//! A receipt and the recovery center are two views of one read-only snapshot.
//! Navigation carries indices only. Restore/purge always use the original
//! verified Record objects and the existing confirmation and recheck path.
use super::*;
use receipts::{Receipt, State, Store};
use std::{fmt::Write, io};

pub(super) enum Message {
    Open {
        book: Book,
        page: Page,
        refresh: bool,
    },
    Changed(&'static str),
    Finished {
        result: io::Result<cleanup::Report>,
        purge: bool,
        warning: Option<String>,
    },
    Cleared(io::Result<()>),
}

pub(super) enum Page {
    Receipts(usize),
    Recovery(Subset),
}

#[derive(Clone, Copy)]
pub(super) enum Subset {
    All,
    Receipt(usize),
    Folder(usize),
}

pub(super) struct Book {
    history: Vec<Receipt>,
    records: Vec<cleanup::Record>,
    links: Vec<Option<usize>>,
    skipped: usize,
    warnings: Vec<String>,
}

impl Book {
    fn load(store: &Store, new: Option<Receipt>, recovery: bool) -> Self {
        let mut warnings = Vec::new();
        let history = if let Some(receipt) = new {
            store.append(&receipt).unwrap_or_else(|e| {
                warnings.push(format!("本次回执未能保存。{e}\n请在关闭前复制需要的内容。"));
                vec![receipt]
            })
        } else {
            store.read().unwrap_or_else(|e| {
                warnings.push(format!("无法读取卸载回执。{e}\n恢复清单不受影响。"));
                Vec::new()
            })
        };
        let has_links = history
            .iter()
            .any(|r| r.lines.iter().any(|l| l.link.is_some()));
        let (records, skipped) = if recovery || has_links {
            cleanup::records().unwrap_or_else(|e| {
                warnings.push(format!("无法读取恢复清单。{e}"));
                (Vec::new(), 0)
            })
        } else {
            (Vec::new(), 0)
        };
        let links = receipts::links(&history, &records);
        Self {
            history,
            records,
            links,
            skipped,
            warnings,
        }
    }

    fn recovery_indices(&self, filter: Subset) -> Vec<usize> {
        self.links
            .iter()
            .enumerate()
            .filter_map(|(i, link)| match filter {
                Subset::All => Some(i),
                Subset::Receipt(index) => (*link == Some(index)).then_some(i),
                Subset::Folder(index) => (i == index).then_some(i),
            })
            .collect()
    }

    fn receipt_index(&self, expected: &Receipt) -> Option<usize> {
        // The history can be reordered, cleared or updated by another copy
        // between lookup and navigation. Never reuse a stale row number.
        let mut matches = self
            .history
            .iter()
            .enumerate()
            .filter(|(_, r)| *r == expected);
        let (i, _) = matches.next()?;
        matches.next().is_none().then_some(i)
    }

    fn receipt_rows(&self) -> Vec<review::Row> {
        if self.history.is_empty() {
            return vec![review::Row::info("暂无卸载回执".into(),
                "说明\n完成操作后在这里查看\n卸载软件或确认强制隔离后，这里会列出每项结果、保留和跳过的原因。\n\n有对应的隔离项时，可直接打开恢复中心。只有卸载狐隔离的内容可以恢复。\n\n最多保留最近 20 次操作，按当前 Windows 账户加密。右上角菜单可以清除回执，不会删除隔离项。".into())];
        }
        self.history
            .iter()
            .enumerate()
            .map(|(i, receipt)| {
                let ids: HashSet<_> = self
                    .links
                    .iter()
                    .enumerate()
                    .filter(|&(_, &link)| link == Some(i))
                    .map(|(j, _)| self.records[j].id())
                    .collect();
                receipt_row(receipt, &ids)
            })
            .collect()
    }

    fn hint(&self) -> String {
        let n = self.history.len();
        let note = if self.skipped > 0 {
            format!("有 {} 份恢复清单未通过验证，已跳过。", self.skipped)
        } else {
            "仅可恢复卸载狐隔离的内容，无法撤销厂商卸载器的操作。".into()
        };
        format!("最近 {n} 次操作　·　当前账户加密保存，最多保留 20 次。\n{note}")
    }
}

fn receipt_row(receipt: &Receipt, ids: &HashSet<&str>) -> review::Row {
    use State::*;
    let mut detail = format!("{}　·　{}\n\n", receipt.date, receipt.kind.label());
    let redundant_name = format!("   ·   {}", receipt.title);
    let mut metrics = Vec::new();
    let unlinked = receipt.count(Isolated).saturating_sub(ids.len());
    let uncertain = receipt.count(Unverified) + unlinked;
    if receipt.kind == receipts::Kind::Force {
        detail.push_str("本次未运行厂商卸载器。只隔离卸载登记时，程序文件仍在。\n\n");
    }
    for state in [
        Failed, Unverified, Info, Removed, Isolated, Restored, Purged, Kept, Skipped,
    ] {
        for line in receipt.lines.iter().filter(|l| l.state == state) {
            let missing = line.link.as_deref().is_some_and(|id| !ids.contains(id));
            let label = if missing { "待核实" } else { state.label() };
            let subject = if receipt.kind == receipts::Kind::Single {
                line.label
                    .strip_suffix(&redundant_name)
                    .unwrap_or(&line.label)
            } else {
                &line.label
            };
            let _ = writeln!(detail, "【{label}】 {subject}\n{}", line.detail);
            if missing {
                detail.push_str("当时已隔离，当前没有匹配的有效恢复清单。无法确认后续状态。\n");
            }
            detail.push('\n');
        }
    }
    for (state, count) in [
        (Failed, receipt.count(Failed)),
        (Unverified, uncertain),
        (Removed, receipt.count(Removed)),
        (Isolated, ids.len()),
        (Restored, receipt.count(Restored)),
        (Purged, receipt.count(Purged)),
        (Kept, receipt.count(Kept)),
        (Skipped, receipt.count(Skipped)),
    ] {
        if count != 0 && metrics.len() < 4 {
            metrics.push((state.label(), count));
        }
    }
    let summary = if uncertain > 0 || receipt.count(Failed) > 0 {
        "需核对".to_owned()
    } else if !ids.is_empty() {
        format!("隔离 {} 项", ids.len())
    } else if receipt.count(Restored) > 0 {
        format!("恢复 {} 项", receipt.count(Restored))
    } else if receipt.count(Purged) > 0 {
        format!("清理 {} 项", receipt.count(Purged))
    } else if receipt.count(Removed) > 0 {
        format!("移除 {} 项登记", receipt.count(Removed))
    } else {
        "无新增隔离".to_owned()
    };
    let text = format!(
        "{}\n{}   ·   {summary}\n{}",
        receipt.kind.label(),
        receipt.date,
        detail.trim_end()
    );
    review::Row::receipt(receipt.title.clone(), text, !ids.is_empty(), metrics)
}

fn event(message: Message) -> Event {
    Event::Activity(Box::new(message))
}

#[cfg(test)]
#[test]
fn receipt_lookup_rechecks_content_after_reorder_update_or_clear() {
    let expected = Receipt::new(receipts::Kind::Single, "Harbor Mail", 1);
    let mut other = expected.clone();
    other.lines.push(receipts::Line {
        label: "关联目录   ·   Harbor Mail".into(),
        state: State::Restored,
        detail: r"D:\Apps\Harbor Mail".into(),
        link: None,
    });
    let mut book = Book {
        history: vec![other, expected.clone()],
        records: Vec::new(),
        links: Vec::new(),
        skipped: 0,
        warnings: Vec::new(),
    };
    assert_eq!(book.receipt_index(&expected), Some(1));
    book.history.reverse();
    assert_eq!(book.receipt_index(&expected), Some(0));
    book.history.push(expected.clone());
    assert_eq!(book.receipt_index(&expected), None);
    book.history.clear();
    assert_eq!(book.receipt_index(&expected), None);
}

#[cfg(test)]
#[test]
fn folder_lookup_limits_recovery_without_losing_the_rest_of_a_receipt() {
    let book = Book {
        history: Vec::new(),
        records: Vec::new(),
        links: vec![Some(0), None, Some(1), Some(0)],
        skipped: 0,
        warnings: Vec::new(),
    };
    assert_eq!(book.recovery_indices(Subset::All), [0, 1, 2, 3]);
    assert_eq!(book.recovery_indices(Subset::Folder(1)), [1]);
    assert_eq!(book.recovery_indices(Subset::Folder(3)), [3]);
    assert_eq!(book.recovery_indices(Subset::Receipt(0)), [0, 3]);
    assert!(book.recovery_indices(Subset::Folder(4)).is_empty());
}

#[cfg(test)]
pub(super) fn sample_receipts() -> (String, Vec<review::Row>) {
    use catalog::fixture;
    use receipts::{Kind, Line};
    let mut queue = batch::Queue::new(vec![fixture("Harbor Mail", "Harbor", "2.2.0", None, true)]);
    queue.begin_next();
    queue.complete(batch::Outcome::Removed);
    queue.finalize();
    let mut first = Receipt::from_queue(&queue);
    first.date = "2026-12-26 16:48:23".into();
    let scan = cleanup::sample_scan();
    let mut keep = cleanup::KeepList::default();
    keep.add(scan.items[0].keep_path().unwrap());
    first.scan(&scan, &keep, &[1], false);
    let id = ".FoxUndo-12345678901234567890123456789012";
    first.isolation(Ok(cleanup::Report {
        successes: 1,
        rows: vec![cleanup::Operation {
            title: scan.items[1].title(),
            path: scan.items[1].detail(),
            result: cleanup::Applied::Done(id.into()),
        }],
    }));
    let mut second = Receipt::new(Kind::Force, "Bluebird Music", 1);
    second.date = "2026-12-25 12:04:53".into();
    second.lines.push(Line {
        state: State::Restored,
        label: "安装目录   ·   Bluebird Music".into(),
        detail: "C:\\Program Files\\Bluebird Music\n2026-12-25 12:52:33  恢复中心 · 已恢复".into(),
        link: None,
    });
    let mut queue = batch::Queue::new(vec![
        fixture("Fox Notes", "Fox Tools", "0.8.1", None, false),
        fixture("Ink 画板", "Ink Studio", "9.2", None, false),
    ]);
    queue.begin_next();
    queue.complete(batch::Outcome::Unverified("无法确认卸载进程组的状态。"));
    queue.finalize();
    let mut third = Receipt::from_queue(&queue);
    third.date = "2026-12-21 17:06:13".into();
    let book = Book {
        history: vec![first, second, third],
        records: Vec::new(),
        links: Vec::new(),
        skipped: 0,
        warnings: Vec::new(),
    };
    let mut rows = book.receipt_rows();
    assert!(rows[0].detail.contains("当前没有匹配的有效恢复清单"));
    rows[0] = receipt_row(&book.history[0], &HashSet::from([id]));
    (book.hint(), rows)
}

pub(super) fn record(store: &Store, receipt: Receipt) -> Event {
    event(Message::Open {
        book: Book::load(store, Some(receipt), false),
        page: Page::Receipts(0),
        refresh: true,
    })
}

impl Ui {
    pub(super) fn save_receipt(&self, receipt: Receipt) {
        let store = self.history.clone();
        self.work("正在生成卸载回执…", true, move || {
            record(&store, receipt)
        });
    }

    pub(super) fn open_activity(&self, recovery: bool) {
        let store = self.history.clone();
        let text = if recovery {
            "正在读取恢复清单…"
        } else {
            "正在读取卸载回执…"
        };
        self.work(text, false, move || {
            event(Message::Open {
                book: Book::load(&store, None, recovery),
                page: if recovery {
                    Page::Recovery(Subset::All)
                } else {
                    Page::Receipts(0)
                },
                refresh: false,
            })
        });
    }

    pub(super) fn open_recorded_receipt(&self, expected: Arc<Receipt>) {
        let store = self.history.clone();
        self.work("正在重新核对卸载回执…", false, move || {
            let book = Book::load(&store, None, false);
            let Some(i) = book.receipt_index(&expected) else {
                return event(Message::Changed(
                    "无法唯一确认原来的回执。请重新反查，或按 Ctrl + H 查看当前回执。",
                ));
            };
            event(Message::Open {
                book,
                page: Page::Receipts(i),
                refresh: false,
            })
        });
    }

    pub(super) fn open_isolation(&self, expected: cleanup::Record) {
        let store = self.history.clone();
        self.work("正在重新核对隔离项…", false, move || {
            let book = Book::load(&store, None, true);
            // Lookup can select an index only. Keep the complete book so a
            // linked receipt can still account for its other isolation items.
            let Some(i) = book
                .records
                .iter()
                .position(|r| *r == expected && r.is_live_folder())
            else {
                return event(Message::Changed(
                    "无法再次确认该文件夹和恢复清单。请重新反查，或打开恢复中心检查。",
                ));
            };
            event(Message::Open {
                book,
                page: Page::Recovery(Subset::Folder(i)),
                refresh: false,
            })
        });
    }

    pub(super) fn clear_receipts(&self) {
        if native::approve(
            self.hwnd,
            "清除所有卸载回执？",
            "本账户的卸载回执将被删除，之后无法再从隔离项查看原回执。恢复中心的隔离项、恢复清单和安装对比记录均会保留。",
            "清除回执",
        ) {
            let store = self.history.clone();
            self.work("正在清除卸载回执…", true, move || {
                event(Message::Cleared(store.clear()))
            });
        }
    }

    pub(super) fn activity_event(&self, message: Message) {
        match message {
            Message::Open {
                book,
                page,
                refresh,
            } => {
                if !book.warnings.is_empty() {
                    native::notice(self.hwnd, "本地记录提示", &book.warnings.join("\n\n"), true);
                }
                self.browse(&book, page);
                if refresh && self.idle() {
                    self.refresh();
                }
            }
            Message::Changed(why) => native::notice(self.hwnd, "本地记录已变化", why, true),
            Message::Cleared(Ok(())) => self.note("已清除卸载回执，恢复中心保持不变".into()),
            Message::Cleared(Err(e)) => {
                native::notice(self.hwnd, "无法清除卸载回执", &e.to_string(), true)
            }
            Message::Finished {
                result,
                purge,
                warning,
            } => {
                match result {
                    Ok(report) => {
                        let verb = if purge {
                            "已永久清理"
                        } else {
                            "已恢复"
                        };
                        let title =
                            format!("{verb} {} / {} 项", report.successes, report.rows.len());
                        let hint = warning.unwrap_or_else(|| {
                            "选择一行查看完整路径。操作成功的关联项会在卸载回执中更新。".into()
                        });
                        let rows = report
                            .rows
                            .into_iter()
                            .map(|op| {
                                let status = match op.result {
                                    cleanup::Applied::Done(_) => verb.to_owned(),
                                    cleanup::Applied::Skipped(why) => why.to_owned(),
                                    cleanup::Applied::Failed(why) => why,
                                };
                                (
                                    format!("{status}   ·   {}", op.title),
                                    format!("{}\n{status}", op.path),
                                )
                            })
                            .collect();
                        self.results(&title, &hint, rows);
                    }
                    Err(e) => native::notice(self.hwnd, "操作未完成", &e.to_string(), true),
                }
                self.refresh();
            }
        }
    }

    fn browse(&self, book: &Book, mut page: Page) {
        // Iterative navigation keeps repeated receipt ↔ recovery visits at a
        // constant stack depth. No checkmarks are carried between dialogs.
        loop {
            page = match page {
                Page::Receipts(first) => {
                    let Some(i) = self.receipt_review(
                        &book.hint(),
                        book.receipt_rows(),
                        first,
                        !book.history.is_empty(),
                    ) else {
                        return;
                    };
                    Page::Recovery(Subset::Receipt(i))
                }
                Page::Recovery(filter) => {
                    let indices = book.recovery_indices(filter);
                    let skipped = if book.skipped > 0 {
                        format!(" {} 份清单无法验证。", book.skipped)
                    } else {
                        String::new()
                    };
                    if indices.is_empty() {
                        native::notice(
                            self.hwnd,
                            "恢复中心为空",
                            &format!(
                                "隔离项和已停用的计划任务、服务及驱动登记会显示在这里。{skipped}"
                            ),
                            false,
                        );
                        return;
                    }
                    let title = match filter {
                        Subset::Receipt(i) => format!(
                            "恢复中心   ·   本次隔离 {} 项   ·   {}",
                            indices.len(),
                            book.history[i].title
                        ),
                        Subset::Folder(_) => "恢复中心   ·   路径反查   ·   1 项".into(),
                        Subset::All => format!("恢复中心   ·   {} 项", indices.len()),
                    };
                    let hint = if indices.iter().any(|&i| book.records[i].restore_only()) {
                        format!(
                            "计划任务、服务和驱动仅可恢复。永久清理其他项目时，请先取消勾选这些登记。{skipped}"
                        )
                    } else {
                        format!(
                            "隔离项仍占用原磁盘空间。恢复不会覆盖同名文件。永久清理后无法撤销。{skipped}"
                        )
                    };
                    let rows = indices
                        .iter()
                        .map(|&i| {
                            let r = &book.records[i];
                            review::Row::recovery_item(r, book.links[i].is_some())
                        })
                        .collect();
                    let Some(choice) = self.review(&title, &hint, rows, Some("恢复所选"), true)
                    else {
                        return;
                    };
                    if let Some(i) = choice.link {
                        let Some(receipt) = book.links[indices[i]] else {
                            return;
                        };
                        Page::Receipts(receipt)
                    } else {
                        let chosen = choice
                            .indices
                            .iter()
                            .map(|&i| book.records[indices[i]].clone())
                            .collect();
                        self.finish_records(chosen, choice.purge);
                        return;
                    }
                }
            };
        }
    }

    fn finish_records(&self, chosen: Vec<cleanup::Record>, purge: bool) {
        let (verb, desc) = if purge && chosen.iter().all(cleanup::Record::binding) {
            (
                "永久清理",
                "仅删除所选登记值的加密备份，无法撤销。不会删除程序文件或更改现有登记。",
            )
        } else if purge {
            (
                "永久清理",
                "所选隔离项及其所有内容将永久删除，不进入回收站，无法撤销。若过程中有文件被占用，部分内容可能已被清理。",
            )
        } else if chosen.iter().any(cleanup::Record::service) {
            (
                "恢复",
                "服务或驱动将恢复为手动启动，影响所有用户，不会立即启动或加载。若文件重新出现或配置变化会跳过。其他所选启动项和计划任务可能按原规则再次运行。",
            )
        } else if chosen.iter().any(cleanup::Record::autostart) {
            (
                "恢复",
                "恢复后启动项可能在登录时运行，计划任务将按原规则重新启用。原位置被占用或任务定义变化时会跳过。",
            )
        } else if chosen.iter().any(cleanup::Record::binding) {
            (
                "恢复",
                "只写回原登记值，配对的显示名和发布者会一起恢复。原文件重新出现、已有新值或登记结构变化时保留现状。其他所选项目也将恢复。",
            )
        } else {
            (
                "恢复",
                "将所选项目移回原位置。如果目标已存在，将保留隔离项并报告冲突。",
            )
        };
        if !chosen.is_empty()
            && native::approve(
                self.hwnd,
                &format!("{verb}所选的 {} 项？", chosen.len()),
                desc,
                verb,
            )
        {
            let store = self.history.clone();
            self.sidebar.awaiting_refresh.set(true);
            self.work("正在处理隔离项…", true, move || {
                let result = cleanup::finish(chosen, purge);
                let warning = result
                    .as_ref()
                    .ok()
                    .and_then(|r| store.resolve(r, purge).err())
                    .map(|e| format!("恢复中心已处理所选项目，但无法同步回执。{e}"));
                event(Message::Finished {
                    result,
                    purge,
                    warning,
                })
            });
        }
    }
}
