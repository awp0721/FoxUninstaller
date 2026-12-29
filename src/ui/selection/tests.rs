use super::*;
use crate::ui::tests::examples;
use windows_sys::Win32::System::SystemServices::MK_RBUTTON;

fn window(dpi: u32) -> Rc<Ui> {
    let ui = Ui::new().unwrap();
    let s = Scale(dpi);
    ui.scale_controls(s);
    place(ui.hwnd, rect(0, 0, s.px(1050), s.px(720)));
    ui.update_model(|m| m.replace(examples()), false);
    ui
}

fn point(x: i32, y: i32) -> LPARAM {
    ((y << 16) | (x & 65535)) as isize
}

fn click(ui: &Ui, x: i32, row: usize, keys: u32, double: bool) {
    let mut r = RECT::default();
    assert_ne!(
        send(ui.list, LVM_GETITEMRECT, row, &mut r as *mut _ as _),
        0
    );
    let lp = point(ui.scale.get().px(x), (r.top + r.bottom) / 2);
    let msg = if double {
        WM_LBUTTONDBLCLK
    } else {
        WM_LBUTTONDOWN
    };
    send(ui.list, msg, (keys | 1) as _, lp);
    send(ui.list, WM_LBUTTONUP, keys as _, lp);
}

#[test]
fn two_clicks_on_any_column_clear_selection_and_actions() {
    for dpi in [96, 120, 144, 192] {
        let ui = window(dpi);
        for open in [true, false] {
            if !open {
                ui.handle_command(HIDE_PATHS);
            }
            let width = client(ui.list).right;
            let columns = ui.layout.get().columns;
            for x in [22, 58, 125, 260, 405, 550, 650, 815, 930, 1002] {
                if ui.scale.get().px(x) >= width {
                    continue;
                }
                for double in [false, true] {
                    click(&ui, x, 1, 0, false);
                    assert_eq!(ui.indices(), [1], "{x} at {dpi}");
                    assert_eq!(ui.sidebar.has_preview(), open);
                    assert_eq!(client(ui.list).right, width);
                    assert_eq!(ui.layout.get().columns, columns);
                    assert_ne!(unsafe { IsWindowEnabled(ui.button(UNINSTALL)) }, 0);
                    click(&ui, x, 1, 0, double);
                    assert!(ui.indices().is_empty(), "{x} at {dpi}, double={double}");
                    assert_eq!(ui.sidebar.visible(), open);
                    assert!(!ui.sidebar.has_preview());
                    assert_eq!(client(ui.list).right, width);
                    for id in [UNINSTALL, SCAN, FORCE, DETAILS, FOLDER] {
                        assert_eq!(unsafe { IsWindowEnabled(ui.button(id)) }, 0, "{id}");
                    }
                    assert!(!ui.confirming.get() && !ui.running.get());
                }
            }
        }
        unsafe { DestroyWindow(ui.hwnd) };
    }
}

#[test]
fn range_anchor_and_independent_checks_follow_the_software_through_sort() {
    let ui = window(96);
    click(&ui, 99, 1, 0, false);
    click(&ui, 22, 4, 0, false);
    click(&ui, 99, 6, MK_CONTROL, false);
    assert_eq!(ui.indices(), [1, 4, 6]);
    click(&ui, 58, 4, 0, false);
    assert_eq!(ui.indices(), [1, 6]);
    click(&ui, 99, 7, MK_SHIFT | MK_CONTROL, false);
    assert_eq!(ui.indices(), [1, 4, 5, 6, 7]);
    click(&ui, 99, 2, MK_SHIFT, false);
    assert_eq!(ui.indices(), [2, 3, 4]);
    assert_eq!((ui.anchor(), ui.focused()), (Some(4), Some(2)));
    ui.handle_command(FIRST_COL);
    assert_eq!(ui.indices(), [13, 14, 15]);
    assert_eq!((ui.anchor(), ui.focused()), (Some(13), Some(15)));
    click(&ui, 99, 11, MK_SHIFT, false);
    assert_eq!(ui.indices(), [11, 12, 13]);
    click(&ui, 99, 10, 0, false);
    assert_eq!(ui.indices(), [10]);
    ui.handle_command(USER);
    assert_eq!((ui.anchor(), ui.focused()), (None, None));
    assert_eq!(ui.selection_count(), 0);
    ui.handle_command(ALL);
    click(&ui, 99, 2, MK_SHIFT, false);
    assert_eq!(ui.indices(), [2]);
    unsafe { DestroyWindow(ui.hwnd) };
}

