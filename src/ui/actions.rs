use super::*;
use std::thread;

struct Menu(HMENU);
impl Menu {
    fn new() -> Self {
        Self(unsafe { CreatePopupMenu() })
    }
    fn add(&self, id: u32, label: &str, flags: u32) {
        unsafe {
            AppendMenuW(self.0, flags, id as usize, wide(label).as_ptr());
        }
    }
    fn line(&self) {
        self.add(0, "", MF_SEPARATOR)
    }
    fn show(&self, owner: HWND, point: POINT, right: bool) -> u32 {
        unsafe {
            TrackPopupMenu(
                self.0,
                TPM_RETURNCMD
                    | TPM_RIGHTBUTTON
                    | if right { TPM_RIGHTALIGN } else { TPM_LEFTALIGN },
                point.x,
                point.y,
                0,
                owner,
                null(),
            ) as u32
        }
    }
}
impl Drop for Menu {
    fn drop(&mut self) {
        unsafe {
            DestroyMenu(self.0);
        }
    }
}

fn notify(tx: &Sender<Event>, hwnd: isize, event: Event) -> bool {
    tx.send(event).is_ok() && unsafe { PostMessageW(hwnd as HWND, DATA_READY, 0, 0) } != 0
}

impl Ui {
    fn clock(&self) -> String {
        let mut t = SYSTEMTIME::default();
        unsafe {
            GetLocalTime(&mut t);
        }
        format!("已刷新  {:02}:{:02}", t.wHour, t.wMinute)
    }
    pub(super) fn note(&self, message: String) {
        self.status.replace(message);
        invalidate(self.hwnd);
    }

    pub(super) fn refresh(&self) {
        if self.running.get() || self.confirming.get() || self.scanning.replace(true) {
            return;
        }
        self.actions();
        invalidate(self.hwnd);
        let hwnd = self.hwnd as isize;
        let gen_counter = self.generation.clone();
        let seq = gen_counter.fetch_add(1, Ordering::Relaxed) + 1;
        let tx = self.tx.clone();
        let icon_size = self.scale.get().px(24);
        let result = thread::Builder::new()
            .name("app-list".into())
            .spawn(move || {
                let snapshot = registry::enumerate();
                let mut order: Vec<_> = snapshot
                    .items
                    .iter()
                    .enumerate()
                    .map(|(i, a)| (i, a.data.clone()))
                    .collect();
                order.sort_by_key(|(_, d)| d.component);
                if !notify(&tx, hwnd, Event::Entries(seq, snapshot)) {
                    return;
                }
                // Scanning and icon extraction must never stall the interactive list.
                let mut batch = Vec::new();
                for (i, item) in order {
                    if gen_counter.load(Ordering::Relaxed) != seq {
                        return;
                    }
                    if let Some(icon) = native::Icon::load(&item, icon_size) {
                        batch.push((i, icon));
                        if batch.len() >= 12
                            && !notify(&tx, hwnd, Event::Images(seq, std::mem::take(&mut batch)))
                        {
                            return;
                        }
                    }
                }
                if !batch.is_empty() {
                    notify(&tx, hwnd, Event::Images(seq, batch));
                }
            });
        if let Err(e) = result {
            self.scanning.set(false);
            self.actions();
            self.note("无法读取软件列表".into());
            native::notice(self.hwnd, "无法读取软件列表", &e.to_string(), true);
        }
    }
    pub(super) fn dispatch(&self) {
        while let Ok(event) = self.rx.try_recv() {
            match event {
                Event::Entries(seq, scan) if self.generation.load(Ordering::Relaxed) == seq => {
                    let n = scan.items.len();
                    self.scanning.set(false);
                    self.icons.replace((0..n).map(|_| None).collect());
                    let prefix = if scan.skipped > 0 {
                        format!("跳过 {} 个无法读取的项目   ·   ", scan.skipped)
                    } else {
                        String::new()
                    };
                    self.note(format!("{prefix}{}", self.clock()));
                    self.update_model(|m| m.replace(scan.items), true);
                }
                Event::Images(seq, pairs) if self.generation.load(Ordering::Relaxed) == seq => {
                    let mut icons = self.icons.borrow_mut();
                    for (idx, icon) in pairs {
                        if let Some(slot) = icons.get_mut(idx) {
                            *slot = Some(icon);
                        }
                    }
                    invalidate(self.list);
                }
                Event::Finished(outcome) => {
                    self.queue.borrow_mut().complete(outcome);
                    self.next_uninstall();
                }
                Event::Matches(mode, result) => {
                    self.worker_done();
                    self.review_scan(mode, result);
                }
                Event::History(result) => {
                    self.worker_done();
                    match result {
                        Ok((items, skipped)) => self.review_history(items, skipped),
                        Err(e) => {
                            native::notice(self.hwnd, "无法打开恢复中心", &e.to_string(), true)
                        }
                    }
                }
                Event::Applied(result) => {
                    self.worker_done();
                    match result {
                        Ok(report) => {
                            let title =
                                format!("已完成 {} / {} 项", report.successes, report.rows.len());
                            self.results(
                                &title,
                                "选择一行查看完整路径。未完成的项目请检查权限和文件占用情况。",
                                report.rows,
                            );
                        }
                        Err(e) => native::notice(self.hwnd, "操作未完成", &e.to_string(), true),
                    }
                    self.refresh();
                }
                _ => {}
            }
        }
    }

