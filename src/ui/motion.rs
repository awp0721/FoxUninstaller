//! Selection is immediate. The list, headers and preview share one moving edge.
use super::*;
use std::time::Instant;

pub(super) const TIMER: usize = 42;
const PANEL_OPEN_MS: u64 = 320;
const PANEL_CLOSE_MS: u64 = 280;

fn system_motion() -> bool {
    let mut animate = 0i32;
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            (&mut animate as *mut i32).cast(),
            0,
        )
    };
    ok != 0 && animate != 0
}

#[derive(Clone, Copy)]
struct Tween {
    start: Instant,
    from: f32,
    to: f32,
    value: f32,
}

impl Tween {
    fn new(from: f32, to: f32) -> Self {
        Self {
            start: Instant::now(),
            from,
            to,
            value: from,
        }
    }

    // A shared frame timestamp keeps the three child windows and the narrow
    // gaps between tabs in sync, including after a blocked UI thread.
    fn advance(mut self, now: Instant, duration_ms: f32) -> Option<Self> {
        let t = now.saturating_duration_since(self.start).as_secs_f32() * 1000.0 / duration_ms;
        if t >= 1.0 {
            return None;
        }
        let eased = t * (2.0 - t);
        self.value = self.from + (self.to - self.from) * eased;
        Some(self)
    }

    // The split travels hundreds of pixels. Ease both ends, and shorten a
    // reversal in proportion to the distance left to cover.
    fn advance_panel(mut self, now: Instant) -> Option<Self> {
        let distance = self.to - self.from;
        let duration = if distance > 0.0 {
            PANEL_OPEN_MS
        } else {
            PANEL_CLOSE_MS
        };
        let elapsed = now.saturating_duration_since(self.start).as_secs_f32() * 1000.0;
        let t = elapsed / (duration as f32 * distance.abs().sqrt());
        if t >= 1.0 {
            return None;
        }
        self.value = self.from + distance * t * t * (3.0 - 2.0 * t);
        Some(self)
    }
}

#[derive(Default)]
pub(super) struct Motion {
    enabled: Cell<bool>,
    ticking: Cell<bool>,
    hover: [Cell<Option<Tween>>; BUTTONS.len()],
    tab: Cell<f32>,
    slide: Cell<Option<Tween>>,
    // Both visible row and underlying item index; a re-sort must not highlight
    // the wrong item or start a fresh animation on an existing selection.
    row: Cell<Option<(usize, usize)>>,
    reveal: Cell<Option<Tween>>,
    panel: Cell<Option<Tween>>,
    paths: Cell<Option<Tween>>,
}

impl Motion {
    pub(super) fn enabled(&self) -> bool {
        self.enabled.get()
    }

    pub(super) fn selection(&self, row: usize) -> f32 {
        if self.row.get().is_some_and(|(i, _)| i == row)
            && let Some(tween) = self.reveal.get()
        {
            return tween.value;
        }
        1.0
    }

    pub(super) fn panel_progress(&self, open: bool) -> f32 {
        self.panel.get().map_or(u8::from(open) as f32, |t| t.value)
    }

    pub(super) fn panel(&self) -> f32 {
        self.panel_progress(true)
    }

    pub(super) fn paths(&self) -> f32 {
        self.paths.get().map_or(1.0, |t| t.value).min(self.panel())
    }

    pub(super) fn underline(&self, layout: Layout, s: Scale) -> Option<RECT> {
        let x = self.slide.get()?.value;
        let i = if x < 1.0 { 0 } else { 1 };
        let a = layout.buttons[3 + i];
        let b = layout.buttons[4 + i];
        let lerp = |from: i32, to: i32| from + ((to - from) as f32 * (x - i as f32)).round() as i32;
        let left = lerp(a.left, b.left);
        let right = lerp(a.right, b.right);
        Some(rect(
            left + s.px(14),
            a.bottom - s.px(3),
            right - left - s.px(28),
            s.px(3),
        ))
    }
}

