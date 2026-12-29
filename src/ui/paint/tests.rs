use super::*;
use crate::ui::tests::examples;

fn with_bitmap<T>(window: HWND, r: RECT, draw: impl FnOnce(HDC) -> T) -> T {
    unsafe {
        let screen = GetDC(window);
        let dc = CreateCompatibleDC(screen);
        let bmp = CreateCompatibleBitmap(screen, r.right, r.bottom);
        ReleaseDC(window, screen);
        let old = SelectObject(dc, bmp);
        let result = draw(dc);
        SelectObject(dc, old);
        DeleteObject(bmp);
        DeleteDC(dc);
        result
    }
}

#[test]
fn narrow_layout_keeps_every_action_and_name_column_separate() {
    // A maximized window or a small work area at high DPI can have a narrower
    // client area than the minimum interactive drag size.
    for dpi in [96, 120, 144, 168, 192, 240, 288] {
        let s = Scale(dpi);
        for width in 480..=1200 {
            let l = Layout::new(s, s.px(width), s.px(500), true);
            let bounds = |id| l.buttons[BUTTONS.iter().position(|&x| x == id).unwrap()];
            let mut right = 0;
            for id in [
                ALL, USER, MACHINE, PATHS, FOLDER, DETAILS, SCAN, FORCE, UNINSTALL,
            ] {
                let r = bounds(id);
                if r.right == r.left && matches!(id, FOLDER | DETAILS) {
                    continue;
                }
                assert!(
                    r.left >= right && r.right > r.left,
                    "overlap at {width}, {dpi} DPI, id {id}"
                );
                right = r.right;
            }
            assert!(right <= s.px(width));
            assert!(l.search.left >= s.px(70));
            assert!(l.search.right - l.search.left >= s.px(210));
            assert!(l.columns.windows(2).all(|pair| pair[1] >= pair[0]));
            assert!(
                l.columns[1] >= s.px(175),
                "overlapping columns at {width}, {dpi} DPI"
            );
            assert_eq!(bounds(SELECT_ALL).right, bounds(FIRST_COL).left);
            assert_eq!(bounds(FIRST_COL).right, l.columns[1]);
            assert_eq!(l.list.right, l.panel.left);
        }
    }
}

#[test]
fn preview_interpolates_column_edges_and_headers_across_breakpoints() {
    for s in [Scale(96), Scale(120), Scale(144), Scale(192)] {
        for width in [480, 680, 748, 840, 980, 1250] {
            let (w, h) = (s.px(width), s.px(600));
            let closed = Layout::new(s, w, h, false);
            let open = Layout::new(s, w, h, true);
            for step in 0..=32 {
                let l = Layout::with_panel_progress(s, w, h, step as f32 / 32.0);
                assert_eq!(l.panel.right, w);
                assert_eq!(l.panel.left, l.list.right);
                assert_eq!(l.columns[5] + s.px(17), l.list.right);
                for (i, pair) in l.columns.windows(2).enumerate() {
                    let header = l.buttons[8 + i];
                    assert!(pair[0] <= pair[1]);
                    assert_eq!(header.left, if i == 0 { s.px(46) } else { pair[0] });
                    assert_eq!(header.right, pair[1]);
                    // Every edge stays within half a pixel of linear interpolation.
                    let delta = open.columns[i + 1] - closed.columns[i + 1];
                    let actual = pair[1] - closed.columns[i + 1];
                    assert!((actual * 32 - delta * step).abs() <= 16);
                }
                let close_x = l.panel.left + Layout::panel_width(s, w) - s.px(39);
                assert_eq!(l.buttons[20].left, if close_x < w { close_x } else { 0 });
            }
        }
    }
}