    fn idle(&self) -> bool {
        !self.scanning.get() && !self.running.get() && !self.confirming.get()
    }
    pub(super) fn actions(&self) {
        let count = self.selection_count();
        let entry = self.entry();
        let idle = self.idle();
        let stop = self.running.get() && self.queue.borrow().can_stop();
        let removable = count > 1 || entry.is_some() && self.issue().is_none();
        let bar = self.layout.get().status;
        unsafe {
            InvalidateRect(self.hwnd, &bar, 0);
        }
        for (id, on) in [
            (DETAILS, idle && entry.is_some()),
            (UNINSTALL, stop || idle && removable),
            (
                SCAN,
                idle && (count > 1 || entry.as_ref().is_some_and(|e| !e.component)),
            ),
            (
                FORCE,
                idle && entry.as_ref().is_some_and(cleanup::supports_force),
            ),
            (
                FOLDER,
                idle && entry.as_ref().is_some_and(|e| e.location.is_some()),
            ),
            (REFRESH, idle),
            (RECOVER, idle),
            (SELECT_ALL, !self.model.borrow().visible.is_empty()),
        ] {
            unsafe {
                EnableWindow(self.button(id), on as i32);
            }
        }
        let label = if stop {
            w!("停止队列")
        } else if count > 1 {
            w!("批量卸载")
        } else {
            w!("卸载")
        };
        unsafe {
            SetWindowTextW(self.button(UNINSTALL), label);
        }
        invalidate(self.button(UNINSTALL));
        invalidate(self.button(SELECT_ALL));
    }
    fn results(&self, title: &str, hint: &str, rows: Vec<(String, String)>) {
        self.review(
            title,
            hint,
            rows.into_iter()
                .map(|(a, b)| review::Row::info(a, b))
                .collect(),
            None,
            false,
        );
    }
    fn worker_done(&self) {
        self.running.set(false);
        self.applying.set(false);
        self.note(self.clock());
        self.actions();
    }
    fn work(&self, label: &str, writing: bool, task: impl FnOnce() -> Event + Send + 'static) {
        if !self.idle() {
            return;
        }
        self.running.set(true);
        self.applying.set(writing);
        self.note(label.into());
        self.actions();
        let hwnd = self.hwnd as isize;
        let tx = self.tx.clone();
        if let Err(e) = thread::Builder::new()
            .name("cleanup".into())
            .spawn(move || {
                notify(&tx, hwnd, task());
            })
        {
            self.worker_done();
            native::notice(self.hwnd, "未能开始操作", &e.to_string(), true);
        }
    }
    fn scan(&self, entries: Vec<Entry>, mode: cleanup::Mode) {
        if entries.is_empty() {
            return;
        }
        self.work(
            "正在检查软件目录和注册表…",
            false,
            move || Event::Matches(mode, cleanup::scan(&entries, mode)),
        );
    }
    fn review_scan(&self, mode: cleanup::Mode, result: cleanup::Scan) {
        use cleanup::Mode::*;
        let count = result.items.len();
        let skipped = if result.skipped > 0 {
            format!(" 已跳过 {} 项。", result.skipped)
        } else {
            String::new()
        };
        if count == 0 {
            let text = format!(
                "已检查可访问的专属目录和软件注册表项。共享目录、系统路径和不确定的匹配会被跳过。{skipped}"
            );
            native::notice(self.hwnd, "未找到可处理的匹配项", &text, false);
            if mode == After {
                self.refresh()
            }
            return;
        }
        let (title, hint, primary) = match mode {
            Preview => (
                "扫描残留",
                "软件仍在安装列表中，以下是可能正在使用的路径，仅供预览。常规卸载成功后会重新扫描。",
                None,
            ),
            After => (
                "卸载后残留",
                "同名项可能包含设置和用户数据。勾选需要隔离的项目，可在恢复中心撤销。",
                Some("隔离所选"),
            ),
            Force => (
                "强制卸载",
                "不运行原卸载器。请先退出软件，勾选专属目录或卸载登记。仅隔离登记不会移除程序文件。",
                Some("继续强制卸载"),
            ),
        };
        let rows = result
            .items
            .iter()
            .map(|c| {
                if primary.is_some() {
                    review::Row::choice(c.title(), c.detail(), false)
                } else {
                    review::Row::info(c.title(), c.detail())
                }
            })
            .collect();
        let pick = self.review(
            &format!("{title}   ·   {count} 项"),
            &format!("{hint}{skipped}"),
            rows,
            primary,
            false,
        );
        if let Some(choice) = pick {
            let chosen: Vec<_> = choice
                .indices
                .iter()
                .map(|&idx| result.items[idx].clone())
                .collect();
            let n = chosen.len();
            let only_registration = chosen.iter().all(cleanup::Candidate::registration);
            let retains_registration =
                mode == Force && !chosen.iter().any(cleanup::Candidate::registration);
            let (title, message, action) = if only_registration {
                (
                    "只隔离这条卸载登记？".into(),
                    "该条目会从软件列表中消失。程序文件和用户数据都会保留，软件仍可能运行。可以在「恢复中心」还原登记。",
                    "仅隔离登记",
                )
            } else if retains_registration {
                (
                    format!("保留卸载登记，隔离 {n} 项？"),
                    "软件仍会出现在列表中，部分功能可能无法使用。目录内的设置和存档也会一并隔离。可在「恢复中心」撤销。",
                    "确认隔离",
                )
            } else {
                (
                    if mode == Force {
                        format!("强制卸载并隔离 {n} 项？")
                    } else {
                        format!("隔离这 {n} 个残留项？")
                    },
                    "所选目录及全部内容、注册表项将原地改名，可能包含个人设置和存档。隔离不会立即释放磁盘空间。可到「恢复中心」恢复或永久清理。",
                    "确认隔离",
                )
            };
            if native::approve(self.hwnd, &title, message, action) {
                self.work("正在隔离所选项目…", true, move || {
                    Event::Applied(cleanup::isolate(chosen, mode))
                });
                return;
            }
        }
        if mode == After {
            self.refresh()
        }
    }
    fn review_history(&self, items: Vec<cleanup::Record>, skipped: usize) {
        let skipped = if skipped > 0 {
            format!(" 有 {skipped} 份清单无法验证，已跳过。")
        } else {
            String::new()
        };
        if items.is_empty() {
            native::notice(
                self.hwnd,
                "恢复中心为空",
                &format!("隔离过的目录和注册表项会显示在这里。{skipped}"),
                false,
            );
            return;
        }
        let rows = items
            .iter()
            .map(|r| review::Row::choice(r.title(), r.detail(), false))
            .collect();
        let hint =
            format!("隔离项仍占用原磁盘空间。恢复不会覆盖同名文件。永久清理后无法撤销。{skipped}");
        let Some(choice) = self.review("恢复中心", &hint, rows, Some("恢复所选"), true)
        else {
            return;
        };
        let chosen: Vec<_> = choice.indices.iter().map(|&i| items[i].clone()).collect();
        let purge = choice.purge;
        let (verb, desc) = if purge {
            (
                "永久清理",
                "所选隔离项及其所有内容将永久删除，不进入回收站，无法撤销。若过程中有文件被占用，部分内容可能已被清理。",
            )
        } else {
            (
                "恢复",
                "将所选项目移回原位置。如果目标已存在，将保留隔离项并报告冲突。",
            )
        };
        if native::approve(
            self.hwnd,
            &format!("{verb}所选的 {} 项？", chosen.len()),
            desc,
            verb,
        ) {
            self.work("正在处理隔离项…", true, move || {
                Event::Applied(cleanup::finish(chosen, purge))
            });
        }
    }