#[test]
fn empty_area_search_decoration_and_keyboard_are_predictable() {
    let ui = window(120);
    ui.update_model(
        |m| m.replace(examples().into_iter().take(3).collect()),
        false,
    );
    click(&ui, 100, 1, 0, false);
    assert!(ui.sidebar.has_preview());
    for (x, y, keys) in [
        (-1, 5, 0),
        (5, -1, 0),
        (5, 250, MK_CONTROL),
        (5, 250, MK_SHIFT),
    ] {
        send(ui.list, WM_LBUTTONDOWN, keys as _, point(x, y));
        assert_eq!(ui.indices(), [1]);
    }
    send(ui.list, WM_LBUTTONDOWN, 1, point(33, 250));
    assert_eq!(ui.selection_count(), 0);
    assert!(ui.sidebar.visible() && !ui.sidebar.has_preview());
    let key = |vk: u16, lp| {
        ui.shortcut(&MSG {
            hwnd: ui.list,
            message: WM_KEYDOWN,
            wParam: vk as _,
            lParam: lp,
            ..Default::default()
        })
    };
    assert!(key(VK_SPACE, 1));
    assert!(key(VK_SPACE, 1 | 1 << 30));
    assert_eq!(ui.indices(), [0]);
    send(ui.list, WM_KEYDOWN, VK_DOWN as _, 1);
    assert_eq!(ui.indices(), [1]);
    assert!(key(VK_SPACE, 1));
    assert_eq!(ui.selection_count(), 0);
    assert_eq!(ui.focused(), Some(1));
    assert!(key(VK_SPACE, 1));
    assert_eq!(ui.indices(), [1]);
    assert!(key(VK_ESCAPE, 1));
    assert_eq!(ui.selection_count(), 0);
    let search = ui.layout.get().search;
    for x in [search.left + 3, search.right - 10] {
        unsafe { SetFocus(ui.list) };
        send(ui.hwnd, WM_LBUTTONDOWN, 1, point(x, search.top + 4));
        assert_eq!(unsafe { GetFocus() }, ui.edit);
    }
    ui.select(Some(1));
    unsafe { SetWindowTextW(ui.edit, w!("Atlas")) };
    assert_eq!((ui.anchor(), ui.focused()), (None, None));
    assert_eq!(ui.selection_count(), 0);
    assert!(key(VK_ESCAPE, 1));
    assert!(ui.model.borrow().query.is_empty());
    assert!(ui.indices().is_empty());
    unsafe { DestroyWindow(ui.hwnd) };
}

#[test]
fn read_only_components_do_not_enable_batch_actions() {
    let ui = window(96);
    let mut items = examples();
    for item in items.iter_mut().take(2) {
        item.data.component = true;
        item.issue = crate::command::unavailable(&item.data);
    }
    ui.update_model(
        |m| {
            m.show_components = true;
            m.replace(items)
        },
        false,
    );
    ui.toggle(0);
    ui.toggle(1);
    let enabled = |id| unsafe { IsWindowEnabled(ui.button(id)) != 0 };
    assert!(!enabled(SCAN) && !enabled(UNINSTALL));
    ui.handle_command(SCAN);
    assert!(!ui.running.get());
    ui.toggle(2);
    assert!(enabled(SCAN) && enabled(UNINSTALL));
    unsafe { DestroyWindow(ui.hwnd) };
}

