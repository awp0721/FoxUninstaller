//! Transitions only change paint. Native hit targets and checks always update immediately.
use super::*;
use std::time::Instant;

pub(super) const TIMER: usize = 42;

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
            && unsafe { SetTimer(self.hwnd, TIMER, 16, None) } == 0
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
        ui.sidebar.collapsed.set(true);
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
