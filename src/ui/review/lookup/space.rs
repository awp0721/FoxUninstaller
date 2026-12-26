//! Read-only checks for one highlighted folder. A measurement never uses the
//! set of checked rows and never enables or submits a recovery action.
use super::*;

fn size_label(size: Option<cleanup::Estimate>) -> String {
    match size {
        Some(s) if s.complete => format!("目录估算　≈{}", catalog::byte_size(s.bytes)),
        Some(s) => format!("已统计 {}（不完整）", catalog::byte_size(s.bytes)),
        None => "无法估算目录大小".into(),
    }
}

impl Dialog {
    fn space_text(&self, text: &str) {
        let edit = self.get(INFO);
        let text = text.replace('\n', "\r\n");
        unsafe {
            SetWindowTextW(edit, wide(&text).as_ptr());
        }
        send(edit, EM_SETSEL, 0, 0);
        send(edit, EM_SCROLLCARET, 0, 0);
    }

    fn measuring(&self, working: bool) {
        let button = self.get(MEASURE);
        unsafe {
            if working && GetFocus() == button {
                SetFocus(self.get(ROWS));
            }
            EnableWindow(button, (!working) as i32);
            SetWindowTextW(
                button,
                if working {
                    w!("估算中…")
                } else {
                    w!("估算占用")
                },
            );
        }
        invalidate(button);
    }

    pub(in crate::ui::review) fn reset_measure(&self, index: usize) {
        let enabled = self
            .rows
            .borrow()
            .get(index)
            .is_some_and(|r| matches!(&r.route, Some(Route::Recovery(_))));
        if self.view == View::Recovery || self.is_isolation() {
            self.lookup
                .as_ref()
                .unwrap()
                .version
                .fetch_add(1, Ordering::Relaxed);
        }
        self.measuring(false);
        show(self.get(MEASURE), enabled);
    }

    pub(in crate::ui::review) fn measure_folder(&self) {
        if unsafe { IsWindowEnabled(self.get(MEASURE)) } == 0 {
            return;
        }
        let i = send(self.get(ROWS), LB_GETCURSEL, 0, 0) as usize;
        let Some(Route::Recovery(record)) = self.rows.borrow().get(i).and_then(|r| r.route.clone())
        else {
            return;
        };
        let detail = record.detail();
        if self
            .lookup
            .as_ref()
            .unwrap()
            .submit(self.hwnd, Request::Measure(record))
        {
            self.measuring(true);
            self.space_text(&format!("正在核对隔离目录并估算大小…\n\n原位置　{detail}"));
        } else {
            self.measure_error("无法开始估算，请关闭窗口后重试。");
        }
    }

    pub(super) fn measure_error(&self, why: &str) {
        self.measuring(false);
        let i = send(self.get(ROWS), LB_GETCURSEL, 0, 0) as usize;
        let text = match self.rows.borrow().get(i).and_then(|r| r.route.as_ref()) {
            Some(Route::Recovery(record)) => format!("{why}\n原位置　{}", record.detail()),
            _ => why.into(),
        };
        self.space_text(&text);
    }

    pub(super) fn show_space(&self, item: Isolation, size: Option<cleanup::Estimate>) {
        let i = send(self.get(ROWS), LB_GETCURSEL, 0, 0) as usize;
        if !matches!(
            self.rows.borrow().get(i).and_then(|r| r.route.as_ref()),
            Some(Route::Recovery(record)) if **record == item.record
        ) {
            return;
        }
        self.measuring(false);
        let summary = size_label(size);
        let body = if self.view == View::Lookup {
            let (_, rows) = isolated(item);
            format!(
                "{summary}　·　逻辑大小，实际释放空间可能不同\n\n{}",
                rows[0].change_lines().2
            )
        } else {
            let status = match item.occupied {
                Some(true) => "原位置已占用，恢复不会覆盖",
                Some(false) => "原位置当前空闲",
                None => "无法核实原位置",
            };
            format!(
                "{summary}　·　逻辑大小，实际释放空间可能不同\n{status}\n原位置　{}\n隔离目录　{}",
                item.record.detail(),
                item.folder.display()
            )
        };
        self.space_text(&body);
    }
}