#[test]
fn automatic_resort_and_dpi_change_do_not_pull_back_to_offscreen_selection() {
    let ui = window(96);
    ui.update_model(
        |m| {
            m.replace(
                (0..100)
                    .map(|i| {
                        catalog::Item::new(catalog::fixture(
                            &format!("App {i:03}"),
                            "Publisher",
                            "1",
                            None,
                            false,
                        ))
                    })
                    .collect(),
            );
            m.set_sort(catalog::Column::Size);
        },
        false,
    );
    ui.select(Some(85));
    ui.scroll_to_top(25);
    assert_eq!(ui.top_row(), Some(25));
    ui.model.borrow_mut().items[85].set_estimate(987654);
    ui.resort_after_estimate();
    assert_eq!(ui.entry().unwrap().name, "App 085");
    assert_eq!(ui.indices(), [0]);
    assert_eq!(ui.top_row(), Some(26));
    let suggested = rect(0, 0, 1550, 1080);
    send(
        ui.hwnd,
        WM_DPICHANGED,
        144 | 144 << 16,
        &suggested as *const _ as _,
    );
    assert!(!ui.scanning.get());
    assert_eq!(ui.model.borrow().estimated_sizes, 1);
    assert_eq!(ui.top_row(), Some(26));
    assert_eq!(ui.indices(), [0]);
    unsafe { DestroyWindow(ui.hwnd) };
}

#[test]
fn partially_visible_last_row_stays_under_the_pointer() {
    let ui = window(96);
    let y = client(ui.list).bottom - 1;
    let p = POINT { x: 90, y };
    let row = ui.hit_row(p).unwrap();
    assert!(ui.bounds(row).unwrap().bottom > y + 1);
    for msg in [WM_LBUTTONDOWN, WM_LBUTTONDBLCLK] {
        send(ui.list, msg, 1, point(p.x, p.y));
        send(ui.list, WM_LBUTTONUP, 0, point(p.x, p.y));
        assert_eq!(ui.hit_row(p), Some(row));
    }
    assert!(ui.indices().is_empty());
    unsafe { DestroyWindow(ui.hwnd) };
}

#[test]
fn fast_second_click_operates_reversible_toolbar_controls() {
    let ui = window(96);
    let press = |id, down| {
        let button = ui.button(id);
        let r = client(button);
        let lp = point(r.right / 2, r.bottom / 2);
        send(button, down, 1, lp);
        send(button, WM_LBUTTONUP, 0, lp);
    };
    press(SELECT_ALL, WM_LBUTTONDOWN);
    assert_eq!(ui.selection_count(), 18);
    assert_ne!(unsafe { IsWindowEnabled(ui.button(PATHS)) }, 0);
    press(PATHS, WM_LBUTTONDOWN);
    assert!(!ui.sidebar.visible());
    assert_eq!(ui.selection_count(), 18);
    press(SELECT_ALL, WM_LBUTTONDBLCLK);
    assert_eq!(ui.selection_count(), 0);
    assert_eq!((ui.anchor(), ui.focused()), (None, None));
    assert_ne!(unsafe { IsWindowEnabled(ui.button(PATHS)) }, 0);
    press(PATHS, WM_LBUTTONDOWN);
    assert!(ui.sidebar.visible() && !ui.sidebar.has_preview());
    press(PATHS, WM_LBUTTONDBLCLK);
    assert!(!ui.sidebar.visible());
    unsafe { DestroyWindow(ui.hwnd) };
}

