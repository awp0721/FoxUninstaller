use super::*;
use windows_sys::Win32::System::SystemServices::{MK_CONTROL, MK_SHIFT};

#[cfg(test)]
mod tests;

pub(super) const CLICK_TIMER: usize = 9;

pub(super) fn mouse_point(lp: LPARAM) -> POINT {
    POINT {
        x: lp as i16 as i32,
        y: (lp >> 16) as i16 as i32,
    }
}

impl Ui {
    pub(super) fn focus_cues(&self, on: bool) {
        let action = if on { UIS_CLEAR } else { UIS_SET };
        send(
            self.list,
            WM_CHANGEUISTATE,
            (action | UISF_HIDEFOCUS << 16) as _,
            0,
        );
    }

    // A native selection change can generate notifications for the old and new
    // rows separately. Do not resize the list or start previews in between.
    pub(super) fn change_selection<T>(&self, change: impl FnOnce() -> T) -> T {
        let nested = self.syncing.replace(true);
        let result = change();
        self.syncing.set(nested);
        if !nested {
            self.actions();
        }
        result
    }

    pub(super) fn focused(&self) -> Option<usize> {
        let row = send(self.list, LVM_GETNEXTITEM, usize::MAX, LVNI_FOCUSED as _);
        (row >= 0).then_some(row as usize)
    }

    fn anchor(&self) -> Option<usize> {
        let row = send(self.list, LVM_GETSELECTIONMARK, 0, 0) as usize;
        (row < self.model.borrow().visible.len()).then_some(row)
    }

    fn mark(&self, anchor: Option<usize>) {
        send(
            self.list,
            LVM_SETSELECTIONMARK,
            0,
            anchor.map_or(-1, |i| i as isize),
        );
    }

    pub(super) fn select(&self, index: Option<usize>) {
        self.change_selection(|| {
            self.state(usize::MAX, LVIS_SELECTED | LVIS_FOCUSED, 0);
            if let Some(i) = index {
                let bits = LVIS_SELECTED | LVIS_FOCUSED;
                self.state(i, bits, bits);
                send(self.list, LVM_ENSUREVISIBLE, i, 0);
            }
            self.mark(index);
        });
    }

    pub(super) fn selected_row(&self, row: usize) -> bool {
        send(self.list, LVM_GETITEMSTATE, row, LVIS_SELECTED as _) != 0
    }

    pub(super) fn toggle(&self, row: usize) {
        if row < self.model.borrow().visible.len() {
            self.change_selection(|| {
                let checked = if self.selected_row(row) {
                    0
                } else {
                    LVIS_SELECTED
                };
                self.state(row, LVIS_SELECTED | LVIS_FOCUSED, LVIS_FOCUSED | checked);
                self.mark(Some(row));
            });
        }
    }

    pub(super) fn select_all(&self, toggle: bool) {
        let count = self.model.borrow().visible.len();
        if toggle && self.selection_count() == count {
            self.select(None);
            return;
        }
        self.change_selection(|| {
            self.state(usize::MAX, LVIS_SELECTED, LVIS_SELECTED);
            if self.focused().is_none()
                && let Some(i) = self.top_row()
            {
                self.state(i, LVIS_FOCUSED, LVIS_FOCUSED);
                self.mark(Some(i));
            }
        });
    }

    fn bounds(&self, row: usize) -> Option<RECT> {
        let mut r = RECT::default();
        (send(self.list, LVM_GETITEMRECT, row, &mut r as *mut _ as _) != 0).then_some(r)
    }

    pub(super) fn hit_row(&self, p: POINT) -> Option<usize> {
        if unsafe { PtInRect(&client(self.list), p) } == 0 {
            return None;
        }
        // The full painted row is a hit target, including trailing padding.
        let mut hit = LVHITTESTINFO {
            pt: POINT { x: 1, y: p.y },
            ..Default::default()
        };
        let row = send(self.list, LVM_SUBITEMHITTEST, 0, &mut hit as *mut _ as _);
        (row >= 0).then_some(row as usize)
    }

    pub(super) fn cancel_preview_delay(&self) -> bool {
        let waiting = self.preview_deferred.replace(false);
        if waiting {
            unsafe { KillTimer(self.hwnd, CLICK_TIMER) };
        }
        waiting
    }