    fn choose_batch(&self, entries: &[Entry]) -> Option<Vec<Entry>> {
        let mut enabled = 0;
        let rows = entries
            .iter()
            .map(|e| {
                let title = format!(
                    "{}   ·   {}   ·   {}",
                    e.name,
                    catalog::known(&e.version),
                    e.scope()
                );
                if let Some(why) = command::unavailable(e) {
                    return review::Row::info(format!("已跳过   ·   {title}"), why.into());
                }
                let Ok(p) = command::plan(e) else {
                    return review::Row::info(title, "无法解析卸载命令。".into());
                };
                enabled += 1;
                review::Row::choice(title, format!("\"{}\" {}", p.file.display(), p.args), true)
            })
            .collect();
        let hint = "请核对每个卸载程序的路径和参数。按列表顺序逐个启动，取消、失败或无法确认结果时停止。灰色项将跳过。";
        let choice = self.review(
            "确认批量卸载",
            hint,
            rows,
            (enabled > 0).then_some("开始卸载"),
            false,
        )?;
        Some(choice.indices.iter().map(|&i| entries[i].clone()).collect())
    }
    fn uninstall(&self) {
        if !self.idle() {
            return;
        }
        let entries = self.entries();
        let chosen = match entries.as_slice() {
            [] => return,
            [e] => {
                if self.issue().is_some() {
                    self.handle_command(DETAILS);
                    return;
                }
                let Ok(plan) = command::plan(e) else { return };
                self.confirming.set(true);
                self.actions();
                let yes = native::confirm(self.hwnd, e, &plan);
                self.confirming.set(false);
                self.actions();
                if !yes {
                    return;
                }
                entries.clone()
            }
            _ => {
                let Some(chosen) = self.choose_batch(&entries) else {
                    return;
                };
                chosen
            }
        };
        if chosen.is_empty() || self.entries() != entries {
            return;
        }
        self.queue.replace(batch::Queue::new(chosen));
        self.running.set(true);
        self.next_uninstall();
    }
    pub(super) fn stop_queue(&self) {
        if !self.queue.borrow().can_stop() {
            return;
        }
        self.queue.borrow_mut().stop();
        self.note(self.queue.borrow().progress());
        self.actions();
    }
    pub(super) fn next_uninstall(&self) {
        let next = self.queue.borrow_mut().begin_next();
        let Some(entry) = next else {
            self.finish_queue();
            return;
        };
        self.note(self.queue.borrow().progress());
        self.actions();
        let result = (|| -> Result<(), String> {
            // The modal loop and each external uninstaller can both change later entries.
            if !registry::unchanged(&entry) {
                return Err("卸载登记发生变化，请刷新后重新核对。".into());
            }
            let plan = command::plan(&entry)?;
            let msi = plan.file.ends_with("msiexec.exe");
            let Some(child) = native::start(self.hwnd, &plan)? else {
                self.queue
                    .borrow_mut()
                    .complete(batch::Outcome::new(None, msi, false));
                self.finish_queue();
                return Ok(());
            };
            let tx = self.tx.clone();
            let hwnd = self.hwnd as isize;
            thread::Builder::new()
                .name("uninstaller".into())
                .spawn(move || {
                    let result = batch::check_exit(&entry, child.wait(), msi);
                    notify(&tx, hwnd, Event::Finished(result));
                })
                .map_err(|_| "已启动卸载程序，但无法等候进程退出。请完成后手动刷新。")?;
            Ok(())
        })();
        if let Err(reason) = result {
            self.queue.borrow_mut().fail(reason);
            self.finish_queue();
        }
    }
    fn finish_queue(&self) {
        let mut queue = self.queue.take();
        queue.finalize();
        self.worker_done();
        let n = queue.removed.len();
        if queue.multiple() || n == 0 {
            let title = format!(
                "卸载结果   ·   已确认移除 {n} / {} 个应用",
                queue.reports.len()
            );
            self.results(
                &title,
                "仅统计卸载程序正常退出且登记已移除的应用。其余项目请查看下方说明。",
                queue.reports,
            );
        }
        if n > 0 || !queue.deferred.is_empty() {
            // A bootstrapper may outlive its launcher. A manual rescan still requires a
            // confirmed missing registration before any cleanup action becomes available.
            self.last_removed.replace(
                queue
                    .removed
                    .iter()
                    .chain(&queue.deferred)
                    .cloned()
                    .collect(),
            );
        }
        if n > 0 {
            self.scan(queue.removed, cleanup::Mode::After);
        } else {
            self.refresh()
        }
    }