#[test]
fn right_click_keeps_the_last_partial_row_and_headers_in_place() {
    // Observe the real button-up -> WM_CONTEXTMENU route without showing a
    // blocking system menu or executing any command.
    thread_local! { static MENUS: Cell<u32> = const { Cell::new(0) }; }
    unsafe extern "system" fn observe(
        hwnd: HWND,
        msg: u32,
        wp: WPARAM,
        lp: LPARAM,
        list: usize,
        _: usize,
    ) -> LRESULT {
        if msg == WM_CONTEXTMENU && wp == list {
            MENUS.with(|n| n.set(n.get() + 1));
            return 0;
        }
        unsafe { DefSubclassProc(hwnd, msg, wp, lp) }
    }
    let ui = window(96);
    assert_ne!(
        unsafe { SetWindowSubclass(ui.hwnd, Some(observe), ui.list as usize, 0) },
        0
    );
    let narrow = client(ui.list).right;
    for open in [true, false] {
        if !open {
            ui.handle_command(HIDE_PATHS);
            assert!(client(ui.list).right > narrow);
        }
        let viewport = client(ui.list);
        let columns = ui.layout.get().columns;
        let p = POINT {
            x: viewport.right - 1,
            y: viewport.bottom - 1,
        };
        let row = ui.hit_row(p).unwrap();
        assert!(ui.bounds(row).unwrap().bottom > viewport.bottom);
        let before = MENUS.get();
        send(ui.list, WM_RBUTTONDOWN, MK_RBUTTON as _, point(p.x, p.y));
        assert_eq!(ui.indices(), [row]);
        assert_eq!(ui.hit_row(p), Some(row));
        assert_eq!(ui.sidebar.has_preview(), open);
        assert_eq!(MENUS.get(), before);
        send(ui.list, WM_RBUTTONUP, 0, point(p.x, p.y));
        assert_eq!(MENUS.get(), before + 1);
        assert_eq!(client(ui.list).right, viewport.right);
        assert_eq!(ui.layout.get().columns, columns);
        let selected = ui.entry().unwrap();
        ui.handle_command(FIRST_COL);
        assert_eq!(ui.entry(), Some(selected));
        assert_eq!(ui.sidebar.visible(), open);
        assert_eq!(ui.sidebar.has_preview(), open);
        assert_eq!(ui.layout.get().columns, columns);
        ui.select(None);
        ui.scroll_to_top(0);
    }
    unsafe { DestroyWindow(ui.hwnd) };
}

#[test]
fn right_click_preserves_multi_selection_and_the_sidebar_setting() {
    let ui = window(144);
    let press = |msg| send(ui.list, msg, MK_RBUTTON as _, point(90, 10));
    for msg in [WM_RBUTTONDOWN, WM_RBUTTONDBLCLK] {
        press(msg);
        assert_eq!(ui.indices(), [0]);
        assert!(ui.sidebar.has_preview());
        if msg == WM_RBUTTONDOWN {
            click(&ui, 100, 1, 0, false);
        } else {
            send(ui.list, WM_KEYDOWN, VK_DOWN as _, 1);
        }
        assert_eq!(ui.indices(), [1]);
        assert!(ui.sidebar.has_preview());
        click(&ui, 22, 0, 0, false);
        press(msg);
        assert_eq!(ui.indices(), [0, 1]);
        assert!(ui.sidebar.visible() && !ui.sidebar.has_preview());
        ui.select(None);
    }
    press(WM_RBUTTONDOWN);
    ui.handle_command(PATHS);
    assert!(!ui.sidebar.visible() && !ui.sidebar.has_preview());
    click(&ui, 100, 1, 0, false);
    assert!(!ui.sidebar.visible());
    ui.handle_command(PATHS);
    assert!(ui.sidebar.visible() && ui.sidebar.has_preview());
    unsafe { DestroyWindow(ui.hwnd) };
}

#[test]
fn disabled_or_hidden_toolbar_buttons_return_focus_to_content() {
    let ui = window(96);
    ui.select(Some(1));
    unsafe { SetFocus(ui.button(FOLDER)) };
    place(ui.hwnd, rect(0, 0, 750, 560));
    assert_eq!(unsafe { GetFocus() }, ui.list);
    unsafe { SetFocus(ui.button(REFRESH)) };
    ui.scanning.set(true);
    ui.actions();
    assert_eq!(unsafe { GetFocus() }, ui.list);
    ui.scanning.set(false);
    ui.update_model(|m| m.replace(Vec::new()), false);
    unsafe { SetFocus(ui.button(REFRESH)) };
    ui.scanning.set(true);
    ui.actions();
    assert_eq!(unsafe { GetFocus() }, ui.edit);
    unsafe { DestroyWindow(ui.hwnd) };
}
