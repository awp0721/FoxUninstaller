use super::*;

pub(super) const PROGRAM: u32 = ACCENT;
pub(super) const RELATED: u32 = rgb(0x236c62);

pub(super) struct Layout {
    pub split: i32,
    pub rows: i32,
    pub info: i32,
    pub footer: i32,
    pub app_height: i32,
    pub folder_height: i32,
    pub controls: [RECT; IDS.len()],
}

impl Layout {
    fn trend_height(&self, s: Scale) -> i32 {
        let h = self.footer - self.info;
        if h < s.px(76) {
            0
        } else {
            (h - s.px(56)).min(s.px(86))
        }
    }

    pub fn new(s: Scale, w: i32, h: i32) -> Self {
        let p = |n| s.px(n);
        let tight = w < p(702);
        let small = h < p(470);
        let margin = p(if tight { 10 } else { 20 });
        let right = w - margin;
        let split = w * 53 / 100;
        let rows = p(if small { 144 } else { 172 });
        let footer = h - p(if small { 74 } else { 86 });
        let detail_top = footer
            - ((footer - rows) * 41 / 100)
                .clamp(p(82), p(160))
                .min((footer - rows - p(63)).max(0));
        // Native list boxes scroll by item. Fit a whole number of rows, so
        // the footer and the details panel never cut through the last line.
        let fit = |available: i32, ideal: i32| {
            let count = ((available + p(ideal) / 2) / p(ideal))
                .min(available / p(54))
                .max(1);
            let height = (available / count).max(1);
            (height, height * count)
        };
        let (app_height, app_space) = fit(footer - rows, 63);
        let (folder_height, folder_space) = fit(detail_top - rows, 60);
        let info = rows + folder_space;
        let wbtn = p(if tight { 78 } else { 96 });
        let gap = p(8);
        let bottom_w = ((w - 2 * margin - 5 * gap) / 6).min(wbtn);
        let tab_w = ((right - wbtn - split - p(9)) / 3).min(p(82));
        let bottom = h - p(if small { 42 } else { 49 });
        let bar_h = p(32);
        let controls = IDS.map(|id| match id {
            DRIVE => rect(right - 3 * wbtn - 2 * gap, p(14), wbtn, bar_h),
            CROSS => rect(right - 2 * wbtn - gap, p(14), wbtn, bar_h),
            AGAIN => rect(right - wbtn, p(14), wbtn, bar_h),
            SIZE => rect(margin - p(5), rows - p(38), p(76), p(38)),
            GROWTH => rect(margin + p(73), rows - p(38), p(76), p(38)),
            LEADERS => rect(margin + p(153), rows - p(34), p(90), p(28)),
            APPS => rect(0, rows, split, app_space),
            ROOTS | CHILDREN | TREND => {
                let index = (id - ROOTS) as i32;
                rect(split + p(5) + index * tab_w, rows - p(38), tab_w, p(38))
            }
            FOLDERS => rect(split + 1, rows, w - split - 1, (info - rows).max(1)),
            INFO => rect(
                split + p(17),
                info + p(11),
                w - split - p(23),
                (footer - info - p(17)).max(1),
            ),
            FIND => rect(right - wbtn, rows - p(34), wbtn, p(28)),
            RECORD => rect(margin, bottom, bottom_w, bar_h),
            PERIOD => rect(margin + bottom_w + gap, bottom, bottom_w, bar_h),
            FORGET => rect(margin + 2 * (bottom_w + gap), bottom, bottom_w, bar_h),
            LOCATE => rect(right - 3 * bottom_w - 2 * gap, bottom, bottom_w, bar_h),
            CHECK => rect(right - 2 * bottom_w - gap, bottom, bottom_w, bar_h),
            CLOSE => rect(right - bottom_w, bottom, bottom_w, bar_h),
            _ => unreachable!(),
        });
        Self {
            split,
            rows,
            info,
            footer,
            app_height,
            folder_height,
            controls,
        }
    }
}