    fn options(&self) {
        let menu = Menu::new();
        let flags = if self.model.borrow().show_components {
            MF_CHECKED
        } else {
            0
        };
        menu.add(
            RECOVER,
            "恢复中心…",
            if self.idle() { 0 } else { MF_GRAYED },
        );
        menu.add(
            RESCAN,
            "重新扫描上次卸载的残留…",
            if self.idle() && !self.last_removed.borrow().is_empty() {
                0
            } else {
                MF_GRAYED
            },
        );
        menu.line();
        menu.add(
            THEME,
            "深色模式",
            if theme::dark() { MF_CHECKED } else { 0 },
        );
        menu.add(
            FOLLOW,
            "跟随系统外观",
            if self.preference.get().is_none() {
                MF_CHECKED
            } else {
                0
            },
        );
        menu.line();
        menu.add(SYSTEM, "显示系统组件（只读）", flags);
        menu.add(SETTINGS, "在 Windows 设置中管理应用…", 0);
        menu.line();
        menu.add(ABOUT, "关于与快捷键", 0);
        menu.add(LICENSES, "开源许可", 0);
        let mut area = RECT::default();
        unsafe {
            GetWindowRect(self.button(MENU), &mut area);
        }
        let cmd = menu.show(
            self.hwnd,
            POINT {
                x: area.right,
                y: area.bottom + self.scale.get().px(4),
            },
            true,
        );
        self.handle_command(cmd);
    }