#[test]
fn keyboard_focus_after_unchecking_is_visible_without_a_selection_fill() {
    let ui = Ui::new().unwrap();
    ui.handle_command(HIDE_PATHS);
    ui.update_model(|m| m.replace(examples()), false);
    ui.toggle(0);
    ui.toggle(0);
    assert_eq!(ui.selection_count(), 0);
    assert_ne!(send(ui.list, LVM_GETITEMSTATE, 0, LVIS_FOCUSED as isize), 0);
    for (dpi, dark) in [(96, false), (144, true)] {
        let s = Scale(dpi);
        ui.scale_controls(s);
        ui.relayout();
        ui.choose_theme(Some(dark));
        let r = rect(0, 0, s.px(48), s.px(40));
        let (visible, hidden, blurred) = with_bitmap(ui.list, r, |dc| unsafe {
            let sample = || {
                ui.draw_row(&NMCUSTOMDRAW {
                    hdc: dc,
                    rc: r,
                    ..Default::default()
                });
                // Read the margin around the checkbox only: the check glyph
                // and its border must not count as a focus outline.
                (s.px(3)..s.px(11))
                    .flat_map(|y| (s.px(10)..s.px(36)).map(move |x| (x, y)))
                    .filter(|&(x, y)| GetPixel(dc, x, y) != theme::tone(WHITE))
                    .count()
            };
            let cue = |flag| {
                send(
                    ui.list,
                    WM_UPDATEUISTATE,
                    (flag | (UISF_HIDEFOCUS << 16)) as usize,
                    0,
                );
            };
            SetFocus(ui.list);
            cue(UIS_CLEAR);
            let visible = sample();
            cue(UIS_SET);
            let hidden = sample();
            cue(UIS_CLEAR);
            SetFocus(ui.edit);
            (visible, hidden, sample())
        });
        assert!(
            visible > 0 && visible < r.right as usize,
            "keyboard cue at {dpi} DPI: {visible}"
        );
        assert_eq!((hidden, blurred), (0, 0));
    }
    unsafe {
        DestroyWindow(ui.hwnd);
    }
}

#[test]
fn hovering_an_unkept_path_does_not_show_the_kept_background() {
    let ui = Ui::new().unwrap();
    let s = ui.scale.get();
    let r = rect(0, 0, s.px(110), s.px(28));
    for dark in [false, true] {
        ui.choose_theme(Some(dark));
        let bg = with_bitmap(ui.hwnd, r, |dc| {
            ui.hot.set(KEEP_PATH);
            ui.draw_button(&DRAWITEMSTRUCT {
                CtlID: KEEP_PATH,
                hDC: dc,
                rcItem: r,
                ..Default::default()
            });
            unsafe { GetPixel(dc, r.right / 2, s.px(4)) }
        });
        assert_ne!(bg, theme::tone(WARM));
        assert_ne!(bg, theme::tone(WHITE));
    }
    unsafe {
        DestroyWindow(ui.hwnd);
    }
}

#[test]
fn animated_selection_paints_the_check_immediately_and_finishes_in_theme() {
    let ui = Ui::new().unwrap();
    ui.handle_command(HIDE_PATHS);
    ui.update_model(|m| m.replace(examples()), false);
    for (s, dark) in [(Scale(96), false), (Scale(144), true)] {
        ui.scale_controls(s);
        ui.relayout();
        ui.choose_theme(Some(dark));
        let r = rect(0, 0, s.px(48), s.px(40));
        with_bitmap(ui.list, r, |dc| {
            let pixels = || unsafe {
                ui.draw_row(&NMCUSTOMDRAW {
                    hdc: dc,
                    rc: r,
                    ..Default::default()
                });
                let sample = |x, y| GetPixel(dc, s.px(x), s.px(y));
                // Background, leading accent and checkbox interior.
                (sample(40, 9), sample(6, 11), sample(21, 14))
            };
            ui.configure_motion(Some(true));
            ui.toggle(0);
            let (bg, edge, check) = pixels();
            assert_ne!(bg, theme::tone(WHITE));
            assert_ne!(bg, theme::tone(WARM));
            assert_eq!(edge, bg);
            assert_eq!(check, theme::tone(ACCENT));
            ui.configure_motion(Some(false));
            assert_eq!(pixels(), (theme::tone(WARM), theme::tone(ACCENT), check));
            ui.configure_motion(Some(true));
            ui.toggle(0);
            let white = theme::tone(WHITE);
            assert_eq!(pixels(), (white, white, white));
        });
    }
    unsafe { DestroyWindow(ui.hwnd) };
}