fn tab(scope: Scope) -> f32 {
    match scope {
        Scope::All => 0.0,
        Scope::Personal => 1.0,
        Scope::Machine => 2.0,
    }
}

impl Ui {
    pub(super) fn configure_motion(&self, preference: Option<bool>) {
        let enabled = preference.unwrap_or_else(|| !cfg!(test) && system_motion());
        if self.motion.enabled.replace(enabled) != enabled {
            self.frame(None);
            self.motion.tab.set(tab(self.model.borrow().scope));
            self.motion.row.set(self.motion_row());
        }
    }

    fn start_motion(&self) {
        if !self.motion.ticking.replace(true)
            && unsafe { SetTimer(self.hwnd, TIMER, 15, None) } == 0
        {
            self.frame(None);
        }
    }

    pub(super) fn set_hot(&self, id: u32) {
        let previous = self.hot.replace(id);
        if previous == id {
            return;
        }
        for (changed, from, to) in [(previous, 1.0, 0.0), (id, 0.0, 1.0)] {
            if let Some(i) = BUTTONS.iter().position(|&b| b == changed) {
                if self.motion.enabled() {
                    let slot = &self.motion.hover[i];
                    let current = slot.get().map_or(from, |t| t.value);
                    slot.set(Some(Tween::new(current, to)));
                    self.start_motion();
                }
                invalidate(self.buttons[i]);
            }
        }
    }

    pub(super) fn hover_amount(&self, id: u32) -> f32 {
        if self.motion.ticking.get()
            && let Some(i) = BUTTONS.iter().position(|&b| b == id)
            && let Some(tween) = self.motion.hover[i].get()
        {
            return tween.value;
        }
        u8::from(self.hot.get() == id) as f32
    }

    fn motion_row(&self) -> Option<(usize, usize)> {
        let row = self.focused()?;
        if !self.selected_row(row) {
            return None;
        }
        self.model
            .borrow()
            .visible
            .get(row)
            .map(|&item| (row, item))
    }

    pub(super) fn sync_motion(&self) {
        let motion = &self.motion;
        if !motion.enabled() {
            return;
        }
        let next = tab(self.model.borrow().scope);
        let old = motion.tab.replace(next);
        if old != next {
            let from = motion.slide.get().map_or(old, |t| t.value);
            motion.slide.set(Some(Tween::new(from, next)));
            self.start_motion();
        }
        let row = self.motion_row();
        let previous = motion.row.replace(row);
        if row.map(|(_, item)| item) != previous.map(|(_, item)| item) {
            if motion.reveal.take().is_some()
                && let Some((i, _)) = previous
            {
                send(self.list, LVM_REDRAWITEMS, i, i as isize);
            }
            if row.is_some() {
                motion.reveal.set(Some(Tween::new(0.0, 1.0)));
                self.start_motion();
            }
        }
    }

    pub(super) fn advance_motion(&self) {
        self.frame(Some(Instant::now()));
    }

    #[cfg(test)]
    pub(super) fn panel_frame_at(&self, elapsed_ms: u64) {
        let start = self.motion.panel.get().unwrap().start;
        self.frame(Some(start + std::time::Duration::from_millis(elapsed_ms)));
    }

    pub(super) fn animate_preview_toggle(&self, open: bool) {
        self.motion.paths.set(None);
        let from = self.motion.panel_progress(!open);
        let to = u8::from(open) as f32;
        if self.motion.enabled() && from != to {
            self.motion.panel.set(Some(Tween::new(from, to)));
            self.start_motion();
        } else {
            self.motion.panel.set(None);
            self.sidebar.clear_closing_frame();
        }
        self.layout_panel();
        invalidate(self.button(PATHS));
    }

    pub(super) fn reveal_paths(&self) {
        if self.motion.enabled() {
            self.motion.paths.set(Some(Tween::new(0.25, 1.0)));
            self.start_motion();
        }
    }

