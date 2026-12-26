//! Network requests stay off the UI thread. Only the short local replacement
//! prevents closing, and it starts after an explicit download confirmation.
use super::*;
use crate::update::{self, CURRENT, Release};
use std::{path::PathBuf, thread};

pub(super) const TIMER: usize = 41;
const AUTO: *const u16 = w!("CheckUpdates");

#[derive(Default)]
pub(super) struct State {
    initialized: Cell<bool>,
    pub(super) automatic: Cell<bool>,
    silent: Cell<bool>,
    available: RefCell<Option<String>>,
    pub(super) installed: Cell<bool>,
}

impl State {
    pub(super) fn has_update(&self) -> bool {
        self.available.borrow().is_some()
    }
    pub(super) fn can_check(&self) -> bool {
        !self.silent.get() && !self.installed.get()
    }
    pub(super) fn label(&self) -> String {
        if self.installed.get() {
            "已更新，下次启动生效".into()
        } else if self.silent.get() {
            "正在检查更新…".into()
        } else if let Some(tag) = self.available.borrow().as_ref() {
            format!("发现新版 {tag}…")
        } else {
            format!("检查更新…\t{CURRENT}")
        }
    }
}

pub(super) enum Message {
    Silent(Option<String>),
    Check(Result<Release, String>),
    History(Result<Vec<Release>, String>),
    Progress(usize),
    Downloaded(Result<update::Download, String>),
    Installed(Result<PathBuf, String>),
}

pub(super) fn rows(releases: &[Release], latest: Option<&str>) -> Vec<review::Row> {
    releases
        .iter()
        .map(|r| {
            let title = if r.tag == CURRENT {
                format!("{}   ·   当前版本", r.tag)
            } else if Some(r.tag.as_str()) == latest {
                format!("{}   ·   最新正式版", r.tag)
            } else {
                r.tag.clone()
            };
            review::Row::info(title, format!("{}\n{}", r.date, r.summary))
        })
        .collect()
}

impl Ui {
    pub(super) fn schedule_updates(&self) {
        if self.updates.initialized.replace(true) {
            return;
        }
        // The initial catalog is already displayed. Tests and --check never start a request.
        if !cfg!(test) && theme::number(theme::APP, AUTO) == Some(1) {
            self.updates.automatic.set(true);
            unsafe {
                SetTimer(self.hwnd, TIMER, 3500, None);
            }
        }
    }

    pub(super) fn toggle_update_check(&self) {
        use windows_sys::Win32::System::Registry::*;
        let on = !self.updates.automatic.get();
        if !cfg!(test) {
            let rc = unsafe {
                if on {
                    RegSetKeyValueW(
                        HKEY_CURRENT_USER,
                        theme::APP,
                        AUTO,
                        REG_DWORD,
                        std::ptr::from_ref(&1u32).cast(),
                        4,
                    )
                } else {
                    RegDeleteKeyValueW(HKEY_CURRENT_USER, theme::APP, AUTO)
                }
            };
            if rc != ERROR_SUCCESS && (on || rc != ERROR_FILE_NOT_FOUND) {
                native::notice(
                    self.hwnd,
                    "无法保存更新设置",
                    "未更改启动检查设置。仍可从菜单手动检查更新。",
                    true,
                );
                return;
            }
        }
        self.updates.automatic.set(on);
        if !on {
            unsafe {
                KillTimer(self.hwnd, TIMER);
            }
        }
        if self.idle() {
            self.note(
                if on {
                    "下次启动后将检查 GitHub 更新，仅提示，不自动下载"
                } else {
                    "已关闭启动后检查更新"
                }
                .into(),
            );
        }
    }

    pub(super) fn background_update(&self) {
        if !self.updates.automatic.get() || !self.updates.can_check() || !self.idle() {
            return;
        }
        let tx = self.tx.clone();
        let hwnd = self.hwnd as isize;
        self.updates.silent.set(true);
        if thread::Builder::new()
            .name("update-check".into())
            .spawn(move || {
                let tag = update::latest().ok().filter(Release::newer).map(|r| r.tag);
                actions::notify(&tx, hwnd, Event::Update(Message::Silent(tag)));
            })
            .is_err()
        {
            self.updates.silent.set(false);
        }
    }

    fn suggest(&self, tag: Option<String>) {
        self.updates.available.replace(tag);
        invalidate(self.button(MENU));
    }

    pub(super) fn check_updates(&self) {
        unsafe {
            KillTimer(self.hwnd, TIMER);
        }
        self.work("正在从 GitHub 检查更新…", false, || {
            Event::Update(Message::Check(update::latest()))
        });
    }

    pub(super) fn open_changelog(&self) {
        self.work("正在从 GitHub 获取更新日志…", false, || {
            Event::Update(Message::History(update::history()))
        });
    }

