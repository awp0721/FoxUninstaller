//! Read-only two-pane reports. A row can link to a live app or a verified journal.
//! Text labels never participate in deciding whether a row is actionable.
use super::*;

impl Row {
    pub(super) fn change_lines(&self) -> (&str, &str, &str) {
        let mut parts = self.detail.splitn(3, '\n');
        let kind = parts.next().unwrap_or_default().trim_end();
        let brief = parts.next().unwrap_or_default().trim_end();
        (kind, brief, parts.next().unwrap_or(brief))
    }
}

impl Dialog {
    pub(super) fn has_targets(&self) -> bool {
        self.rows.borrow().iter().any(|row| row.locatable)
    }

    pub(super) fn change_target(&self) -> Option<usize> {
        self.view.link_label()?;
        let index = send(self.get(ROWS), LB_GETCURSEL, 0, 0) as usize;
        self.rows.borrow().get(index)?.locatable.then_some(index)
    }

    fn change_panes(&self, r: RECT) -> (RECT, RECT) {
        let p = |n| self.scale.get().px(n);
        let proportion = if matches!(self.view, View::Receipts(_)) {
            35
        } else {
            38
        };
        let width = (r.right * proportion / 100).clamp(p(205), p(360));
        let list = rect(p(21), p(95), width, (r.bottom - p(166)).max(1));
        let x = list.right + p(14);
        let detail = rect(
            x,
            list.top,
            (r.right - x - p(21)).max(1),
            list.bottom - list.top,
        );
        (list, detail)
    }

    pub(super) fn layout_changes(&self, r: RECT) {
        let p = |n| self.scale.get().px(n);
        let (list, detail) = self.change_panes(r);
        place(self.get(ROWS), inset(list, 1, 1));
        let mut body = inset(detail, p(16), p(14));
        body.top = (detail.top + p(62)).min(body.bottom - 1);
        place(self.get(INFO), body);
        let x = r.right - p(22 + 85 + 10);
        let y = r.bottom - p(54);
        let left = x - p(126);
        if self.view.link_label().is_some() {
            place(self.get(LOCATE), rect(left, y, p(126), p(35)));
        }
        if self.view == View::Lookup {
            self.layout_query(r);
        }
        let record = if self.view == View::Lookup || self.has_targets() {
            left - p(126)
        } else {
            x - p(116)
        };
        place(self.get(ACCEPT), rect(record, y, p(116), p(35)));
        if self.view == View::Lookup {
            place(self.get(MEASURE), rect(record, y, p(116), p(35)));
        }
    }

    // Draw from the right so long application names do not hide the type of change.
    fn change_badge(&self, c: &Canvas, f: &Fonts, kind: &str, area: RECT) -> i32 {
        let p = |n| self.scale.get().px(n);
        let (bg, ink) = match kind {
            "确认缺失" | "新增" | "常规卸载" | "文件引用" | "安装位置" | "已核验" => {
                (rgb(0xe2f4f1), rgb(0x236c62))
            }
            "软件" | "仅后检出" | "版本变化" | "批量卸载" | "包含登记" | "卸载回执" => {
                (rgb(0xeae8fa), rgb(0x6155a3))
            }
            "总览" | "仍检出" | "信息变化" | "重新扫描" | "目录内" | "同目录" => {
                (rgb(0xe9f0ff), rgb(0x345da8))
            }
            "有变化" | "待核实" | "已移除" | "强制隔离" | "同名线索" | "需核对" => {
                (rgb(0xfcede6), rgb(0xb33b2c))
            }
            _ => (rgb(0xe9edf4), rgb(0x4a587a)),
        };
        let width = (c.width(kind, &f.small) + p(16)).clamp(p(42), p(78));
        let chip = rect(
            area.right - width,
            (area.top + area.bottom - p(22)) / 2,
            width,
            p(22),
        );
        c.round(chip, p(10), bg, bg);
        c.text(kind, chip, &f.small, ink, DT_CENTER);
        chip.left - p(8)
    }