pub(super) fn change_ink(change: i128) -> u32 {
    if change > 0 {
        PROGRAM
    } else if change < 0 {
        RELATED
    } else {
        MUTED
    }
}

pub(super) fn stacked(c: &Canvas, r: RECT, value: model::Amount, maximum: u64) {
    let width = r.right - r.left;
    if width < 1 {
        return;
    }
    c.fill(r, LINE);
    if maximum == 0 {
        return;
    }
    let x = |v: u64| {
        r.left
            + (v as f64 / maximum as f64 * width as f64)
                .round()
                .clamp(0.0, width as f64) as i32
    };
    let mut split = x(value.program);
    let end = x(value.total().unwrap_or(0));
    if value.program > 0 && split == r.left && end > r.left {
        split += 1
    }
    if split > r.left {
        c.fill(RECT { right: split, ..r }, PROGRAM)
    }
    if end > split {
        c.fill(
            RECT {
                left: split,
                right: end,
                ..r
            },
            RELATED,
        )
    }
}

impl Window {
    pub(super) fn label(&self, id: u32) -> String {
        let m = self.model.borrow();
        match id {
            DRIVE => {
                return m
                    .filter
                    .drive
                    .map_or_else(|| "全部磁盘".into(), |d| format!("{d} 盘"));
            }
            CROSS => "仅跨盘",
            AGAIN if self.phase.get().running() => "停止统计",
            AGAIN => "重新统计",
            SIZE => "按占用",
            GROWTH => "按增长",
            LEADERS => "子目录榜",
            APPS => "软件空间排行",
            FOLDERS => "空间明细",
            ROOTS => "目录",
            CHILDREN => "子目录",
            TREND => "趋势",
            PERIOD => match &m.period {
                Period::Last => "对比上次",
                Period::Days(days) => return format!("近 {days} 天"),
                Period::Saved(_) => "指定记录",
            },
            INFO => "",
            RECORD if m.saved() => "已记录",
            RECORD => "记录本次",
            FORGET => "清除记录",
            FIND if m.tab == Tab::Trend => "设为对比",
            FIND => "反查目录",
            LOCATE => "定位软件",
            CHECK => "卸载预检",
            CLOSE => "关闭",
            _ => "",
        }
        .into()
    }

    pub(super) fn height(&self, id: u32) -> i32 {
        self.scale.get().px(if id == APPS { 63 } else { 60 })
    }

    pub(super) fn rescale(&self, s: Scale) {
        self.scale.set(s);
        let fonts = Fonts::new(s);
        for id in [APPS, FOLDERS, INFO] {
            send(self.get(id), WM_SETFONT, fonts.regular.handle() as usize, 0);
        }
        self.fonts.replace(fonts);
        self.layout();
    }

    pub(super) fn layout(&self) {
        let r = client(self.hwnd);
        let layout = Layout::new(self.scale.get(), r.right, r.bottom);
        let trend = self.model.borrow().tab == Tab::Trend;
        for (id, mut bounds) in IDS.into_iter().zip(layout.controls) {
            if id == INFO && trend {
                bounds.top += layout.trend_height(self.scale.get());
            }
            let control = self.get(id);
            if !control.is_null() {
                place(control, bounds);
                if matches!(id, APPS | FOLDERS) {
                    let height = if id == APPS {
                        layout.app_height
                    } else {
                        layout.folder_height
                    };
                    send(control, LB_SETITEMHEIGHT, 0, height as isize);
                }
                invalidate(control);
            }
        }
        self.info_scroll();
        invalidate(self.hwnd);
    }

    pub(super) fn info_scroll(&self) {
        let edit = self.get(INFO);
        if edit.is_null() {
            return;
        }
        let mut area = RECT::default();
        send(edit, EM_GETRECT, 0, &mut area as *mut _ as isize);
        let lines = send(edit, EM_GETLINECOUNT, 0, 0);
        unsafe {
            let dc = GetDC(edit);
            if dc.is_null() {
                return;
            }
            let font = SelectObject(dc, self.fonts.borrow().regular.handle());
            let mut metrics = TEXTMETRICW::default();
            let ok = GetTextMetricsW(dc, &mut metrics);
            SelectObject(dc, font);
            ReleaseDC(edit, dc);
            if ok != 0 {
                let needed = lines * metrics.tmHeight as isize > (area.bottom - area.top) as isize;
                ShowScrollBar(edit, SB_VERT, needed as i32);
            }
        }
    }

