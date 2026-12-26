//! Exercise real owner-drawn list boxes with Windows input messages. The
//! fixtures contain no uninstall command or recovery records.
use super::*;

fn click(list: HWND, x: i32, y: i32, down: u32) {
    let point = ((y as u16 as usize) << 16 | x as u16 as usize) as isize;
    send(list, down, 1, point);
    send(list, WM_LBUTTONUP, 0, point);
}

fn rows() -> Vec<Row> {
    vec![
        Row::recovery("One".into(), "First path".into(), false),
        Row::info("Shared".into(), "Skipped".into()),
        Row::recovery("Two".into(), "Second path".into(), true),
    ]
}

#[test]
fn clicks_and_fast_second_clicks_toggle_only_the_hit_row() {
    let ui = Ui::new().unwrap();
    for view in [View::Review, View::Recovery] {
        let d = Dialog::create(&ui, "测试", "", rows(), Some("继续"), view).unwrap();
        for dpi in [96, 144] {
            let scale = Scale(dpi);
            d.rescale(scale);
            place(d.hwnd, rect(0, 0, scale.px(770), scale.px(588)));
            let h = d.row_height();
            let list = d.get(ROWS);
            let y = h / 2;
            for x in [scale.px(22), scale.px(112)] {
                for second in [WM_LBUTTONDOWN, WM_LBUTTONDBLCLK] {
                    click(list, x, y, WM_LBUTTONDOWN);
                    assert_eq!(d.selected(), [0], "first click at {x}");
                    assert!(d.can_accept());
                    click(list, x, y, second);
                    assert!(
                        d.selected().is_empty(),
                        "second click at {x}, message {second}"
                    );
                    assert_eq!(unsafe { IsWindowEnabled(d.get(ACCEPT)) }, 0);
                    assert_eq!(unsafe { IsWindowEnabled(d.get(PURGE)) }, 0);
                }
            }
            click(list, scale.px(120), h + y, WM_LBUTTONDOWN);
            assert_eq!(send(list, LB_GETCURSEL, 0, 0), 1);
            assert!(d.selected().is_empty());
            click(list, scale.px(120), 2 * h + y, WM_LBUTTONDOWN);
            assert_eq!(d.selected(), [2]);
            click(list, scale.px(22), y, WM_LBUTTONDOWN);
            assert_eq!(d.selected(), [0, 2]);
            d.command(TOGGLE);
            assert!(d.selected().is_empty());
            assert_eq!(d.result.get(), 0);
        }
    }
    unsafe {
        DestroyWindow(ui.hwnd);
    }
}

#[test]
fn select_all_accepts_a_fast_second_click_and_ignores_a_held_enter() {
    let ui = Ui::new().unwrap();
    let d = Dialog::create(&ui, "测试", "", rows(), Some("继续"), View::Review).unwrap();
    let all = d.get(TOGGLE);
    let caption = || {
        let mut buffer = [0; 16];
        let len = unsafe { GetWindowTextW(all, buffer.as_mut_ptr(), buffer.len() as i32) };
        String::from_utf16_lossy(&buffer[..len as usize])
    };
    click(all, 16, 16, WM_LBUTTONDOWN);
    assert_eq!(d.selected(), [0, 2]);
    assert_eq!(caption(), "取消全选");
    click(all, 16, 16, WM_LBUTTONDBLCLK);
    assert!(d.selected().is_empty(), "second click on select all");
    assert_eq!(caption(), "全选");
    unsafe {
        SetFocus(all);
    }
    let enter = |repeat| {
        d.key(&MSG {
            hwnd: all,
            message: WM_KEYDOWN,
            wParam: VK_RETURN as usize,
            lParam: if repeat { 1 << 30 } else { 0 },
            ..Default::default()
        })
    };
    assert!(enter(false));
    assert_eq!(d.selected(), [0, 2]);
    assert!(enter(true));
    assert_eq!(d.selected(), [0, 2]);
    assert!(enter(false));
    assert!(d.selected().is_empty());
    assert_eq!(d.result.get(), 0);
    drop(d);
    let disabled = vec![Row::info("Skipped".into(), "Shared".into())];
    let d = Dialog::create(&ui, "测试", "", disabled, Some("继续"), View::Review).unwrap();
    assert_eq!(unsafe { IsWindowEnabled(d.get(TOGGLE)) }, 0);
    assert!(!d.can_accept());
    drop(d);
    unsafe {
        DestroyWindow(ui.hwnd);
    }
}

#[test]
fn blank_space_below_the_list_never_toggles_or_navigates() {
    let ui = Ui::new().unwrap();
    ui.scale_controls(Scale(96));
    for view in [View::Recovery, View::Review, View::Changes] {
        let d = Dialog::create(&ui, "测试", "", rows(), Some("继续"), view).unwrap();
        let list = d.get(ROWS);
        let bottom = client(list).bottom;
        assert!(bottom > d.row_height() * 3);
        for (x, y) in [(20, bottom - 5), (120, bottom - 5), (-1, 10), (20, -1)] {
            for down in [WM_LBUTTONDOWN, WM_LBUTTONDBLCLK] {
                click(list, x, y, down);
                assert!(d.selected().is_empty(), "blank area at {x}, {y}");
                assert_eq!(send(list, LB_GETCURSEL, 0, 0), 0);
            }
        }
        assert_eq!(d.result.get(), 0);
    }
    unsafe {
        DestroyWindow(ui.hwnd);
    }
}