    pub(super) fn change_background(&self, c: &Canvas, f: &Fonts, r: RECT) {
        let p = |n| self.scale.get().px(n);
        let (list, detail) = self.change_panes(r);
        c.round(list, p(6), WHITE, LINE);
        c.round(detail, p(12), PALE, LINE);
        let index = send(self.get(ROWS), LB_GETCURSEL, 0, 0) as usize;
        if let Some(row) = self.rows.borrow().get(index) {
            let mut x = r.right - p(22);
            for &(name, count) in row.metrics.iter().rev() {
                let text = format!("{name}  {count}");
                let width = c.width(&text, &f.regular) + p(22);
                if x - width < p(44) + c.width(&self.title, &f.heading) {
                    break;
                }
                let area = rect(x - width, p(15), width, p(27));
                let (bg, ink) = match name {
                    "待核实" | "未完成" => (rgb(0xfcede6), rgb(0xb33b2c)),
                    "已恢复" | "已保留" | "确认缺失" => (rgb(0xe2f4f1), rgb(0x236c62)),
                    "已隔离" | "有变化" => (WARM, ACCENT),
                    _ => (PALE, SOFT),
                };
                c.round(area, p(10), bg, bg);
                c.text(&text, area, &f.regular, ink, DT_CENTER);
                x -= width + p(8);
            }
            let mut header = inset(detail, p(16), 0);
            header.bottom = header.top + p(48);
            c.fill(
                rect(header.left, header.bottom, header.right - header.left, 1),
                LINE,
            );
            header.right = self.change_badge(c, f, row.change_lines().0, header);
            c.text(&row.title, header, &f.bold, TEXT, DT_LEFT);
        }
        let receipt = matches!(self.view, View::Receipts(_));
        let hint = if self.is_isolation() {
            "只查看此项，不自动勾选"
        } else if self.is_receipt_hit() {
            "回执仅反映当时的处理结果"
        } else if self.view == View::Lookup {
            if self.change_target().is_some() {
                "预检不会启动卸载器"
            } else {
                "仅读取线索，不改动文件"
            }
        } else if receipt && self.change_target().is_some() {
            "仅显示本次隔离项，恢复需确认"
        } else if receipt {
            "本次没有可关联的隔离项"
        } else if self.view == View::Tracking {
            "仅记录变化，不运行安装程序"
        } else if self.has_targets() && self.change_target().is_none() {
            "此项无法在当前列表中定位"
        } else {
            "右侧说明可选中复制"
        };
        c.text(
            hint,
            rect(p(22), r.bottom - p(54), r.right - p(403), p(35)),
            &f.small,
            MUTED,
            DT_LEFT,
        );
    }