    fn progress(&self, m: &Model) -> String {
        let total = self.indices.len();
        match self.phase.get() {
            Phase::Waiting => "准备统计…".into(),
            Phase::Discovering(n) => format!("核对目录  {n} / {total}"),
            Phase::Measuring { index, visited } => {
                let count = if visited > 0 {
                    format!("已检查 {visited} 项   ·   ")
                } else {
                    String::new()
                };
                format!(
                    "正在统计  {} / {total}   ·   {count}{}",
                    (m.rows.len() + 1).min(total),
                    field(&self.all[index].name)
                )
            }
            Phase::Stopped => format!(
                "已停止   ·   已完成 {} / {total} 项，结果未保存",
                m.rows.len()
            ),
            Phase::TimedOut => format!(
                "已达时间上限   ·   已完成 {} / {total} 项，可缩小范围重试",
                m.rows.len()
            ),
            Phase::Failed => "无法完成统计，请重新统计或关闭后重试".into(),
            Phase::Done if total == 0 => "主列表没有可统计的普通桌面软件".into(),
            Phase::Done => format!(
                "统计于 {}   ·   完整目录的逻辑大小，不代表可释放空间",
                m.time.get(11..).unwrap_or("—")
            ),
        }
    }

    fn trend_chart(&self, c: &Canvas, r: RECT, m: &Model, fonts: &Fonts) {
        let p = |n| self.scale.get().px(n);
        let compact = r.bottom - r.top < p(46);
        let base = r.bottom - p(if compact { 5 } else { 21 });
        let width = r.right - r.left;
        let height = base - r.top;
        let max = m
            .panel
            .iter()
            .filter_map(|d| d.bytes)
            .max()
            .unwrap_or(0)
            .max(1);
        let n = m.panel.len() as i32;
        let step = width / n;
        let bar = (step * 2 / 3).clamp(1, p(30));
        let selected = self.selection(FOLDERS);
        c.fill(rect(r.left, base, width, 1), LINE);
        for (i, d) in m.panel.iter().enumerate() {
            let x = r.right - (2 * i as i32 + 1) * width / (2 * n) - bar / 2;
            let h = match d.bytes {
                Some(b) => ((b as f64 / max as f64 * height as f64).round() as i32).max(p(2)),
                None => p(2),
            };
            let ink = if d.bytes.is_none() {
                FAINT
            } else if Some(i) == selected {
                PROGRAM
            } else {
                RELATED
            };
            c.fill(rect(x, base - h, bar, h), ink);
        }
        if compact {
            return;
        }
        let dates = |d: &Detail| d.title.get(5..16).unwrap_or("统计中").to_owned();
        if n > 1 {
            c.text(
                &dates(&m.panel[n as usize - 1]),
                rect(r.left, base + 1, width / 2, p(20)),
                &fonts.small,
                MUTED,
                DT_LEFT,
            );
        }
        c.text(
            &format!("{} 本次", dates(&m.panel[0])),
            rect(r.left + width / 2, base + 1, width / 2, p(20)),
            &fonts.small,
            MUTED,
            DT_RIGHT,
        );
    }