#[test]
fn partly_visible_bottom_row_does_not_shift_under_a_double_click() {
    let ui = Ui::new().unwrap();
    ui.scale_controls(Scale(96));
    let many = (0..40)
        .map(|n| Row::choice(format!("Item {n}"), n.to_string(), false))
        .collect();
    let d = Dialog::create(&ui, "测试", "", many, Some("继续"), View::Review).unwrap();
    let list = d.get(ROWS);
    let h = d.row_height();
    place(list, rect(22, 96, 450, h * 4 + h / 2));
    send(list, LB_SETTOPINDEX, 10, 0);
    let y = h * 4 + h / 4;
    click(list, 80, y, WM_LBUTTONDOWN);
    assert_eq!(d.selected(), [14]);
    assert_eq!(send(list, LB_GETTOPINDEX, 0, 0), 10);
    click(list, 80, y, WM_LBUTTONDBLCLK);
    assert!(
        d.selected().is_empty(),
        "after double click: {:?}",
        d.selected()
    );
    assert_eq!(d.result.get(), 0);
    drop(d);
    unsafe {
        DestroyWindow(ui.hwnd);
    }
}

#[test]
fn only_checked_rows_get_the_selection_fill() {
    let ui = Ui::new().unwrap();
    for (dark, dpi) in [(false, 96), (true, 144)] {
        ui.choose_theme(Some(dark));
        let scale = Scale(dpi);
        ui.scale_controls(scale);
        let d = Dialog::create(&ui, "测试", "", rows(), Some("继续"), View::Recovery).unwrap();
        let list = d.get(ROWS);
        let (w, h) = (scale.px(450), d.row_height());
        let (current, checked, unchecked) = unsafe {
            let screen = GetDC(list);
            let dc = CreateCompatibleDC(screen);
            let bmp = CreateCompatibleBitmap(screen, w, h);
            ReleaseDC(list, screen);
            let old = SelectObject(dc, bmp);
            let sample = |state| {
                d.draw(&DRAWITEMSTRUCT {
                    CtlType: ODT_LISTBOX,
                    CtlID: ROWS,
                    itemID: 0,
                    itemState: state,
                    hwndItem: list,
                    hDC: dc,
                    rcItem: rect(0, 0, w, h),
                    ..Default::default()
                });
                GetPixel(dc, w / 2, scale.px(2))
            };
            let current = sample(ODS_SELECTED);
            d.toggle(0);
            let checked = sample(0);
            d.toggle(0);
            let unchecked = sample(ODS_SELECTED);
            SelectObject(dc, old);
            DeleteObject(bmp);
            DeleteDC(dc);
            (current, checked, unchecked)
        };
        assert_eq!(current, theme::tone(WHITE));
        assert_eq!(checked, theme::tone(WARM));
        assert_eq!(unchecked, current);
    }
    unsafe {
        DestroyWindow(ui.hwnd);
    }
}

#[test]
fn details_arrows_and_key_repeat_do_not_change_checked_items() {
    let ui = Ui::new().unwrap();
    ui.scale_controls(Scale(96));
    let d = Dialog::create(&ui, "测试", "", rows(), Some("恢复所选"), View::Recovery).unwrap();
    let list = d.get(ROWS);
    let h = d.row_height();
    let right = client(list).right - 32;
    click(list, right, 2 * h + h / 2, WM_LBUTTONDOWN);
    assert_eq!(d.change_target(), Some(2));
    assert!(d.selected().is_empty());
    assert!(!d.can_accept());
    assert_eq!(unsafe { GetFocus() }, list);
    let space = |repeat| {
        d.key(&MSG {
            hwnd: list,
            message: WM_KEYDOWN,
            wParam: VK_SPACE as usize,
            lParam: if repeat { 1 << 30 } else { 0 },
            ..Default::default()
        })
    };
    assert!(space(false));
    assert_eq!(d.selected(), [2]);
    assert!(space(true));
    assert_eq!(d.selected(), [2]);
    send(list, WM_KEYDOWN, VK_UP as usize, 0);
    assert_eq!(send(list, LB_GETCURSEL, 0, 0), 1);
    assert!(space(false));
    assert_eq!(d.selected(), [2]);
    click(list, right, h / 2, WM_LBUTTONDOWN);
    click(list, right, h / 2, WM_LBUTTONDBLCLK);
    assert_eq!(send(list, LB_GETCURSEL, 0, 0), 0);
    assert_eq!(d.selected(), [2]);
    assert!(d.change_target().is_none());
    let enter = MSG {
        hwnd: list,
        message: WM_KEYDOWN,
        wParam: VK_RETURN as usize,
        ..Default::default()
    };
    if !d.key(&enter) {
        send(list, WM_KEYDOWN, VK_RETURN as usize, 0);
    }
    assert_eq!(d.result.get(), 0);
    drop(d);
    unsafe {
        DestroyWindow(ui.hwnd);
    }
}