    pub(super) fn context_menu(&self, lp: LPARAM) {
        let mut p = POINT {
            x: lp as i16 as i32,
            y: (lp >> 16) as i16 as i32,
        };
        if p.x == -1 && p.y == -1 {
            let Some(row) = self.selected() else { return };
            let mut r = RECT::default();
            send(self.list, LVM_GETITEMRECT, row, &mut r as *mut _ as isize);
            p = POINT {
                x: self.scale.get().px(55),
                y: r.bottom,
            };
            unsafe {
                ClientToScreen(self.list, &mut p);
            }
        } else {
            let mut hit = LVHITTESTINFO {
                pt: p,
                ..Default::default()
            };
            unsafe {
                ScreenToClient(self.list, &mut hit.pt);
            }
            let row = send(
                self.list,
                LVM_SUBITEMHITTEST,
                0,
                &mut hit as *mut _ as isize,
            );
            if row < 0 {
                return;
            }
            if send(
                self.list,
                LVM_GETITEMSTATE,
                row as usize,
                LVIS_SELECTED as isize,
            ) == 0
            {
                self.select(Some(row as usize));
            }
        }
        let entries = self.entries();
        if entries.is_empty() {
            return;
        }
        let menu = Menu::new();
        let add = |id, label| {
            menu.add(
                id,
                label,
                if unsafe { IsWindowEnabled(self.button(id)) } != 0 {
                    0
                } else {
                    MF_GRAYED
                },
            )
        };
        add(DETAILS, "软件详情\tEnter");
        add(FOLDER, "打开安装目录");
        menu.line();
        add(SCAN, "扫描残留…");
        add(FORCE, "强制卸载…");
        if self.issue().is_some() {
            menu.add(SETTINGS, "在 Windows 设置中管理应用…", 0);
        }
        menu.line();
        if !self.running.get() {
            add(
                UNINSTALL,
                if entries.len() > 1 {
                    "批量卸载…\tDel"
                } else {
                    "卸载…\tDel"
                },
            );
        }
        let cmd = menu.show(self.hwnd, p, false);
        if self.entries() == entries {
            self.handle_command(cmd);
        }
    }