    pub(super) fn background(&self, dc: HDC) {
        let c = Canvas::new(dc);
        let m = self.model.borrow();
        let view = &m.view;
        let s = self.scale.get();
        let p = |n| s.px(n);
        let f = self.fonts.borrow();
        let area = client(self.hwnd);
        let (w, h) = (area.right, area.bottom);
        let l = Layout::new(s, w, h);
        let pad = p(if w < p(702) { 10 } else { 20 });
        let amount = view.amount;
        let compact = h < p(470);
        let summary_h = l.rows - p(96);
        let start = p(56);
        c.fill(area, WHITE);
        let tile = rect(pad, p(14), p(32), p(32));
        c.round(tile, p(12), WARM, WARM);
        for (i, n) in [8, 17, 12].into_iter().enumerate() {
            c.round(
                rect(
                    tile.left + p(7 + i as i32 * 7),
                    tile.bottom - p(n + 7),
                    p(4),
                    p(n),
                ),
                p(3),
                ACCENT,
                ACCENT,
            );
        }
        c.text(
            "空间账本",
            rect(pad + p(43), p(9), p(85), p(41)),
            &f.heading,
            TEXT,
            DT_LEFT,
        );
        let scope = if self.selected_only {
            "已选软件"
        } else {
            "当前列表"
        };
        let caption = format!("{scope}   ·   {} 项", self.indices.len());
        c.text(
            &caption,
            rect(
                pad + p(137),
                p(11),
                l.controls[0].left - pad - p(146),
                p(39),
            ),
            &f.regular,
            MUTED,
            DT_LEFT,
        );
        let total = amount.total().map(byte_size).unwrap_or_else(|| "—".into());
        let edge = if w < p(690) { p(120) } else { p(167) };
        let panel = rect(pad, start, w - pad * 2, summary_h);
        c.round(panel, p(15), PALE, LINE);
        let center = start + summary_h / 2;
        let art_left = panel.left + edge;
        let art_w = panel.right - edge - art_left;
        let tx = panel.left + p(15);
        let rx = panel.right - p(15);
        let cap = if compact { 0 } else { p(10) };
        if !compact {
            c.text(
                "目录合计",
                rect(tx, center - p(25), edge - p(25), p(20)),
                &f.small,
                MUTED,
                DT_LEFT,
            );
        }
        c.text(
            &total,
            rect(tx, center + cap - p(17), edge - p(21), p(34)),
            &f.title,
            TEXT,
            DT_LEFT,
        );
        stacked(
            &c,
            rect(art_left, center - p(13), art_w, p(7)),
            amount,
            amount.total().unwrap_or(0),
        );
        for (i, (label, n, color)) in [
            ("程序目录", amount.program, PROGRAM),
            ("同名数据", amount.related, RELATED),
        ]
        .into_iter()
        .enumerate()
        {
            let text = if (i == 0 && amount.program_count == 0)
                || (i == 1 && amount.counted == amount.program_count)
            {
                "—".into()
            } else {
                byte_size(n)
            };
            let label = if art_w < p(274) {
                format!("{} {text}", if i == 0 { "程序" } else { "数据" })
            } else {
                format!("{label}  {text}")
            };
            let x = if i == 0 {
                art_left
            } else {
                (art_left + art_w - p(14) - c.width(&label, &f.small)).max(art_left + art_w / 2)
            };
            c.round(rect(x, center + p(8), p(8), p(8)), p(5), color, color);
            c.text(
                &label,
                rect(x + p(14), center, art_w / 2 - p(10), p(24)),
                &f.small,
                SOFT,
                DT_LEFT,
            );
        }
        let (caption, value, ink) = if m.old().is_some() {
            (
                format!("可比目录  {} / {}", amount.comparable, amount.counted),
                amount
                    .delta()
                    .map(delta_text)
                    .unwrap_or_else(|| "暂无可比".into()),
                change_ink(amount.change),
            )
        } else {
            (
                "已计入软件".into(),
                format!("{} / {} 项", view.counted_apps, view.lines.len()),
                TEXT,
            )
        };
        if !compact {
            c.text(
                &caption,
                rect(rx - edge + p(22), center - p(25), edge - p(22), p(20)),
                &f.small,
                MUTED,
                DT_RIGHT,
            );
        }
        c.text(
            &value,
            rect(rx - edge + p(22), center + cap - p(16), edge - p(22), p(32)),
            &f.heading,
            ink,
            DT_RIGHT,
        );

        let count = if m.old().is_some() {
            format!("计入 {} / {} 项", view.counted_apps, view.lines.len())
        } else if self.phase.get().running() {
            format!("已统计 {} 项", m.rows.len())
        } else {
            format!("{} 个目录", amount.counted)
        };
        c.text(
            &count,
            rect(pad + p(246), l.rows - p(39), l.split - pad - p(259), p(39)),
            &f.small,
            MUTED,
            DT_RIGHT,
        );
        let selected = self.selected_row().and_then(|i| m.rows.get(i));
        c.fill(rect(0, l.rows - 1, w, 1), LINE);
        c.fill(rect(l.split, l.rows, 1, l.footer - l.rows), LINE);
        if view.lines.is_empty() {
            let (heading, hint) = if self.phase.get().running() {
                ("正在核对本地目录", "统计结果会陆续显示")
            } else if self.indices.is_empty() {
                ("没有可统计的软件", "请检查搜索词或所选项目")
            } else if m.filter.cross || m.filter.drive.is_some() {
                ("当前条件下没有项目", "试试全部磁盘或关闭「仅跨盘」")
            } else {
                ("没有已完成的统计", "点击「重新统计」再试一次")
            };
            let y = (l.rows + l.footer) / 2;
            c.text(
                heading,
                rect(pad, y - p(28), l.split - 2 * pad, p(28)),
                &f.bold,
                TEXT,
                DT_CENTER,
            );
            c.text(
                hint,
                rect(pad, y, l.split - 2 * pad, p(26)),
                &f.regular,
                MUTED,
                DT_CENTER,
            );
        }
        if self.selection(FOLDERS).is_none() {
            let caption = if selected.is_some() && m.tab == Tab::Children {
                "没有可展示的一级子目录"
            } else if selected.is_some() && m.tab == Tab::Trend {
                "没有可用于对比的完整目录"
            } else if selected.is_some() {
                "没有可展示的目录"
            } else {
                "选择软件查看目录明细"
            };
            c.text(
                caption,
                rect(l.split + p(8), l.rows, w - l.split - p(16), l.info - l.rows),
                &f.regular,
                MUTED,
                DT_CENTER,
            );
        }
        c.fill(
            rect(l.split + 1, l.info, w - l.split - 1, l.footer - l.info),
            PALE,
        );
        c.fill(rect(l.split + 1, l.info, w - l.split - 1, 1), LINE);
        if m.tab == Tab::Trend && l.trend_height(s) > 0 && !m.panel.is_empty() {
            let chart = rect(
                l.split + p(17),
                l.info + p(10),
                w - l.split - p(36),
                l.trend_height(s),
            );
            self.trend_chart(&c, chart, &m, &f);
        }
        c.fill(rect(0, l.footer, w, 1), LINE);
        if self.phase.get().running() {
            let units = match self.phase.get() {
                Phase::Discovering(count) => count,
                _ => self.indices.len() + 4 * m.rows.len(),
            };
            let progress = (units * w as usize / (5 * self.indices.len()).max(1)) as i32;
            c.fill(rect(0, l.footer, progress.max(p(3)), p(2)), ACCENT);
        }
        let record = if let Some(error) = &m.load_error {
            error.clone()
        } else if m.outdated() {
            "已有更新的记录，按 F5 重新统计".to_owned()
        } else if let Some(old) = m.old() {
            format!("{} 次记录   ·   对比 {}", m.history.records.len(), old.time)
        } else if m.saved() {
            "本次已记录，按 F5 重新统计后可对比".to_owned()
        } else {
            "记录本次，下次可对比增长".to_owned()
        };
        let right_w = (w / 3).min(c.width(&record, &f.small) + p(8));
        let line_y = l.footer + p(if compact { 2 } else { 5 });
        c.text(
            &self.progress(&m),
            rect(pad, line_y, w - 2 * pad - right_w - p(10), p(25)),
            &f.small,
            SOFT,
            DT_LEFT,
        );
        c.text(
            &record,
            rect(w - pad - right_w, line_y, right_w, p(25)),
            &f.small,
            if m.load_error.is_some() {
                ACCENT
            } else {
                MUTED
            },
            DT_RIGHT,
        );
    }
}
