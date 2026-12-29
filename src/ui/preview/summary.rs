//! A snapshot of the visible list or current batch. No filesystem work and
//! no list traversal during paint, including the frames of a manual toggle.
use super::*;

#[derive(Default, PartialEq)]
pub(super) struct Summary {
    heading: &'static str,
    title: String,
    detail: String,
    section: &'static str,
    rows: Vec<(String, String)>,
    largest: Option<(String, String)>,
    selected: usize,
}

fn known_size(count: usize, known: usize, kib: u64, estimated: bool) -> String {
    if known == 0 {
        return "暂无大小信息".into();
    }
    let prefix = if estimated { "≈" } else { "" };
    let mut label = format!("已知大小  {prefix}{}", catalog::size(Some(kib)));
    if count > known {
        label.push_str(&format!("  ·  {} 项未知", count - known));
    }
    label
}

impl Summary {
    pub(super) fn new(ui: &Ui, selected: &[usize]) -> Self {
        let m = ui.model.borrow();
        let mut data = Self {
            heading: "应用概览",
            ..Self::default()
        };
        let count = selected.len();
        if ui.scanning.get() || ui.sidebar.awaiting_refresh.get() {
            data.title = "正在刷新应用列表…".into();
        } else if m.visible.is_empty() {
            data.title = "当前列表为空".into();
        } else if count == 0 {
            data.title = format!("{} 个应用", m.visible.len());
            data.detail = known_size(
                m.visible.len(),
                m.known_sizes,
                m.total_kib,
                m.estimated_sizes > 0,
            );
            data.section = "最近安装";
            let mut recent = Vec::<&catalog::Item>::with_capacity(4);
            let mut largest = None;
            for &i in &m.visible {
                let item = &m.items[i];
                if !item.data.date.is_empty() {
                    let at = recent.partition_point(|a| a.data.date >= item.data.date);
                    if at < 3 {
                        recent.insert(at, item);
                        recent.truncate(3);
                    }
                }
                if let Some(bytes) = item.size_bytes()
                    && largest.is_none_or(|(max, _)| bytes > max)
                {
                    largest = Some((bytes, item));
                }
            }
            data.rows = recent
                .into_iter()
                .map(|i| (i.data.name.clone(), i.data.date.clone()))
                .collect();
            data.largest = largest.map(|(_, i)| (i.data.name.clone(), i.amount.clone()));
        } else if count == 1 {
            // A read-only component or a suspended preview has no path actions.
            data.heading = "应用信息";
            if let Some(item) = m.row(selected[0]) {
                data.title = item.data.name.clone();
                data.detail = if item.data.component {
                    "系统组件，仅供查看".into()
                } else {
                    "路径预览已暂停".into()
                };
            }
        } else {
            data.heading = "多选概览";
            data.title = format!("已选 {count} 个应用");
            data.section = "所选应用";
            data.selected = count;
            let (mut bytes, mut known, mut estimated) = (0u128, 0, false);
            for item in selected.iter().filter_map(|&row| m.row(row)) {
                if let Some(size) = item.size_bytes() {
                    bytes = bytes.saturating_add(size);
                    known += 1;
                    estimated |= item.data.kib.is_none();
                }
                if data.rows.len() < 8 {
                    data.rows
                        .push((item.data.name.clone(), item.amount.clone()));
                }
            }
            let kib = u64::try_from(bytes.div_ceil(1024)).unwrap_or(u64::MAX);
            data.detail = known_size(count, known, kib, estimated);
        }
        data
    }

