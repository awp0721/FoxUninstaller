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
    fn note(&self, message: String) {
        self.status.replace(message);
        invalidate(self.hwnd);
    }

    pub(super) fn refresh(&self) {
        if self.scanning.replace(true) {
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
                Event::Finished(exit, msi) => {
                    self.running.set(false);
                    self.actions();
                    self.refresh();
                    unsafe {
                        SetTimer(self.hwnd, 7, 3500, None);
                    }
                    match (exit, msi) {
                        (Some(1602), true) => native::notice(
                            self.hwnd,
                            "已取消卸载",
                            "Windows Installer 报告操作已取消。",
                            false,
                        ),
                        (Some(3010), true) => native::notice(
                            self.hwnd,
                            "需要重启",
                            "请保存工作，稍后自行重启电脑以完成此操作。",
                            false,
                        ),
                        (Some(0), _) | (None, _) => {}
                        (Some(code), _) => native::notice(
                            self.hwnd,
                            "卸载程序已退出",
                            &format!("返回代码 {code}。请检查软件列表以确认结果。"),
                            true,
                        ),
                    }
                }
                _ => {}
            }
        }
    }

    pub(super) fn actions(&self) {
        let entry = self.entry();
        let can_open = entry.as_ref().is_some_and(|e| e.location.is_some());
        let can_remove = entry.is_some()
            && self.issue().is_none()
            && !self.scanning.get()
            && !self.running.get()
            && !self.confirming.get();
        let bar = self.layout.get().status;
        unsafe {
            InvalidateRect(self.hwnd, &bar, 0);
        }
        for (id, on) in [
            (DETAILS, entry.is_some()),
            (UNINSTALL, can_remove),
            (FOLDER, can_open),
            (REFRESH, !self.scanning.get()),
        ] {
            unsafe {
                EnableWindow(self.button(id), on as i32);
            }
        }
    }

    fn uninstall(&self) {
        if self.running.get() || self.scanning.get() || self.confirming.get() {
            return;
        }
        let Some(entry) = self.entry() else { return };
        if self.issue().is_some() {
            self.handle_command(DETAILS);
            return;
        }
        let plan = match command::plan(&entry) {
            Ok(p) => p,
            Err(reason) => {
                native::notice(self.hwnd, "无法直接卸载", reason, true);
                return;
            }
        };
        if !command::local_drive(&plan.file) || !plan.file.is_file() {
            native::notice(
                self.hwnd,
                "找不到本地卸载程序",
                &format!(
                    "{}\n\n请按 F5 刷新，或通过 Windows 设置管理此软件。",
                    plan.file.display()
                ),
                true,
            );
            return;
        }
        self.confirming.set(true);
        self.actions();
        let confirmed = native::confirm(self.hwnd, &entry, &plan);
        self.confirming.set(false);
        self.actions();
        if !confirmed {
            return;
        }
        // A modal dialog pumps messages. Refuse if a concurrent refresh changed the identity.
        if self.entry().as_ref() != Some(&entry) || !registry::unchanged(&entry) {
            native::notice(
                self.hwnd,
                "软件信息发生变化",
                "此次操作已取消。刷新后请重新核对软件。",
                true,
            );
            self.refresh();
            return;
        }
        match native::start(self.hwnd, &plan) {
            Ok(Some(child)) => {
                let msi = plan.file.ends_with("msiexec.exe");
                let tx = self.tx.clone();
                let hwnd = self.hwnd as isize;
                self.running.set(true);
                self.actions();
                invalidate(self.hwnd);
                if thread::Builder::new()
                    .name("uninstaller".into())
                    .spawn(move || {
                        notify(&tx, hwnd, Event::Finished(child.wait(), msi));
                    })
                    .is_err()
                {
                    self.running.set(false);
                    self.actions();
                    self.note("已启动卸载程序，完成后按 F5 刷新".into());
                }
            }
            Ok(None) => {
                self.note("已请求卸载，完成后按 F5 刷新".into());
                unsafe {
                    SetTimer(self.hwnd, 7, 3500, None);
                }
            }
            Err(error) => native::notice(self.hwnd, "未能启动卸载", &error, true),
        }
    }

    fn options(&self) {
        let menu = Menu::new();
        let flags = if self.model.borrow().show_components {
            MF_CHECKED
        } else {
            0
        };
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
            self.select(Some(row as usize));
        }
        let Some(entry) = self.entry() else { return };
        let menu = Menu::new();
        menu.add(DETAILS, "软件详情\tEnter", 0);
        menu.add(
            FOLDER,
            "打开安装目录",
            if entry.location.is_some() {
                0
            } else {
                MF_GRAYED
            },
        );
        if self.issue().is_some() {
            menu.add(SETTINGS, "在 Windows 设置中管理应用…", 0);
        }
        menu.line();
        menu.add(
            UNINSTALL,
            "卸载…\tDel",
            if self.issue().is_some() || self.running.get() || self.scanning.get() {
                MF_GRAYED
            } else {
                0
            },
        );
        let cmd = menu.show(self.hwnd, p, false);
        if self.entry().as_ref() == Some(&entry) {
            self.handle_command(cmd);
        }
    }

    pub(super) fn handle_command(&self, id: u32) {
        match id {
            REFRESH => self.refresh(),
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
            DETAILS => {
                if let Some(entry) = self.entry() {
                    let mut body = entry.detail();
                    if let Some(reason) = self.issue() {
                        body = format!("仅供查看　{reason}\n\n{body}");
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
                "卸载狐  ·  Windows 桌面软件卸载工具\n\nCtrl + F　搜索软件\nEsc　　　清空搜索\nF5　　　 刷新列表\nEnter　　查看所选软件详情\nDelete　 确认卸载\n\n双击软件也可进入卸载确认。大小和日期来自安装程序登记的信息，可能不完整。系统组件只供查看。",
                false,
            ),
            _ => {}
        }
    }
}
