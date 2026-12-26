use super::*;
use std::thread;

pub(super) struct Menu(HMENU);
impl Menu {
    pub(super) fn new() -> Self {
        Self(unsafe { CreatePopupMenu() })
    }
    pub(super) fn add(&self, id: u32, label: &str, flags: u32) {
        unsafe {
            AppendMenuW(self.0, flags, id as usize, wide(label).as_ptr());
        }
    }
    fn line(&self) {
        self.add(0, "", MF_SEPARATOR)
    }
    fn submenu(&self, label: &str, child: Menu) {
        if !child.0.is_null()
            && unsafe { AppendMenuW(self.0, MF_POPUP, child.0 as usize, wide(label).as_ptr()) } != 0
        {
            // DestroyMenu on the parent also destroys attached submenus.
            std::mem::forget(child);
        }
    }
    pub(super) fn show(&self, owner: HWND, point: POINT, right: bool) -> u32 {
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

pub(super) fn notify(tx: &Sender<Event>, hwnd: isize, event: Event) -> bool {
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
        self.refresh_list(false);
    }

    fn refresh_list(&self, compare_installations: bool) {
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
                let report =
                    compare_installations.then(|| compare::Report::read(&snapshot).map(Box::new));
                let mut order: Vec<_> = snapshot
                    .items
                    .iter()
                    .enumerate()
                    .map(|(i, a)| (i, a.data.clone()))
                    .collect();
                order.sort_by_key(|(_, d)| d.component);
                if !notify(&tx, hwnd, Event::Entries(seq, snapshot, report)) {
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
                Event::Entries(seq, scan, report)
                    if self.generation.load(Ordering::Relaxed) == seq =>
                {
                    let n = scan.items.len();
                    self.skipped.set(scan.skipped);
                    self.sidebar.clear_cache();
                    self.ledger.take();
                    self.sidebar.awaiting_refresh.set(false);
                    self.scanning.set(false);
                    self.icons.replace((0..n).map(|_| None).collect());
                    let prefix = if scan.skipped > 0 {
                        format!("跳过 {} 个无法读取的项目   ·   ", scan.skipped)
                    } else {
                        String::new()
                    };
                    self.note(format!("{prefix}{}", self.clock()));
                    self.update_model(|m| m.replace(scan.items), true);
                    self.schedule_updates();
                    if let Some(result) = report {
                        self.show_comparison(result);
                    }
                }
                Event::Baseline(result) => {
                    self.worker_done();
                    self.baseline_finished(result);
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
                Event::Paths(id, paths) => self.receive_paths(id, paths),
                Event::Estimate(id, value) => self.receive_estimate(id, value),
                Event::GameFolder(id, entry, path) => {
                    self.resolving_game.set(false);
                    self.actions();
                    if self.idle()
                        && self.entry().as_ref() == Some(&entry)
                        && unsafe { IsWindowEnabled(self.hwnd) } != 0
                    {
                        self.show_installation(id, &entry, path.as_deref());
                    }
                }
                Event::Update(message) => self.update_event(message),
                Event::WaitingForChildren => {
                    self.queue.borrow_mut().wait_for_children();
                    self.note(self.queue.borrow().progress());
                }
                Event::Finished(outcome) => {
                    self.queue.borrow_mut().complete(outcome);
                    self.next_uninstall();
                }
                Event::Matches(mode, result, receipt) => {
                    self.worker_done();
                    self.review_scan(mode, result, receipt);
                }
                Event::Activity(message) => {
                    self.worker_done();
                    self.activity_event(*message);
                }
                _ => {}
            }
        }
    }

    pub(super) fn idle(&self) -> bool {
        !self.scanning.get() && !self.running.get() && !self.confirming.get()
    }
    pub(super) fn actions(&self) {
        self.sync_motion();
        let count = self.selection_count();
        let entry = self.entry();
        let idle = self.idle();
        let stop = self.running.get() && self.queue.borrow().can_stop();
        let (removable, can_scan) = if count > 1 {
            let m = self.model.borrow();
            let mut any = false;
            let mut uninstall = false;
            for i in self.indices() {
                if let Some(item) = m.row(i)
                    && !item.data.component
                {
                    any = true;
                    if item.issue.is_none() {
                        uninstall = true;
                        break;
                    }
                }
            }
            (uninstall, any)
        } else {
            (
                entry.is_some() && self.issue().is_none(),
                entry.as_ref().is_some_and(|e| !e.component),
            )
        };
        let previewable = idle
            && !self.sidebar.awaiting_refresh.get()
            && entry.as_ref().is_some_and(|e| !e.component);
        if !previewable {
            self.cancel_preview_delay();
        }
        self.sync_preview(previewable && !self.preview_deferred.get());
        let bar = self.layout.get().status;
        unsafe {
            InvalidateRect(self.hwnd, &bar, 0);
        }
        for (id, on) in [
            (
                DETAILS,
                idle && entry.is_some() && !self.resolving_game.get(),
            ),
            (PATHS, previewable),
            (UNINSTALL, stop || idle && removable),
            (SCAN, idle && can_scan),
            (
                FORCE,
                idle && entry.as_ref().is_some_and(cleanup::supports_force),
            ),
            (
                FOLDER,
                idle && !self.resolving_game.get()
                    && entry.as_ref().is_some_and(native::has_folder_candidate),
            ),
            (REFRESH, idle),
            (COMPARE, idle),
            (LEDGER, idle),
            (RECOVER, idle),
            (RECEIPTS, idle),
            (LOOKUP, idle),
            (LOOKUP_PATH, idle),
            (SELECT_ALL, !self.model.borrow().visible.is_empty()),
        ] {
            unsafe {
                let button = self.button(id);
                if !on && GetFocus() == button {
                    self.focus_content();
                }
                EnableWindow(button, on as i32);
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
    pub(super) fn results(&self, title: &str, hint: &str, rows: Vec<(String, String)>) {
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
    pub(super) fn worker_done(&self) {
        self.running.set(false);
        self.applying.set(false);
        self.note(self.clock());
        self.actions();
    }
    pub(super) fn work(
        &self,
        label: &str,
        writing: bool,
        task: impl FnOnce() -> Event + Send + 'static,
    ) {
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
    fn scan_catalog(&self, mode: cleanup::Mode) -> Arc<Vec<Entry>> {
        if mode == cleanup::Mode::After {
            self.last_catalog.borrow().clone()
        } else {
            self.catalog_snapshot()
        }
    }
    fn scan(&self, entries: Vec<Entry>, mode: cleanup::Mode) {
        let receipt = receipts::Receipt::for_scan(mode, &entries);
        self.scan_with_receipt(entries, mode, receipt);
    }
    fn scan_with_receipt(
        &self,
        entries: Vec<Entry>,
        mode: cleanup::Mode,
        receipt: Option<receipts::Receipt>,
    ) {
        if entries.is_empty() {
            return;
        }
        let before = self.scan_catalog(mode);
        self.work(
            "正在检查软件目录和注册表…",
            false,
            move || Event::Matches(mode, cleanup::scan(&entries, mode, &before), receipt),
        );
    }
    fn review_scan(
        &self,
        mode: cleanup::Mode,
        result: cleanup::Scan,
        receipt: Option<receipts::Receipt>,
    ) {
        use cleanup::Mode::*;
        let count = result.items.len() + result.shared.len();
        let skipped = if result.skipped > 0 {
            format!(" 已跳过 {} 项。", result.skipped)
        } else {
            String::new()
        };
        let (rows, selectable) = self.scan_rows(&result, mode);
        if mode == After
            && selectable == 0
            && let Some(mut receipt) = receipt
        {
            receipt.scan(&result, &self.keep.borrow(), &[], false);
            self.save_receipt(receipt);
            return;
        }
        if count == 0 {
            let text = format!(
                "已检查可访问的专属目录和软件注册表项。共享目录、系统路径和不确定的匹配会被跳过。{skipped}"
            );
            native::notice(self.hwnd, "未找到可处理的匹配项", &text, false);
            return;
        }
        let (title, hint, primary) = match mode {
            Preview => (
                "卸载预检",
                "勾选要保留的路径。仅影响卸载狐本次运行期间的隔离操作，厂商卸载器仍可能删除数据。请先备份重要文件。",
                "清理时保留",
            ),
            After => (
                "卸载后残留",
                "勾选需要隔离的项目。灰色项会跳过。请核对个人设置和用户数据，隔离后可在恢复中心撤销。",
                "隔离所选",
            ),
            Force => (
                "强制卸载",
                "不运行原卸载器。请先退出软件，勾选专属目录或卸载登记。仅隔离登记不会移除程序文件。",
                "继续强制卸载",
            ),
        };
        let primary = (selectable > 0).then_some(primary);
        let hint = if selectable == 0 {
            "没有可选项。选择一行查看原因，已保留的路径可在菜单的「本次保留清单」中管理。"
        } else {
            hint
        };
        let pick = self.review(
            &format!("{title}   ·   {count} 项   ·   可选 {selectable} 项"),
            &format!("{hint}{skipped}"),
            rows,
            primary,
            false,
        );
        let selected = pick.map_or_else(Vec::new, |choice| choice.indices);
        let chosen: Vec<_> = selected
            .iter()
            .filter_map(|&idx| result.items.get(idx).cloned())
            .collect();
        if mode == Preview {
            if !chosen.is_empty() {
                self.add_kept(chosen.iter().filter_map(cleanup::Candidate::keep_path));
            }
            return;
        }
        let Some(mut receipt) = receipt else { return };
        let confirmed = if chosen.is_empty() {
            false
        } else {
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
            native::approve(self.hwnd, &title, message, action)
        };
        if !confirmed && mode == Force {
            return; // No vendor uninstall and no confirmed isolation.
        }
        let keep = self.keep.borrow().clone();
        receipt.scan(&result, &keep, &selected, !confirmed);
        if confirmed {
            let before = self.scan_catalog(mode);
            let store = self.history.clone();
            self.sidebar.awaiting_refresh.set(true);
            self.work("正在隔离所选项目…", true, move || {
                receipt.isolation(cleanup::isolate(chosen, mode, &keep, &before));
                activity::record(&store, receipt)
            });
        } else {
            self.save_receipt(receipt);
        }
    }

    fn choose_batch(&self, entries: &[Entry]) -> Option<Vec<Entry>> {
        let mut enabled = 0;
        let overlaps = self.uninstall_overlaps(entries);
        let rows = entries
            .iter()
            .zip(&overlaps)
            .map(|(e, shared)| {
                let mut title = format!(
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
                if !shared.is_empty() {
                    title = format!("路径重叠   ·   {title}");
                }
                review::Row::choice(
                    title,
                    format!(
                        "\"{}\" {}{}",
                        p.file.display(),
                        p.args,
                        self.caution(shared)
                    ),
                    true,
                )
            })
            .collect();
        let hint = if !self.keep.borrow().paths().is_empty() {
            "保留清单仅约束卸载狐，厂商卸载器仍可能删除数据。请核对命令和重叠路径，取消或结果不明确时停止。"
        } else if overlaps.iter().any(|s| !s.is_empty()) {
            "部分目录也被其他软件引用。点「仅查看」或用 ↑↓ 核对重叠路径和命令。取消或结果不明确时停止。"
        } else {
            "请核对每个卸载程序的路径和参数。按列表顺序逐个启动，取消、失败或无法确认结果时停止。灰色项将跳过。"
        };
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
                let shared = self.uninstall_overlaps(&entries);
                let yes = native::confirm(self.hwnd, e, &plan, &self.caution(&shared[0]));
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
        let mut queue = batch::Queue::new(chosen.clone());
        if chosen.len() != entries.len() {
            let included: HashSet<_> = chosen.iter().map(|e| &e.source).collect();
            for entry in entries.iter().filter(|e| !included.contains(&e.source)) {
                queue.exclude(
                    entry,
                    command::unavailable(entry).unwrap_or("确认时未勾选，未执行。"),
                );
            }
        }
        self.queue.replace(queue);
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
        let result = (|| -> Result<(), batch::Outcome> {
            // The modal loop and each external uninstaller can both change later entries.
            if !registry::unchanged(&entry) {
                return Err(batch::Outcome::Failed(
                    "卸载登记发生变化，请刷新后重新核对。".into(),
                ));
            }
            let plan = command::plan(&entry).map_err(|e| batch::Outcome::Failed(e.into()))?;
            let msi = plan.file.ends_with("msiexec.exe");
            let Some(child) = native::start(self.hwnd, &plan).map_err(batch::Outcome::Failed)?
            else {
                return Err(batch::Outcome::Unverified("Windows 未返回卸载进程句柄。"));
            };
            let tx = self.tx.clone();
            let hwnd = self.hwnd as isize;
            thread::Builder::new()
                .name("uninstaller".into())
                .spawn(move || {
                    let exit = child.wait(|| {
                        notify(&tx, hwnd, Event::WaitingForChildren);
                    });
                    let result = batch::check_exit(&entry, exit, msi);
                    notify(&tx, hwnd, Event::Finished(result));
                })
                .map_err(|_| batch::Outcome::Unverified("已启动卸载程序，但无法等候进程退出。"))?;
            Ok(())
        })();
        if let Err(outcome) = result {
            self.queue.borrow_mut().complete(outcome);
            self.finish_queue();
        }
    }
    fn finish_queue(&self) {
        let mut queue = self.queue.take();
        queue.finalize();
        self.sidebar.awaiting_refresh.set(true);
        self.worker_done();
        let n = queue.removed.len();
        let receipt = receipts::Receipt::from_queue(&queue);
        if n > 0 || !queue.deferred.is_empty() {
            // Refresh is disabled throughout the queue. Retain the original
            // catalog even when F5 replaces the live list before a rescan.
            self.last_catalog.replace(self.catalog_snapshot());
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
            self.scan_with_receipt(queue.removed, cleanup::Mode::After, Some(receipt));
        } else {
            self.save_receipt(receipt)
        }
    }

    fn motion_menu(&self) -> Menu {
        let menu = Menu::new();
        for (id, label, choice) in [
            (MOTION_SYSTEM, "跟随 Windows", None),
            (MOTION_ON, "始终开启", Some(true)),
            (MOTION_OFF, "关闭", Some(false)),
        ] {
            menu.add(
                id,
                label,
                if choice == self.motion_preference.get() {
                    MF_CHECKED
                } else {
                    0
                },
            );
        }
        menu
    }

    fn options(&self) {
        let menu = Menu::new();
        let idle = if self.idle() { 0 } else { MF_GRAYED };
        menu.add(LEDGER, "空间账本…\tCtrl+S", idle);
        menu.add(LOOKUP, "路径反查…\tCtrl+L", idle);
        menu.add(RECEIPTS, "卸载回执…\tCtrl+H", idle);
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
        menu.add(COMPARE, "安装对比…\tCtrl+D", idle);
        menu.add(CLEAR_COMPARISON, "清除安装对比记录…", idle);
        menu.add(CLEAR_RECEIPTS, "清除卸载回执…", idle);
        menu.line();
        menu.add(
            KEEP_LIST,
            &format!("本次保留清单（{}）…", self.keep.borrow().paths().len()),
            if self.idle() { 0 } else { MF_GRAYED },
        );
        menu.add(
            PATHS,
            "选中时预览关联路径\tCtrl+I",
            if self.sidebar.collapsed.get() {
                0
            } else {
                MF_CHECKED
            },
        );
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
        let motion = if self.motion.enabled() {
            "界面动画（开）"
        } else {
            "界面动画（关）"
        };
        menu.submenu(motion, self.motion_menu());
        menu.line();
        menu.add(SYSTEM, "显示系统组件（只读）", flags);
        menu.add(SETTINGS, "在 Windows 设置中管理应用…", 0);
        if !self.access.elevated {
            menu.add(
                ELEVATE,
                "打开管理员窗口…",
                if self.can_elevate() { 0 } else { MF_GRAYED },
            );
        }
        menu.add(
            PROMPT_ADMIN,
            "启动时请求管理员权限",
            if self.access.prompt.get() {
                MF_CHECKED
            } else {
                0
            },
        );
        menu.line();
        menu.add(
            CHECK_UPDATE,
            &self.updates.label(),
            if self.idle() && self.updates.can_check() {
                0
            } else {
                MF_GRAYED
            },
        );
        menu.add(
            CHANGELOG,
            "更新日志…",
            if self.idle() { 0 } else { MF_GRAYED },
        );
        menu.add(
            AUTO_UPDATE,
            "启动后检查更新",
            if self.updates.automatic.get() {
                MF_CHECKED
            } else {
                0
            },
        );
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
            let mut at = p;
            unsafe {
                ScreenToClient(self.list, &mut at);
            }
            let Some(row) = self.hit_row(at) else { return };
            if !self.selected_row(row) {
                self.select(Some(row));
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
        add(LEDGER, "所选软件的空间账本…\tCtrl+S");
        menu.line();
        add(SCAN, "卸载预检…");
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
            AUTO_UPDATE => self.toggle_update_check(),
            CHECK_UPDATE if self.idle() && self.updates.can_check() => self.check_updates(),
            CHANGELOG if self.idle() => self.open_changelog(),
            KEEP_PATH if self.idle() => self.toggle_keep(),
            LOOKUP if self.idle() => self.open_lookup(self.query_path().map(Ok)),
            LOOKUP_PATH if self.idle() => {
                if let Some(path) = self.selected_folder() {
                    self.open_lookup(Some(Ok(path)));
                }
            }
            KEEP_LIST if self.idle() => self.manage_kept(),
            PATHS | HIDE_PATHS => {
                let waiting = self.cancel_preview_delay();
                self.sidebar
                    .collapsed
                    .set(id == HIDE_PATHS || !waiting && !self.sidebar.collapsed.get());
                self.actions();
            }
            COMPARE if self.idle() => self.refresh_list(true),
            LEDGER if self.idle() => self.open_ledger(),
            CLEAR_COMPARISON if self.idle() => self.clear_comparison(),
            REFRESH => self.refresh_list(self.compare_next.get()),
            SELECT_ALL => self.select_all(true),
            THEME => self.choose_theme(Some(!theme::dark())),
            FOLLOW => self.choose_theme(None),
            MOTION_SYSTEM => self.choose_motion(None),
            MOTION_ON => self.choose_motion(Some(true)),
            MOTION_OFF => self.choose_motion(Some(false)),
            PROMPT_ADMIN => self.toggle_admin_prompt(),
            ELEVATE => self.open_admin_window(),
            RECOVER | RECEIPTS if self.idle() => self.open_activity(id == RECOVER),
            CLEAR_RECEIPTS if self.idle() => self.clear_receipts(),
            RESCAN => {
                let entries = self.last_removed.borrow().clone();
                self.scan(entries, cleanup::Mode::After);
            }
            SCAN if self.idle() => {
                let mut entries = self.entries();
                entries.retain(|e| !e.component);
                self.scan(entries, cleanup::Mode::Preview);
            }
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
            DETAILS | FOLDER if self.idle() => self.request_installation(id),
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
                "卸载狐  ·  Windows 桌面软件卸载工具\n\nCtrl + F　搜索软件\nCtrl + L　路径反查，也可直接拖入文件或文件夹\nCtrl + I　关联路径预览\nCtrl + S　空间账本，统计所选软件或当前列表\nCtrl + D　安装对比\nCtrl + H　卸载回执\nEsc　　　清空搜索或取消选择\nF5　　　 刷新列表\nEnter　　查看所选软件详情\nDelete　 打开卸载确认\nCtrl + A　全选当前列表\n空格　　 切换当前行选择\n\n再点已选行可取消。勾选多项或用 Ctrl、Shift 多选。「卸载预检」可添加本次保留项，仅影响卸载狐的隔离操作。隔离项可从恢复中心撤销。系统组件只供查看。",
                false,
            ),
            _ => {}
        }
    }
}