    pub(super) fn draw_change(&self, c: &Canvas, f: &Fonts, row: &Row, r: RECT, state: u32) {
        let p = |n| self.scale.get().px(n);
        let selected = state & ODS_SELECTED != 0;
        if selected {
            c.fill(rect(r.left, r.top + p(11), p(3), p(45)), ACCENT);
        }
        let (kind, brief, _) = row.change_lines();
        let mut name = inset(r, p(13), 0);
        name.top += p(8);
        name.bottom = name.top + p(25);
        let width = name.right - name.left;
        let compact = matches!(self.view, View::Receipts(_)) && width < p(215);
        if !compact {
            name.right = self.change_badge(c, f, kind, name);
        }
        c.text(
            &row.title,
            name,
            &f.bold,
            if selected { ACCENT } else { TEXT },
            DT_LEFT,
        );
        let short;
        let brief = if compact
            && let Some((stamp, summary)) = brief.split_once("   ·   ")
            && let Some(time) = stamp.get(5..16)
        {
            short = format!("{time} · {summary}");
            short.as_str()
        } else {
            brief
        };
        c.text(
            brief,
            rect(name.left, r.top + p(35), width, p(22)),
            &f.small,
            SOFT,
            DT_LEFT,
        );
        c.fill(rect(name.left, r.bottom - 1, width, 1), LINE);
        if state & ODS_FOCUS != 0 && state & ODS_NOFOCUSRECT == 0 {
            c.focus(inset(r, p(4), p(3)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::tests::capture_window;

    use crate::ui::comparison::sample_view;

    #[test]
    fn tracking_history_is_read_only_and_separate_from_recording() {
        let ui = Ui::new().unwrap();
        ui.scale_controls(Scale(96));
        let mut rows = crate::ui::tracking::overview(&cleanup::tracking::Book::default());
        assert!(rows[0].detail.contains("开始追踪"));
        rows.insert(
            1,
            Row::change("测试安装".into(), "仅记录\n2 处变化\n明细".into(), true),
        );
        let d = Dialog::create(
            &ui,
            "智能安装追踪",
            "查看明细",
            rows,
            Some("开始追踪"),
            View::Tracking,
        )
        .unwrap();
        assert!(!d.has_checks() && d.selected().is_empty());
        assert_eq!(d.link_text(), "查看明细");
        d.command(LOCATE);
        d.command(PURGE);
        assert_eq!(d.result.get(), 0);
        send(d.get(ROWS), LB_SETCURSEL, 1, 0);
        d.command(LOCATE);
        assert_eq!(d.result.get(), LOCATE);
        assert_eq!(d.change_target(), Some(1));
        drop(d);
        let d = Dialog::create(
            &ui,
            "安装变化明细",
            "本次变化",
            vec![Row::info("测试".into(), "仅记录\n只读\n安装前后".into())],
            None,
            View::Analysis,
        )
        .unwrap();
        d.command(ACCEPT);
        d.command(PURGE);
        assert_eq!(d.result.get(), 0);
        drop(d);
        unsafe {
            DestroyWindow(ui.hwnd);
        }
    }

    #[test]
    fn receipt_navigation_never_checks_or_applies_recovery_items() {
        let ui = Ui::new().unwrap();
        ui.scale_controls(Scale(96));
        for (dark, tag) in [(false, "receipt"), (true, "receipt-dark")] {
            ui.choose_theme(Some(dark));
            let (hint, rows) = crate::ui::activity::sample_receipts();
            let d = Dialog::create(
                &ui,
                "卸载回执",
                &hint,
                rows,
                Some("复制回执"),
                View::Receipts(0),
            )
            .unwrap();
            let capture = |tag| {
                capture_window(
                    d.hwnd,
                    IDS.into_iter().chain([LOCATE]).map(|id| d.get(id)),
                    tag,
                )
            };
            capture(tag);
            assert!(!d.has_checks());
            assert_eq!(d.change_target(), Some(0));
            d.command(ACCEPT);
            assert_eq!(d.result.get(), 0);
            let mut end = 0u32;
            send(d.get(INFO), EM_GETSEL, 0, &mut end as *mut _ as isize);
            assert!(end > 80);
            send(d.get(ROWS), LB_SETCURSEL, 1, 0);
            d.update_detail();
            d.command(LOCATE);
            d.command(PURGE);
            assert_eq!(d.result.get(), 0);
            assert_eq!(unsafe { IsWindowEnabled(d.get(LOCATE)) }, 0);
            place(d.hwnd, rect(0, 0, 584, 406));
            d.layout();
            if !dark {
                capture("receipt-small");
            }
            place(d.hwnd, rect(0, 0, 1312, 936));
            d.rescale(Scale(144));
            send(d.get(ROWS), LB_SETCURSEL, 0, 0);
            d.update_detail();
            if dark {
                capture("receipt-dpi");
            }
            d.command(LOCATE);
            let choice = d.run(ui.hwnd).unwrap();
            assert_eq!(choice.link, Some(0));
            assert!(choice.indices.is_empty() && !choice.purge);
        }
        ui.choose_theme(Some(false));
        let d = Dialog::create(
            &ui,
            "恢复中心   ·   本次隔离 1 项   ·   Harbor Mail",
            "隔离项仍占用原磁盘空间。恢复不会覆盖同名文件。永久清理后无法撤销。",
            vec![Row::recovery(
                "注册表   ·   Harbor Mail   ·   2026-12-26 16:48:23".into(),
                r"HKCU\Software\Harbor Mail  [64 位]".into(),
                true,
            )],
            Some("恢复所选"),
            View::Recovery,
        )
        .unwrap();
        capture_window(
            d.hwnd,
            IDS.into_iter().chain([LOCATE]).map(|id| d.get(id)),
            "linked",
        );
        assert!(d.selected().is_empty());
        d.command(ACCEPT);
        d.command(PURGE);
        assert_eq!(d.result.get(), 0);
        d.command(LOCATE);
        let choice = d.run(ui.hwnd).unwrap();
        assert!(choice.indices.is_empty() && !choice.purge && choice.link == Some(0));
        drop(d);
        let (hint, rows) = crate::ui::activity::sample_receipts();
        let d = Dialog::create(
            &ui,
            "卸载回执",
            &hint,
            rows,
            Some("复制回执"),
            View::Receipts(2),
        )
        .unwrap();
        assert_eq!(send(d.get(ROWS), LB_GETCURSEL, 0, 0), 2);
        assert!(d.change_target().is_none());
        drop(d);
        unsafe {
            DestroyWindow(ui.hwnd);
        }
    }

    #[test]
    fn only_current_changes_can_be_located_and_record_is_explicit() {
        let ui = Ui::new().unwrap();
        ui.scale_controls(Scale(96));
        for (dark, tag) in [(false, "compare-light"), (true, "compare-dark")] {
            ui.choose_theme(Some(dark));
            let v = sample_view(true);
            let removed_text = v.rows[4].change_lines().2.replace('\n', "\r\n");
            let d =
                Dialog::create(&ui, &v.title, &v.hint, v.rows, v.record, View::Changes).unwrap();
            capture_window(
                d.hwnd,
                IDS.into_iter().chain([LOCATE]).map(|id| d.get(id)),
                tag,
            );
            assert!(!d.has_checks());
            assert_eq!(d.change_target(), Some(0));
            assert_ne!(unsafe { IsWindowEnabled(d.get(LOCATE)) }, 0);
            d.command(TOGGLE);
            d.command(PURGE);
            assert!(d.selected().is_empty());
            let select = |i| {
                send(d.get(ROWS), LB_SETCURSEL, i, 0);
                send(
                    d.hwnd,
                    WM_COMMAND,
                    (ROWS | (LBN_SELCHANGE << 16)) as usize,
                    d.get(ROWS) as isize,
                );
            };
            select(4);
            assert_eq!(d.change_target(), None);
            assert_eq!(unsafe { IsWindowEnabled(d.get(LOCATE)) }, 0);
            d.command(LOCATE);
            assert_eq!(d.result.get(), 0);
            assert_eq!(
                unsafe { GetWindowTextLengthW(d.get(INFO)) } as usize,
                removed_text.encode_utf16().count()
            );
            place(d.hwnd, rect(0, 0, 584, 406));
            d.layout();
            let body = client(d.get(INFO));
            assert!(body.right > 200 && body.bottom > 95);
            place(d.hwnd, rect(0, 0, 1120, 780));
            d.rescale(Scale(144));
            assert_eq!(
                send(d.get(ROWS), LB_GETITEMHEIGHT, 0, 0),
                Scale(144).px(67) as isize
            );
            select(2);
            assert_eq!(d.change_target(), Some(2));
            d.command(LOCATE);
            assert_eq!(d.result.get(), LOCATE);
        }
        ui.choose_theme(Some(false));
        for label in [None, Some("记录当前清单")] {
            let v = sample_view(false);
            let d = Dialog::create(&ui, &v.title, &v.hint, v.rows, label, View::Changes).unwrap();
            if label.is_some() {
                capture_window(d.hwnd, IDS.into_iter().map(|id| d.get(id)), "compare-start");
            }
            assert_eq!(
                unsafe { GetWindowLongW(d.get(LOCATE), GWL_STYLE) } as u32 & WS_VISIBLE,
                0
            );
            d.command(LOCATE);
            d.command(PURGE);
            assert_eq!(d.result.get(), 0);
            d.command(ACCEPT);
            assert_eq!(d.result.get(), if label.is_some() { ACCEPT } else { 0 });
        }
        assert_eq!(
            ui.change_review(
                "安装对比",
                "记录",
                sample_view(false).rows,
                Some("记录当前清单")
            ),
            None
        );
        assert!(!ui.confirming.get());
        unsafe {
            DestroyWindow(ui.hwnd);
        }
    }
}
