//! Read-only release history. The list selects the notes to read, never a package to install.
use super::*;

impl Row {
    // The first line holds the date or local source. Keep long notes out of
    // the native list's accessibility label and in the scrollable edit control.
    pub(super) fn release_date(&self) -> &str {
        self.detail
            .split_once('\n')
            .map_or("", |(s, _)| s.trim_end())
    }
    pub(super) fn release_notes(&self) -> &str {
        self.detail
            .split_once('\n')
            .map_or(&self.detail, |(_, s)| s)
    }
}

impl Dialog {
    fn release_panes(&self, r: RECT) -> (RECT, RECT) {
        let p = |n| self.scale.get().px(n);
        let left = (r.right / 3).clamp(p(174), p(218));
        let height = r.bottom - p(166);
        let versions = rect(p(21), p(95), left, height);
        let x = versions.right + p(14);
        let notes = rect(x, versions.top, r.right - p(21) - x, height);
        (versions, notes)
    }

    pub(super) fn layout_releases(&self, r: RECT) {
        let (versions, notes) = self.release_panes(r);
        let s = self.scale.get();
        place(self.get(ROWS), inset(versions, 1, 1));
        let mut body = inset(notes, s.px(16), s.px(14));
        body.top = notes.top + s.px(57);
        place(self.get(INFO), body);
    }

    pub(super) fn release_background(&self, c: &Canvas, f: &Fonts, r: RECT) {
        let p = |n| self.scale.get().px(n);
        let (versions, notes) = self.release_panes(r);
        c.round(versions, p(6), WHITE, LINE);
        c.round(notes, p(12), PALE, LINE);
        let index = send(self.get(ROWS), LB_GETCURSEL, 0, 0) as usize;
        if let Some(row) = self.rows.borrow().get(index) {
            let mut header = inset(notes, p(16), 0);
            header.bottom = header.top + p(44);
            c.fill(
                rect(header.left, header.bottom, header.right - header.left, 1),
                LINE,
            );
            if header.right - header.left >= p(270) {
                let date = rect(header.right - p(105), header.top, p(105), p(44));
                c.text(row.release_date(), date, &f.small, MUTED, DT_RIGHT);
                header.right = date.left - p(6);
            }
            c.text(&row.title, header, &f.bold, TEXT, DT_LEFT);
        }
        let hint = if self.primary.is_some() && index != 0 {
            "选择最新版本即可下载更新".into()
        } else {
            format!(
                "共 {} 个版本   ·   更新说明可复制",
                self.rows.borrow().len()
            )
        };
        c.text(
            &hint,
            rect(p(23), r.bottom - p(54), r.right - p(280), p(35)),
            &f.small,
            MUTED,
            DT_LEFT,
        );
    }

    pub(super) fn draw_release(&self, c: &Canvas, f: &Fonts, row: &Row, r: RECT, state: u32) {
        let p = |n| self.scale.get().px(n);
        let selected = state & ODS_SELECTED != 0;
        if selected {
            c.fill(rect(r.left, r.top + p(9), p(3), p(39)), ACCENT);
        }
        let x = r.left + p(14);
        let width = r.right - x - p(9);
        c.text(
            &row.title,
            rect(x, r.top + p(6), width, p(24)),
            &f.bold,
            if selected { ACCENT } else { TEXT },
            DT_LEFT,
        );
        c.text(
            row.release_date(),
            rect(x, r.top + p(29), width, p(21)),
            &f.small,
            SOFT,
            DT_LEFT,
        );
        c.fill(rect(x, r.bottom - 1, width, 1), LINE);
        if state & ODS_FOCUS != 0 && state & ODS_NOFOCUSRECT == 0 {
            c.focus(inset(r, p(4), p(3)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::tests::capture_window;

    fn examples() -> Vec<Row> {
        vec![
            Row::info(
                "v0.3.1   ·   最新版本".into(),
                "2026-12-26\n卸载前看清目录关联\n\n• 选中软件后，在侧栏查看安装目录、软件设置与大小估算。\n\n• 新增卸载预检。遇到多个软件共用的目录，可以查看引用该路径的软件。\n\n• 加入本次保留清单后，卸载狐会跳过该路径及其上下级。\n\n保留清单仅影响卸载狐的隔离操作。重要数据请提前备份。".into(),
            ),
            Row::info("v0.3.0   ·   当前版本".into(), "本地记录\n已安装版本的说明".into()),
            Row::info("v0.2.1".into(), "2026-10-18\n修复启动闪退".into()),
            Row::info("v0.2.0".into(), "2026-10-08\n新增恢复中心".into()),
        ]
    }

    #[test]
    fn history_navigation_never_selects_an_older_update() {
        let ui = Ui::new().unwrap();
        ui.scale_controls(Scale(96));
        for (dark, tag) in [(false, "update-light"), (true, "update-dark")] {
            ui.choose_theme(Some(dark));
            let d = Dialog::create(
                &ui,
                "发现新版本 v0.3.1",
                "当前版本 v0.3.0。更新来自 GitHub Releases，下载后会核对文件大小和 SHA-256。",
                examples(),
                Some("下载 v0.3.1"),
                View::Releases,
            )
            .unwrap();
            assert!(!d.has_checks());
            assert_ne!(unsafe { IsWindowEnabled(d.get(ACCEPT)) }, 0);
            capture_window(d.hwnd, IDS.into_iter().map(|id| d.get(id)), tag);
            d.command(TOGGLE);
            d.toggle(0);
            d.command(PURGE);
            assert!(d.selected().is_empty());
            assert_eq!(d.result.get(), 0);
            let select = |row| {
                send(d.get(ROWS), LB_SETCURSEL, row, 0);
                send(
                    d.hwnd,
                    WM_COMMAND,
                    (ROWS | (LBN_SELCHANGE << 16)) as usize,
                    d.get(ROWS) as isize,
                );
            };
            select(1);
            assert_eq!(unsafe { IsWindowEnabled(d.get(ACCEPT)) }, 0);
            assert_eq!(
                unsafe { GetWindowTextLengthW(d.get(INFO)) } as usize,
                "已安装版本的说明".encode_utf16().count()
            );
            d.command(ACCEPT);
            assert_eq!(d.result.get(), 0);
            place(d.hwnd, rect(0, 0, 584, 406));
            d.layout();
            let notes = client(d.get(INFO));
            assert!(notes.right > 220 && notes.bottom > 100);
            select(0);
            assert_eq!(d.result.get(), 0);
            d.command(ACCEPT);
            assert_eq!(d.result.get(), ACCEPT);
        }
        let d = Dialog::create(
            &ui,
            "更新日志",
            &format!(
                "当前版本 {}   ·   内置更新记录。选择版本查看更新说明。",
                crate::update::CURRENT
            ),
            crate::ui::updates::rows(&crate::update::with_local(Vec::new()), None),
            None,
            View::Releases,
        )
        .unwrap();
        capture_window(d.hwnd, IDS.into_iter().map(|id| d.get(id)), "update-log");
        d.command(ACCEPT);
        assert_eq!(d.result.get(), 0);
        assert!(d.run(ui.hwnd).is_none());
        drop(d);
        assert!(!ui.release_history("更新日志", "已是最新版本", examples(), None));
        assert!(!ui.confirming.get());
        unsafe {
            DestroyWindow(ui.hwnd);
        }
    }
}