    pub(super) fn update_event(&self, message: Message) {
        match message {
            Message::Silent(tag) => {
                self.updates.silent.set(false);
                if self.updates.automatic.get() && !self.updates.installed.get() {
                    if self.idle()
                        && let Some(v) = &tag
                    {
                        self.note(format!("发现新版 {v}，点击右上角菜单查看"));
                    }
                    self.suggest(tag);
                }
            }
            Message::Progress(percent) => {
                self.note(format!("正在下载更新   ·   {percent}%"));
            }
            Message::Check(result) => {
                self.worker_done();
                match result {
                    Ok(latest) => self.review_update(latest),
                    Err(e) => self.show_log(Err(e)),
                }
            }
            Message::History(result) => {
                self.worker_done();
                self.show_log(result);
            }
            Message::Downloaded(result) => {
                self.worker_done();
                match result {
                    Ok(download) => self.work("正在校验并替换程序…", true, move || {
                        Event::Update(Message::Installed(download.install()))
                    }),
                    Err(e) => native::notice(self.hwnd, "更新下载失败", &e, true),
                }
            }
            Message::Installed(result) => {
                self.worker_done();
                match result {
                    Err(e) => native::notice(self.hwnd, "未能完成更新", &e, true),
                    Ok(backup) => {
                        self.updates.installed.set(true);
                        self.suggest(None);
                        self.note("更新完成，下次启动生效".into());
                        native::notice(
                            self.hwnd,
                            "更新完成，下次启动生效",
                            &format!(
                                "关闭当前窗口后，重新打开原位置的 EXE 即可使用新版。\n\n旧版已备份到\n{}\n\n确认新版正常后可自行删除备份。",
                                backup.display()
                            ),
                            false,
                        );
                    }
                }
            }
        }
    }

    fn show_log(&self, result: Result<Vec<Release>, String>) {
        let (title, hint, history) = match result {
            Ok(releases) => (
                "更新日志",
                format!(
                    "当前版本 {CURRENT}   ·   来自 GitHub Releases 和本地记录。选择版本查看更新说明。"
                ),
                releases,
            ),
            Err(e) => (
                "无法获取在线版本",
                format!("{e} 以下为内置更新日志，可稍后从菜单重试。"),
                Vec::new(),
            ),
        };
        let releases = update::with_local(history);
        self.release_history(title, &hint, rows(&releases, None), None);
    }

    fn review_update(&self, latest: Release) {
        let tag = latest.tag.clone();
        self.suggest(latest.newer().then(|| tag.clone()));
        let size = latest.size();
        let (title, hint) = if let Some(bytes) = size {
            (
                format!("发现新版本 {tag}"),
                format!(
                    "当前版本 {CURRENT}   ·   Windows x64   ·   {}   ·   来自 GitHub Releases。下载前会再次确认。",
                    catalog::byte_size(bytes as u64)
                ),
            )
        } else if latest.newer() {
            (
                format!("发现新版本 {tag}"),
                format!("当前版本 {CURRENT}。最新发布缺少可验证的 EXE 附件，暂时无法更新。"),
            )
        } else if tag == CURRENT {
            (
                "已是最新版本".into(),
                format!("当前版本 {CURRENT}   ·   已核对 GitHub 最新正式版。"),
            )
        } else {
            (
                "当前版本较新".into(),
                format!("正在运行 {CURRENT}，GitHub 最新正式版为 {tag}。不会降级。"),
            )
        };
        let mut releases = update::with_local(vec![latest]);
        let action = size.map(|_| "下载更新");
        if self.release_history(&title, &hint, rows(&releases, Some(&tag)), action)
            && let Some(size) = size
            && releases.first().is_some_and(|r| r.tag == tag)
        {
            let release = releases.remove(0);
            self.confirming.set(true);
            self.actions();
            let ok = native::approve(
                self.hwnd,
                &format!("下载并更新到 {tag}？"),
                &format!(
                    "来源　github.com/awp0721/FoxUninstaller\n文件　FoxUninstaller.exe（{}）\n\n将核对 GitHub 提供的 SHA-256 和程序版本，保留旧版备份后替换当前 EXE。新版将在下次启动时生效。",
                    catalog::byte_size(size as u64)
                ),
                "下载并更新",
            );
            self.confirming.set(false);
            self.actions();
            if ok {
                let tx = self.tx.clone();
                let hwnd = self.hwnd as isize;
                self.work("正在下载更新…", false, move || {
                    let mut last = 0;
                    let result = release.download(|received| {
                        let percent = received * 100 / size;
                        if percent != last {
                            last = percent;
                            actions::notify(&tx, hwnd, Event::Update(Message::Progress(percent)));
                        }
                    });
                    Event::Update(Message::Downloaded(result))
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn startup_is_opt_in_and_silent_checks_never_install() {
        let ui = Ui::new().unwrap();
        ui.schedule_updates();
        ui.background_update();
        assert!(ui.updates.can_check() && !ui.running.get() && !ui.updates.automatic.get());
        ui.toggle_update_check();
        ui.update_event(Message::Silent(Some("v1.0.0".into())));
        assert!(ui.updates.has_update() && !ui.running.get());
        ui.toggle_update_check();
        ui.suggest(None);
        ui.update_event(Message::Silent(Some("v1.0.1".into())));
        assert!(!ui.updates.has_update());
        ui.show_log(Err("离线测试".into()));
        assert!(ui.idle());
        unsafe {
            DestroyWindow(ui.hwnd);
        }
    }
}
