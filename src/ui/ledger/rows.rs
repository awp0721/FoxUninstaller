use super::draw::{PROGRAM, RELATED, change_ink, stacked};
use super::*;

impl Window {
    pub(super) fn draw(&self, d: &DRAWITEMSTRUCT) {
        let s = self.scale.get();
        let p = |n| s.px(n);
        let f = self.fonts.borrow();
        let r = d.rcItem;
        let c = Canvas::new(d.hDC);
        let m = self.model.borrow();
        let on = d.itemState & ODS_SELECTED != 0;
        let enabled = d.itemState & ODS_DISABLED == 0;
        let hot = self.hot.get() == d.CtlID && enabled;
        let label = self.label(d.CtlID);
        match d.CtlID {
            APPS | FOLDERS => {
                c.fill(r, if on { WARM } else { WHITE });
                if on {
                    c.round(
                        rect(r.left + p(4), r.top + p(10), p(3), r.bottom - r.top - p(20)),
                        p(3),
                        ACCENT,
                        ACCENT,
                    );
                }
                let index = d.itemID as usize;
                let right = r.right - p(16);
                let y = (r.top + r.bottom - self.height(d.CtlID)) / 2;
                if d.CtlID == APPS {
                    let Some(line) = m.view.lines.get(index) else {
                        return;
                    };
                    let row = &m.rows[line.row];
                    let name = field(&self.all[row.index].name);
                    let size = line
                        .amount
                        .total()
                        .map(byte_size)
                        .unwrap_or_else(|| "—".into());
                    let icon_x = p(19);
                    let icon_y = (r.top + r.bottom - p(26)) / 2;
                    let icon = current().and_then(|ui| {
                        ui.icons
                            .borrow()
                            .get(row.index)
                            .and_then(|i| i.as_ref().map(native::Icon::handle))
                    });
                    if let Some(icon) = icon {
                        c.icon(icon, icon_x, icon_y, p(26));
                    } else {
                        let color = [
                            (0xe9f0ff, 0x345da8),
                            (0xeae8fa, 0x6155a3),
                            (0xe2f4f1, 0x236c62),
                            (0xfdece1, 0x9e4c21),
                            (0xe9edf4, 0x4a587a),
                        ][row.index % 5];
                        let tile = rect(icon_x, icon_y, p(26), p(26));
                        c.round(tile, p(11), rgb(color.0), rgb(color.0));
                        c.text(
                            &name.chars().next().unwrap_or('?').to_string(),
                            tile,
                            &f.bold,
                            rgb(color.1),
                            DT_CENTER,
                        );
                    }
                    let x = icon_x + p(37);
                    let end = right - p(100);
                    c.text(
                        &name,
                        rect(x, y + p(7), end - x, p(24)),
                        &f.bold,
                        if line.amount.counted > 0 { TEXT } else { SOFT },
                        DT_LEFT,
                    );
                    c.text(
                        &size,
                        rect(end, y + p(7), right - end, p(24)),
                        &f.bold,
                        TEXT,
                        DT_RIGHT,
                    );
                    let meter = ((end - x) * 46 / 100).min(p(159));
                    let mut tx = x;
                    if line.amount.counted > 0 && meter >= p(56) {
                        stacked(&c, rect(x, y + p(41), meter, p(5)), line.amount, m.view.max);
                        tx += meter + p(10);
                    }
                    let delta = if m.old.is_some() {
                        line.amount
                            .delta()
                            .map(delta_text)
                            .unwrap_or_else(|| "—".into())
                    } else {
                        String::new()
                    };
                    let allowance = if delta.is_empty() {
                        0
                    } else {
                        c.width(&delta, &f.small) + p(9)
                    };
                    c.text(
                        &line.caption,
                        rect(tx, y + p(31), right - tx - allowance, p(24)),
                        &f.small,
                        MUTED,
                        DT_LEFT,
                    );
                    c.text(
                        &delta,
                        rect(right - allowance, y + p(31), allowance, p(24)),
                        &f.small,
                        change_ink(line.amount.change),
                        DT_RIGHT,
                    );
                } else {
                    let Some(line) = self.selection(APPS).and_then(|i| m.view.lines.get(i)) else {
                        return;
                    };
                    let row = &m.rows[line.row];
                    let Some(&j) = line.folders.get(index) else {
                        return;
                    };
                    let folder = &row.folders[j];
                    let ink = match folder.kind {
                        Kind::Program => PROGRAM,
                        Kind::Related => RELATED,
                        Kind::Shared => MUTED,
                    };
                    let x = p(18);
                    c.round(rect(x, y + p(16), p(8), p(8)), p(5), ink, ink);
                    let label = format!("{}   ·   {}:", kind_label(folder.kind), folder.drive());
                    let size = folder_size(folder);
                    let room = right - x - p(19) - c.width(&size, &f.regular);
                    c.text(
                        &label,
                        rect(x + p(15), y + p(7), room, p(24)),
                        &f.regular,
                        ink,
                        DT_LEFT,
                    );
                    c.text(
                        &size,
                        rect(x + p(105), y + p(7), right - x - p(105), p(24)),
                        &f.regular,
                        if folder.bytes().is_some() {
                            TEXT
                        } else {
                            MUTED
                        },
                        DT_RIGHT,
                    );
                    let delta = folder
                        .bytes()
                        .zip(m.previous(&self.all[row.index], folder))
                        .map(|(n, b)| i128::from(n) - i128::from(b));
                    let diff = delta.map(delta_text).unwrap_or_default();
                    let dw = if diff.is_empty() {
                        0
                    } else {
                        c.width(&diff, &f.small) + p(12)
                    };
                    let path = short_path(&folder.path);
                    c.text(
                        &path,
                        rect(x, y + p(29), right - x - dw, p(23)),
                        &f.small,
                        SOFT,
                        DT_LEFT,
                    );
                    c.text(
                        &diff,
                        rect(right - dw, y + p(29), dw, p(23)),
                        &f.small,
                        change_ink(delta.unwrap_or(0)),
                        DT_RIGHT,
                    );
                }
                c.fill(rect(p(16), r.bottom - 1, r.right - p(30), 1), LINE);
            }
            SIZE | GROWTH => {
                let active = m.filter.growth == (d.CtlID == GROWTH);
                let ink = if !enabled {
                    FAINT
                } else if active || hot {
                    ACCENT
                } else {
                    SOFT
                };
                c.fill(r, WHITE);
                c.text(
                    &label,
                    r,
                    if active { &f.bold } else { &f.regular },
                    ink,
                    DT_CENTER,
                );
                c.fill(rect(0, r.bottom - 1, r.right, 1), LINE);
                if active {
                    c.fill(rect(p(9), r.bottom - p(3), r.right - p(18), p(3)), ACCENT);
                }
            }
            CROSS => {
                c.fill(r, WHITE);
                c.checkbox(
                    rect(p(2), 0, p(30), r.bottom),
                    s,
                    &f,
                    m.filter.cross,
                    false,
                    enabled,
                );
                c.text(
                    &label,
                    rect(p(32), 0, r.right - p(32), r.bottom),
                    &f.regular,
                    if !enabled {
                        FAINT
                    } else if hot || m.filter.cross {
                        ACCENT
                    } else {
                        SOFT
                    },
                    DT_LEFT,
                );
            }
            _ => {
                c.fill(r, WHITE);
                let main = d.CtlID == RECORD;
                let stop = d.CtlID == AGAIN && self.phase.get().running();
                let (bg, border, ink) = if !enabled {
                    (PALE, LINE, FAINT)
                } else if main {
                    let bg = if on {
                        rgb(0xae3204)
                    } else if hot {
                        rgb(0xc83d0b)
                    } else {
                        ACCENT
                    };
                    (bg, bg, WHITE)
                } else if hot || on || stop {
                    (WARM, if hot || on { ACCENT } else { WARM }, ACCENT)
                } else {
                    (
                        WHITE,
                        rgb(0xd6dae1),
                        if d.CtlID == FORGET { SOFT } else { TEXT },
                    )
                };
                c.round(r, p(11), bg, border);
                if d.CtlID == DRIVE {
                    c.text(
                        &label,
                        rect(0, 0, r.right - p(16), r.bottom),
                        &f.regular,
                        ink,
                        DT_CENTER,
                    );
                    c.text(
                        "\u{e70d}",
                        rect(r.right - p(24), 0, p(17), r.bottom),
                        &f.arrow,
                        ink,
                        DT_CENTER,
                    );
                } else {
                    c.text(&label, r, &f.regular, ink, DT_CENTER);
                }
            }
        }
        if d.itemState & ODS_FOCUS != 0 && d.itemState & ODS_NOFOCUSRECT == 0 {
            c.focus(inset(r, p(4), p(3)));
        }
    }
}

fn short_path(path: &str) -> String {
    if let Some((offset, _)) = path.rmatch_indices('\\').nth(2)
        && offset > 2
    {
        return format!("…{}", &path[offset..]);
    }
    path.into()
}