    pub(super) fn click_list(&self, keys: WPARAM, lp: LPARAM) {
        let p = mouse_point(lp);
        if unsafe { PtInRect(&client(self.list), p) } == 0 {
            return;
        }
        self.focus_cues(false);
        unsafe { SetFocus(self.list) };
        let ctrl = keys as u32 & MK_CONTROL != 0;
        let shift = keys as u32 & MK_SHIFT != 0;
        let Some(row) = self.hit_row(p) else {
            if !ctrl && !shift {
                self.select(None);
            }
            return;
        };
        self.cancel_preview_delay();
        // Do not move the date/size cells out from under a second click.
        // Only defer when opening the sidebar would cover the pointer.
        if !self.sidebar.visible() && !self.sidebar.collapsed.get() {
            let r = client(self.hwnd);
            let s = self.scale.get();
            let expanded = Layout::new(s, r.right, r.bottom, true);
            if p.x >= expanded.list.right - s.px(17) {
                let timer = unsafe { SetTimer(self.hwnd, CLICK_TIMER, GetDoubleClickTime(), None) };
                self.preview_deferred.set(timer != 0);
            }
        }
        if shift {
            let anchor = self.anchor().or_else(|| self.focused()).unwrap_or(row);
            self.change_selection(|| {
                if !ctrl {
                    self.state(usize::MAX, LVIS_SELECTED, 0);
                }
                for i in row.min(anchor)..=row.max(anchor) {
                    self.state(i, LVIS_SELECTED, LVIS_SELECTED);
                }
                self.state(row, LVIS_FOCUSED, LVIS_FOCUSED);
                self.mark(Some(anchor));
            });
        } else if ctrl || p.x < self.scale.get().px(46) || self.selected_row(row) {
            self.toggle(row);
        } else {
            // Do not ensure-visible on a mouse hit. Moving a partly visible
            // row would put the second click on a different application.
            self.change_selection(|| {
                self.state(usize::MAX, LVIS_SELECTED, 0);
                self.state(
                    row,
                    LVIS_SELECTED | LVIS_FOCUSED,
                    LVIS_SELECTED | LVIS_FOCUSED,
                );
                self.mark(Some(row));
            });
        }
    }

    pub(super) fn top_row(&self) -> Option<usize> {
        let top = send(self.list, LVM_GETTOPINDEX, 0, 0) as usize;
        (top < self.model.borrow().visible.len()).then_some(top)
    }

    pub(super) fn scroll_to_top(&self, row: usize) {
        if let Some(top) = self.top_row()
            && top != row
            && let Some(bounds) = self.bounds(top)
        {
            let dy = (row as isize - top as isize) * (bounds.bottom - bounds.top) as isize;
            send(self.list, LVM_SCROLL, 0, dy);
        }
    }

    fn on_screen(&self, row: usize) -> bool {
        let area = client(self.list);
        self.bounds(row)
            .is_some_and(|r| r.bottom > 0 && r.top < area.bottom)
    }

    pub(super) fn resize(&self) {
        let before = client(self.list).bottom;
        let cursor = self.focused().filter(|&row| self.on_screen(row));
        self.relayout();
        if let Some(row) = cursor
            && client(self.list).bottom < before
        {
            send(self.list, LVM_ENSUREVISIBLE, row, 0);
        }
    }

    pub(super) fn resort_after_estimate(&self) {
        // Follow the software if it is on screen. If the user has already
        // scrolled away, keep the same software at the top of the viewport.
        let visible = self.selected().is_some_and(|i| self.on_screen(i));
        let top = self
            .top_row()
            .filter(|_| !visible)
            .and_then(|row| self.model.borrow().visible.get(row).copied());
        self.rebuild_list(Catalog::rebuild, true, top);
    }

    pub(super) fn update_model(&self, apply: impl FnOnce(&mut Catalog), keep: bool) {
        self.rebuild_list(apply, keep, None);
    }

    fn rebuild_list(&self, apply: impl FnOnce(&mut Catalog), keep: bool, top_item: Option<usize>) {
        // Selection, keyboard focus and the start of a Shift range are
        // independent. Persist identities, never row numbers, across a sort.
        let mut selected = HashSet::<Source>::new();
        let (focus, anchor) = if keep {
            let m = self.model.borrow();
            let source = |i| m.row(i).map(|item| item.data.source.clone());
            selected.extend(self.indices().into_iter().filter_map(source));
            (
                self.focused().and_then(source),
                self.anchor().and_then(source),
            )
        } else {
            (None, None)
        };
        apply(&mut self.model.borrow_mut());
        let m = self.model.borrow();
        let n = m.visible.len();
        let blank = m.query.is_empty();
        let mut checked = Vec::new();
        let (mut cursor, mut mark, mut top) = (None, None, None);
        if keep
            && (!selected.is_empty() || focus.is_some() || anchor.is_some() || top_item.is_some())
        {
            for (row, &idx) in m.visible.iter().enumerate() {
                let source = &m.items[idx].data.source;
                if selected.contains(source) {
                    checked.push(row);
                }
                if focus.as_ref() == Some(source) {
                    cursor = Some(row);
                }
                if anchor.as_ref() == Some(source) {
                    mark = Some(row);
                }
                if top_item == Some(idx) {
                    top = Some(row);
                }
            }
        }
        drop(m);
        let first = checked.first().copied();
        let cursor = cursor.or(first);
        self.change_selection(|| {
            send(self.list, LVM_SETITEMCOUNT, n, 0);
            self.state(usize::MAX, LVIS_SELECTED | LVIS_FOCUSED, 0);
            for row in checked {
                self.state(row, LVIS_SELECTED, LVIS_SELECTED);
            }
            if let Some(row) = cursor {
                self.state(row, LVIS_FOCUSED, LVIS_FOCUSED);
            }
            self.mark(mark.or(cursor));
            show(self.list, n > 0);
            show(self.button(CLEAR), !blank);
            self.relayout();
        });
        if let Some(row) = top {
            self.scroll_to_top(row);
        } else if n > 0 {
            send(self.list, LVM_ENSUREVISIBLE, cursor.unwrap_or(0), 0);
        }
        for hwnd in &self.buttons {
            invalidate(*hwnd);
        }
    }
}