    pub(super) fn draw(&self, ui: &Ui, c: &Canvas, f: &Fonts) {
        let s = ui.scale.get();
        let px = |v| s.px(v);
        let l = ui.preview_layout();
        let p = l.panel;
        let x = p.left + px(16);
        let w = p.right - x - px(16);
        let top = l.list.top;
        let ink = |color| Ink::blend(WHITE, color, ui.motion.paths());
        c.fill(
            rect(p.left, p.top, 1, p.bottom - p.top),
            Ink::blend(WHITE, LINE, ui.motion.panel()),
        );
        c.text(
            self.heading,
            rect(x, p.top, w - px(30), top - p.top),
            &f.bold,
            Ink::blend(PALE, TEXT, ui.motion.panel()),
            DT_LEFT,
        );
        c.text(
            &self.title,
            rect(x, top + px(13), w, px(30)),
            &f.heading,
            ink(TEXT),
            DT_LEFT,
        );
        c.text(
            &self.detail,
            rect(x, top + px(45), w, px(23)),
            &f.regular,
            ink(SOFT),
            DT_LEFT,
        );
        let dense = p.bottom - top < px(340);
        let row = px(if dense { 28 } else { 36 });
        let section = |caption: &str, y| {
            c.fill(rect(x, y, w, 1), ink(LINE));
            c.text(
                caption,
                rect(x, y + px(5), w, row),
                &f.bold,
                ink(SOFT),
                DT_LEFT,
            );
            y + row + px(5)
        };
        let line = |(name, value): &(String, String), y| {
            let right = c.width(value, &f.small).min(w / 2);
            c.text(
                name,
                rect(x, y, w - right - px(10), row),
                &f.regular,
                ink(TEXT),
                DT_LEFT,
            );
            c.text(
                value,
                rect(x + w - right, y, right, row),
                &f.small,
                ink(MUTED),
                DT_RIGHT,
            );
        };
        let mut y = top + px(81);
        if !self.rows.is_empty() && y + 2 * row + px(5) <= p.bottom {
            y = section(self.section, y);
            let slots = ((p.bottom - y) / row) as usize;
            let limit = if self.selected > slots {
                slots.saturating_sub(1)
            } else {
                slots
            };
            let shown = self.rows.len().min(limit);
            for item in &self.rows[..shown] {
                line(item, y);
                y += row;
            }
            if self.selected > shown && y + row <= p.bottom {
                c.text(
                    &format!("另有 {} 个应用", self.selected - shown),
                    rect(x, y, w, row),
                    &f.small,
                    ink(MUTED),
                    DT_LEFT,
                );
            }
            y += px(12);
        }
        if let Some(largest) = &self.largest
            && y + 2 * row + px(5) <= p.bottom
        {
            line(largest, section("占用最大", y));
        }
    }
}

#[test]
fn summary_follows_filter_batch_and_estimates_without_starting_lookups() {
    let ui = Ui::new().unwrap();
    let side = &ui.sidebar;
    ui.update_model(|m| m.replace(crate::ui::tests::examples()), false);
    {
        let summary = side.summary.borrow();
        let list = summary.as_ref().unwrap();
        assert_eq!(list.rows[0].0, "Atlas Studio");
        assert_eq!(list.largest.as_ref().unwrap().0, "Echo Studio");
        assert!(list.detail.contains("1 项未知"));
    }
    ui.toggle(1);
    assert!(side.summary.borrow().is_none());
    ui.toggle(7);
    {
        let summary = side.summary.borrow();
        let batch = summary.as_ref().unwrap();
        assert_eq!(batch.selected, 2);
        assert_eq!(batch.rows[1].0, "Harbor Mail");
        assert!(batch.detail.contains("64 MB") && batch.detail.contains("1 项未知"));
    }
    ui.update_model(
        |m| {
            m.items[7].set_estimate(1024 * 1024);
            m.rebuild();
        },
        true,
    );
    assert!(
        side.summary
            .borrow()
            .as_ref()
            .unwrap()
            .detail
            .contains("≈65 MB")
    );
    ui.update_model(
        |m| {
            m.query = "harbor".into();
            m.rebuild();
        },
        false,
    );
    let summary = side.summary.borrow();
    let filtered = summary.as_ref().unwrap();
    assert_eq!(filtered.rows.len(), 1);
    assert_eq!(filtered.largest.as_ref().unwrap().0, "Harbor Mail");
    assert!(!side.scheduled.get() && side.worker.borrow().is_none());
    drop(summary);
    unsafe { DestroyWindow(ui.hwnd) };
}
