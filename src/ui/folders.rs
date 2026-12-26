//! User-requested directory and detail actions. Resolved paths never become
//! inputs to uninstall, isolation or recovery.
use super::*;

impl Ui {
    fn folder_error(&self, error: native::FolderError) {
        if error.access_denied() && self.can_elevate() {
            if native::approve(
                self.hwnd,
                "此目录需要更多权限",
                &format!("{error}\n\n可以打开独立的管理员窗口，重新选择该软件后再试。"),
                "请求管理员权限",
            ) {
                self.open_admin_window();
            }
        } else {
            native::notice(self.hwnd, "无法打开目录", &error.to_string(), true);
        }
    }

    pub(super) fn request_installation(&self, id: u32) {
        let Some(entry) = self.entry() else { return };
        if self.resolving_game.get() {
            return;
        }
        if !native::is_steam_game(&entry) {
            self.show_installation(id, &entry, None);
            return;
        }
        // A library may be on a sleeping drive. Never probe it at startup or
        // block the window while reading the app manifest.
        self.resolving_game.set(true);
        self.actions();
        let hwnd = self.hwnd as isize;
        let tx = self.tx.clone();
        if let Err(error) = std::thread::Builder::new()
            .name("steam-folder".into())
            .spawn(move || {
                let path = native::steam_install(&entry);
                actions::notify(&tx, hwnd, Event::GameFolder(id, Box::new(entry), path));
            })
        {
            self.resolving_game.set(false);
            self.actions();
            native::notice(self.hwnd, "无法核对游戏目录", &error.to_string(), true);
        }
    }

    pub(super) fn show_installation(
        &self,
        id: u32,
        entry: &Entry,
        steam: Option<&std::path::Path>,
    ) {
        if id == DETAILS {
            let mut body = entry.detail();
            if let Some(path) = steam
                && Some(path) != entry.location.as_deref()
            {
                body = format!("Steam 当前游戏目录\n{}\n\n{body}", path.display());
            }
            if let Some(reason) = self.issue() {
                body = format!("无法常规卸载　{reason}\n\n{body}");
            }
            native::notice(self.hwnd, &entry.name, &body, false);
        } else if let Some(path) = steam {
            match native::open_dir(self.hwnd, path) {
                Ok(()) => self.note("已按 Steam 安装清单打开游戏目录".into()),
                Err(e) => self.folder_error(e),
            }
        } else {
            self.open_folder(entry);
        }
    }

    fn open_folder(&self, entry: &Entry) {
        let reason = if let Some(path) = &entry.location {
            match native::open_dir(self.hwnd, path) {
                Ok(()) => return,
                Err(e) if e.can_fallback() => e.to_string(),
                Err(e) => return self.folder_error(e),
            }
        } else {
            "软件没有登记可用的本地安装目录。".to_owned()
        };
        let Some(folder) = native::folder_fallback(entry) else {
            native::notice(
                self.hwnd,
                "无法打开目录",
                &format!(
                    "{reason}\n\n未找到可确认的其他程序目录。请按 F5 刷新，或在「详情」中核对登记信息。"
                ),
                true,
            );
            return;
        };
        let body = format!(
            "{reason}\n\n「{}」登记的程序文件位于以下目录，请核对后再打开。\n\n{}\n\n只浏览此目录，不会更改安装登记或清理范围。",
            entry.name,
            folder.display()
        );
        if native::approve(self.hwnd, "打开程序文件所在目录？", &body, "打开此目录")
            && let Err(e) = native::open_dir(self.hwnd, &folder)
        {
            self.folder_error(e);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn a_late_game_folder_does_not_open_after_changing_selection() {
        let ui = Ui::new().unwrap();
        ui.sidebar.collapsed.set(true);
        ui.update_model(|m| m.replace(super::super::tests::examples()), false);
        ui.select(Some(1));
        let previous = ui.entry().unwrap();
        let dir = std::env::current_dir().unwrap();
        ui.resolving_game.set(true);
        ui.select(Some(2));
        ui.tx
            .send(Event::GameFolder(
                FOLDER,
                Box::new(previous),
                Some(dir.clone()),
            ))
            .unwrap();
        ui.dispatch();
        assert!(!ui.resolving_game.get());
        assert!(native::OPENED_FOLDER.take().is_none());
        send(ui.button(FOLDER), BM_CLICK, 0, 0);
        assert_eq!(native::OPENED_FOLDER.take(), Some(dir));
        unsafe { DestroyWindow(ui.hwnd) };
    }

    #[test]
    #[ignore = "Read-only local Steam game via FOX_TEST_STEAM_ID and FOX_TEST_STEAM_DIR. Shell call intercepted."]
    fn open_steam_game_button_routes_to_the_current_library() {
        let id: u32 = std::env::var("FOX_TEST_STEAM_ID").unwrap().parse().unwrap();
        let expected = std::env::var_os("FOX_TEST_STEAM_DIR").unwrap();
        let key = format!("Steam App {id}");
        let ui = Ui::new().unwrap();
        ui.sidebar.collapsed.set(true);
        ui.update_model(|m| m.replace(registry::enumerate().items), false);
        let row = {
            let m = ui.model.borrow();
            m.visible
                .iter()
                .position(|&i| m.items[i].data.source.key == key)
                .unwrap()
        };
        ui.select(Some(row));
        send(ui.button(FOLDER), BM_CLICK, 0, 0);
        let start = Instant::now();
        while ui.resolving_game.get() {
            ui.dispatch();
            assert!(start.elapsed() < Duration::from_secs(15));
            std::thread::sleep(Duration::from_millis(5));
        }
        let dir = native::OPENED_FOLDER
            .take()
            .expect("the shell would receive a directory");
        assert!(dir.as_os_str().eq_ignore_ascii_case(&expected));
        assert_eq!(ui.indices(), [row]);
        assert_ne!(unsafe { IsWindowEnabled(ui.button(FOLDER)) }, 0);
        unsafe { DestroyWindow(ui.hwnd) };
    }
}