    pub(super) fn handle_command(&self, id: u32) {
        if self.confirming.get() {
            return;
        }
        match id {
            REFRESH => self.refresh(),
            SELECT_ALL => self.select_all(true),
            THEME => self.choose_theme(Some(!theme::dark())),
            FOLLOW => self.choose_theme(None),
            RECOVER => self.work("正在读取恢复清单…", false, || {
                Event::History(cleanup::records())
            }),
            RESCAN => {
                let entries = self.last_removed.borrow().clone();
                self.scan(entries, cleanup::Mode::After);
            }
            SCAN => self.scan(self.entries(), cleanup::Mode::Preview),
            FORCE => {
                if let Some(entry) = self.entry()
                    && cleanup::supports_force(&entry)
                {
                    self.scan(vec![entry], cleanup::Mode::Force);
                }
            }
            MENU => self.options(),
            CLEAR => unsafe {
                SetWindowTextW(self.edit, w!(""));
                SetFocus(self.edit);
            },
            ALL | USER | MACHINE => self.update_model(
                |m| {
                    m.scope = scope_label(id).0;
                    m.rebuild()
                },
                true,
            ),
            FIRST_COL..=LAST_COL => {
                self.update_model(|m| m.set_sort(COLUMNS[(id - FIRST_COL) as usize]), true)
            }
            SYSTEM => self.update_model(
                |m| {
                    m.show_components = !m.show_components;
                    m.rebuild()
                },
                true,
            ),
            DETAILS if self.idle() => {
                if let Some(entry) = self.entry() {
                    let mut body = entry.detail();
                    if let Some(reason) = self.issue() {
                        body = format!("无法常规卸载　{reason}\n\n{body}");
                    }
                    native::notice(self.hwnd, &entry.name, &body, false);
                }
            }
            SETTINGS => unsafe {
                let result = windows_sys::Win32::UI::Shell::ShellExecuteW(
                    self.hwnd,
                    w!("open"),
                    w!("ms-settings:appsfeatures"),
                    null(),
                    null(),
                    SW_SHOWNORMAL,
                );
                if result as isize <= 32 {
                    native::notice(
                        self.hwnd,
                        "未能打开 Windows 设置",
                        "请在系统设置中进入“应用”页面。",
                        true,
                    );
                }
            },
            FOLDER => {
                if let Some(dir) = self.entry().and_then(|e| e.location)
                    && let Err(err) = native::open_dir(self.hwnd, &dir)
                {
                    native::notice(self.hwnd, "无法打开目录", &err, true);
                }
            }
            UNINSTALL if self.running.get() => self.stop_queue(),
            UNINSTALL => self.uninstall(),
            LICENSES => {
                let notice = include_str!("../../THIRD-PARTY-NOTICES.txt");
                let attribution = include_str!("../../LICENSE")
                    .lines()
                    .find(|l| l.starts_with("Copyright"))
                    .unwrap_or_default();
                let body = notice.replace(
                    "Copyright (c) Microsoft Corporation.",
                    &format!("{attribution}\nCopyright (c) Microsoft Corporation."),
                );
                native::notice(self.hwnd, "Fox Uninstaller  ·  开源许可", &body, false);
            }
            ABOUT => native::notice(
                self.hwnd,
                &format!("Fox Uninstaller  {}", env!("CARGO_PKG_VERSION")),
                "卸载狐  ·  Windows 桌面软件卸载工具\n\nCtrl + F　搜索软件\nEsc　　　清空搜索\nF5　　　 刷新列表\nEnter　　查看所选软件详情\nDelete　 确认卸载\nCtrl + A　全选当前列表\n空格　　 切换当前行选择\n\n可勾选多项或使用 Ctrl、Shift 批量卸载。扫描在卸载前仅供预览。隔离项可从恢复中心撤销。系统组件只供查看。",
                false,
            ),
            _ => {}
        }
    }
}