    // None settles all running animations immediately (settings change,
    // timer failure). No timer remains installed while the app is idle.
    fn frame(&self, now: Option<Instant>) {
        let motion = &self.motion;
        if !motion.ticking.get() {
            return;
        }
        let mut running = false;
        let mut update = |slot: &Cell<Option<Tween>>, duration| {
            let Some(tween) = slot.get() else {
                return false;
            };
            let next = now.and_then(|time| tween.advance(time, duration));
            slot.set(next);
            running |= next.is_some();
            true
        };
        for (slot, button) in motion.hover.iter().zip(&self.buttons) {
            if update(slot, 145.0) {
                invalidate(*button);
            }
        }
        if update(&motion.slide, 215.0) {
            let l = self.layout.get();
            let s = self.scale.get();
            let strip = RECT {
                top: l.buttons[3].bottom - s.px(3),
                right: l.buttons[5].right,
                ..l.buttons[3]
            };
            unsafe { InvalidateRect(self.hwnd, &strip, 0) };
            for id in [ALL, USER, MACHINE] {
                invalidate(self.button(id));
            }
        }
        if update(&motion.reveal, 165.0)
            && let Some((i, _)) = motion.row.get()
        {
            send(self.list, LVM_REDRAWITEMS, i, i as isize);
        }
        let paths = update(&motion.paths, 130.0);
        let panel = motion.panel.get();
        if let Some(tween) = panel {
            let next = now.and_then(|time| tween.advance_panel(time));
            motion.panel.set(next);
            if next.is_none() {
                self.sidebar.clear_closing_frame();
            }
            running |= next.is_some();
            self.layout_panel();
            invalidate(self.button(HIDE_PATHS));
        } else if paths {
            self.invalidate_panel();
        }
        if (paths || panel.is_some())
            && self.sidebar.has_preview()
            && !self.sidebar.list.get().is_null()
        {
            for hwnd in [
                self.sidebar.list.get(),
                self.sidebar.text.get(),
                self.button(KEEP_PATH),
                self.button(LOOKUP_PATH),
            ] {
                invalidate(hwnd);
            }
        }
        if !running {
            motion.ticking.set(false);
            unsafe { KillTimer(self.hwnd, TIMER) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::tests::examples;
    use std::time::Duration;

    fn window() -> Rc<Ui> {
        let ui = Ui::new().unwrap();
        ui.handle_command(HIDE_PATHS);
        ui.update_model(|m| m.replace(examples()), false);
        assert!(!ui.motion.enabled() && !ui.motion.ticking.get());
        ui.configure_motion(Some(true));
        assert!(!ui.motion.ticking.get());
        ui
    }

    #[test]
    fn hover_reverses_from_current_shade_and_timer_retires() {
        let ui = window();
        let button = ui.button(REFRESH);
        send(button, WM_MOUSEMOVE, 0, 0);
        assert!(ui.motion.ticking.get());
        assert_eq!(ui.hover_amount(REFRESH), 0.0);
        let first = ui.motion.hover[0].get().unwrap();
        ui.frame(Some(first.start + Duration::from_millis(42)));
        let midpoint = ui.hover_amount(REFRESH);
        assert!(midpoint > 0.0 && midpoint < 1.0);
        send(button, WM_MOUSELEAVE, 0, 0);
        assert_eq!(ui.hover_amount(REFRESH), midpoint);
        ui.frame(Some(Instant::now() + Duration::from_secs(1)));
        assert_eq!(ui.hover_amount(REFRESH), 0.0);
        assert!(!ui.motion.ticking.get());
        assert_eq!(unsafe { KillTimer(ui.hwnd, TIMER) }, 0);
        unsafe { DestroyWindow(ui.hwnd) };
    }

    #[test]
    fn tab_indicator_moves_between_controls_without_moving_hit_targets() {
        let ui = window();
        ui.handle_command(MACHINE);
        let slide = ui.motion.slide.get().unwrap();
        ui.frame(Some(slide.start + Duration::from_millis(77)));
        for scale in [Scale(96), Scale(144), Scale(192)] {
            let l = Layout::new(scale, scale.px(850), scale.px(520), false);
            let bar = ui.motion.underline(l, scale).unwrap();
            assert!(bar.left > l.buttons[3].right && bar.right < l.buttons[5].left);
            assert_eq!(bar.bottom, l.buttons[3].bottom);
        }
        let position = ui.motion.slide.get().unwrap().value;
        ui.handle_command(ALL);
        assert_eq!(ui.motion.slide.get().unwrap().value, position);
        ui.frame(Some(Instant::now() + Duration::from_secs(1)));
        assert!(!ui.motion.ticking.get());
        assert!(ui.motion.slide.get().is_none());
        unsafe { DestroyWindow(ui.hwnd) };
    }

    #[test]
    fn preview_resizes_in_both_directions_without_restarting_on_navigation() {
        let ui = window();
        let full = client(ui.list).right;
        ui.select(Some(1));
        assert_eq!(client(ui.list).right, full);
        assert!(!ui.sidebar.has_preview());
        assert!(ui.motion.panel.get().is_none());

        ui.handle_command(PATHS);
        assert!(ui.sidebar.has_preview());
        assert_eq!(client(ui.list).right, full);
        ui.panel_frame_at(85);
        let middle = client(ui.list).right;
        assert!(middle < full);
        let phase = ui.motion.panel();
        assert!(phase > 0.0 && phase < 1.0);
        ui.select(Some(2));
        assert_eq!(ui.motion.panel(), phase);
        assert_eq!(client(ui.list).right, middle);
        ui.panel_frame_at(PANEL_OPEN_MS);
        let narrow = client(ui.list).right;
        assert!(narrow < middle);
        assert_eq!(ui.motion.panel(), 1.0);
        assert!(!ui.motion.ticking.get());

        ui.handle_command(HIDE_PATHS);
        assert!(!ui.sidebar.visible());
        assert_eq!(client(ui.list).right, narrow);
        ui.panel_frame_at(80);
        let reversing = client(ui.list).right;
        assert!(narrow < reversing && reversing < full);
        ui.handle_command(PATHS);
        assert_eq!(client(ui.list).right, reversing);
        ui.panel_frame_at(45);
        assert!(client(ui.list).right < reversing);
        ui.panel_frame_at(PANEL_OPEN_MS);
        assert_eq!(client(ui.list).right, narrow);

        ui.reveal_paths();
        let paths = ui.motion.paths.get().unwrap();
        ui.frame(Some(paths.start + Duration::from_millis(40)));
        assert!(ui.motion.paths() > 0.0 && ui.motion.paths() < 1.0);
        ui.configure_motion(Some(false));
        assert_eq!(ui.motion.paths(), 1.0);
        assert!(!ui.motion.ticking.get());
        ui.handle_command(HIDE_PATHS);
        assert_eq!(client(ui.list).right, full);
        unsafe { DestroyWindow(ui.hwnd) };
    }

    #[test]
    fn manual_toggle_without_selection_animates_the_actual_list_and_columns_together() {
        let ui = window();
        let full = ui.layout.get().list.right;
        let top = ui.top_row();
        let height = client(ui.list).bottom;
        let mut previous = full;
        for (open, duration) in [(true, PANEL_OPEN_MS), (false, PANEL_CLOSE_MS)] {
            assert_ne!(unsafe { IsWindowEnabled(ui.button(PATHS)) }, 0);
            send(ui.button(PATHS), BM_CLICK, 0, 0);
            assert_eq!(ui.sidebar.visible(), open);
            assert!(!ui.sidebar.has_preview());
            assert_eq!(ui.layout.get().list.right, previous);
            let mut travel = [0; 8];
            for step in 1..=8 {
                ui.panel_frame_at(duration * step / 8);
                let l = ui.layout.get();
                travel[step as usize - 1] = (l.list.right - previous).abs();
                assert!(if open {
                    l.list.right < previous
                } else {
                    l.list.right > previous
                });
                previous = l.list.right;
                assert_eq!(ui.top_row(), top);
                assert_eq!(client(ui.list).bottom, height);
                let mut bounds = RECT::default();
                unsafe { GetWindowRect(ui.list, &mut bounds) };
                assert_eq!(bounds.right - bounds.left, l.panel.left);
                for i in 0..5 {
                    let width = send(ui.list, LVM_GETCOLUMNWIDTH, i, 0) as i32;
                    assert_eq!(width, l.columns[i + 1] - l.columns[i]);
                }
            }
            assert!(travel[0] < travel[3] && travel[7] < travel[4]);
        }
        assert_eq!(previous, full);
        assert!(!ui.motion.ticking.get());
        unsafe { DestroyWindow(ui.hwnd) };
    }

    #[test]
    fn clicks_and_selection_changes_never_move_the_split() {
        let ui = window();
        ui.scale_controls(Scale(96));
        place(ui.hwnd, rect(0, 0, 1050, 720));
        ui.update_model(
            |m| m.replace(examples().into_iter().take(3).collect()),
            false,
        );
        let full = client(ui.list).right;
        ui.handle_command(PATHS);
        ui.panel_frame_at(PANEL_OPEN_MS);
        let narrow = client(ui.list).right;
        assert!(narrow < full);
        let fixed = |count, preview| {
            assert_eq!(ui.selection_count(), count);
            assert!(ui.sidebar.visible());
            assert_eq!(ui.sidebar.has_preview(), preview);
            assert!(ui.motion.panel.get().is_none());
            assert_eq!(client(ui.list).right, narrow);
        };
        let click = |x: isize, y: isize| {
            let at = (y << 16) | x;
            send(ui.list, WM_LBUTTONDOWN, 1, at);
            send(ui.list, WM_LBUTTONUP, 0, at);
        };
        fixed(0, false);
        click(100, 12);
        fixed(1, true);
        click(100, 12);
        fixed(0, false);
        send(ui.list, WM_RBUTTONDOWN, 2, (12 << 16) | 100);
        fixed(1, true);
        click(22, 55);
        fixed(2, false);
        click(100, 250);
        fixed(0, false);
        unsafe { DestroyWindow(ui.hwnd) };
    }

    #[test]
    fn checks_are_immediate_and_disabling_motion_finishes_every_effect() {
        let ui = window();
        ui.toggle(1);
        assert_eq!(ui.indices(), [1]);
        let reveal = ui.motion.reveal.get().unwrap();
        ui.frame(Some(reveal.start + Duration::from_millis(45)));
        let phase = ui.motion.selection(1);
        assert!(phase > 0.0 && phase < 1.0);
        ui.handle_command(FIRST_COL);
        assert_eq!(ui.motion.selection(1), 1.0);
        assert_eq!(ui.motion.selection(16), phase);
        ui.toggle(16);
        assert!(ui.indices().is_empty() && ui.motion.reveal.get().is_none());
        ui.handle_command(USER);
        ui.set_hot(THEME);
        ui.toggle(0);
        assert!(ui.motion.ticking.get());
        ui.configure_motion(Some(false));
        assert!(!ui.motion.ticking.get());
        assert_eq!(ui.hover_amount(THEME), 1.0);
        assert!(ui.motion.slide.get().is_none());
        assert_eq!(ui.motion.selection(0), 1.0);
        assert_eq!(ui.indices(), [0]);
        ui.handle_command(ALL);
        ui.set_hot(0);
        ui.select(None);
        assert!(!ui.motion.ticking.get());
        unsafe { DestroyWindow(ui.hwnd) };
    }
}
