use super::*;
use crate::ui::tests::{capture, examples};
use std::time::{Duration, Instant};

fn sample_paths() -> Arc<cleanup::Preview> {
    let scan = cleanup::sample_scan();
    let mut p = cleanup::Preview::default();
    p.install_index = Some(0);
    p.paths = vec![
        cleanup::PreviewPath {
            label: "安装目录",
            path: r"C:\Program Files\Harbor Mail".into(),
            reason: "与登记的安装位置一致".into(),
            policy: cleanup::PathPolicy::CanKeep(cleanup::test_folder(
                r"C:\Program Files\Harbor Mail",
            )),
        },
        cleanup::PreviewPath {
            label: "关联目录",
            path: r"C:\Users\Example\AppData\Roaming\Harbor Mail".into(),
            reason: "软件名匹配，需核对内容".into(),
            policy: cleanup::PathPolicy::CanKeep(scan.items[0].keep_path().unwrap()),
        },
        cleanup::PreviewPath {
            label: "软件设置",
            path: r"HKCU\Software\Harbor Mail  [64 位]".into(),
            reason: "软件名匹配，可能含个人设置".into(),
            policy: cleanup::PathPolicy::CanKeep(scan.items[1].keep_path().unwrap()),
        },
    ];
    Arc::new(p)
}

fn sidebar_with_paths() -> Rc<Ui> {
    let ui = Ui::new().unwrap();
    ui.scale_controls(Scale(96));
    place(ui.hwnd, rect(0, 0, 1050, 720));
    ui.update_model(|m| m.replace(examples()), false);
    ui.select(Some(7));
    ui.sidebar.cancel(ui.hwnd);
    let id = ui.sidebar.version.load(Ordering::Relaxed);
    ui.receive_paths(id, sample_paths());
    ui.receive_estimate(id, None);
    ui
}

#[test]
fn cached_paths_move_with_the_panel_and_stop_accepting_actions_on_close() {
    let ui = sidebar_with_paths();
    let folder = ui.selected_folder().unwrap();
    for dark in [false, true] {
        ui.choose_theme(Some(dark));
        ui.handle_command(HIDE_PATHS);
        ui.configure_motion(Some(true));
        ui.handle_command(PATHS);
        assert!(ui.motion.panel() < 0.5 && ui.motion.paths() < 0.5);
        assert_eq!(ui.selected_folder().as_ref(), Some(&folder));
        ui.panel_frame_at(120);
        let partial = ui.layout.get().panel;
        let full_width = Layout::panel_width(ui.scale.get(), partial.right);
        assert!(partial.right - partial.left < full_width);
        let mut list = RECT::default();
        unsafe { GetWindowRect(ui.sidebar.list.get(), &mut list) };
        assert_eq!(list.right - list.left, full_width - 1);
        capture(
            &ui,
            if dark {
                "sidebar-opening-dark"
            } else {
                "sidebar-opening"
            },
        );
        ui.configure_motion(Some(false));
        assert_eq!((ui.motion.panel(), ui.motion.paths()), (1.0, 1.0));
        assert_eq!(ui.selected_folder().as_ref(), Some(&folder));
        assert_eq!(ui.layout.get().panel.left, partial.right - full_width);
        ui.configure_motion(Some(true));
        ui.handle_command(HIDE_PATHS);
        assert!(ui.sidebar.closing.borrow().is_some());
        assert!(ui.selected_folder().is_none() && ui.selected_policy().is_none());
        ui.panel_frame_at(80);
        capture(
            &ui,
            if dark {
                "sidebar-closing-dark"
            } else {
                "sidebar-closing"
            },
        );
        ui.configure_motion(Some(false));
        assert!(ui.sidebar.closing.borrow().is_none());
        assert_eq!(ui.layout.get().list.right, partial.right);
    }
    unsafe { DestroyWindow(ui.hwnd) };
}

#[test]
fn clicking_blank_space_does_not_switch_the_path_for_keep() {
    let ui = sidebar_with_paths();
    let list = ui.sidebar.list.get();
    let h = send(list, LB_GETITEMHEIGHT, 0, 0);
    let click = |y: isize| {
        assert!(y < client(list).bottom as isize);
        let lp = (y << 16) | 12;
        send(list, WM_LBUTTONDOWN, 1, lp);
        send(list, WM_LBUTTONUP, 0, lp);
    };
    click(h + h / 2);
    let expected = &sample_paths().paths[1].path;
    assert_eq!(ui.selected_folder().as_ref(), Some(expected));
    click(h * 3 + 10);
    assert_eq!(ui.selected_folder().as_ref(), Some(expected));
    unsafe { DestroyWindow(ui.hwnd) };
}

#[test]
fn keep_targets_the_same_path_after_lookup_and_collapsing_the_sidebar() {
    let ui = sidebar_with_paths();
    let list = ui.sidebar.list.get();
    let click = |button| send(ui.button(button), BM_CLICK, 0, 0);
    send(list, LB_SETCURSEL, 1, 0);
    ui.path_selected();
    let expected = &sample_paths().paths[1].path;
    let before = ui.sidebar.version.load(Ordering::Relaxed);
    click(LOOKUP_PATH);
    assert_ne!(before, ui.sidebar.version.load(Ordering::Relaxed));
    assert_eq!(ui.selected_folder().as_ref(), Some(expected));
    unsafe { SetFocus(list) };
    click(HIDE_PATHS);
    assert!(!ui.sidebar.visible());
    assert_eq!(unsafe { GetFocus() }, ui.list);
    click(PATHS);
    assert_eq!(ui.selected_folder().as_ref(), Some(expected));
    click(KEEP_PATH);
    assert_eq!(ui.keep.borrow().paths()[0].address(), *expected);
    click(KEEP_PATH);
    assert!(ui.keep.borrow().paths().is_empty());
    unsafe { DestroyWindow(ui.hwnd) };
}

#[test]
fn restoring_a_path_follows_its_address_only_in_the_same_application() {
    let ui = sidebar_with_paths();
    let side = &ui.sidebar;
    let list = side.list.get();
    send(list, LB_SETCURSEL, 1, 0);
    ui.path_selected();
    let expected = ui.selected_folder().unwrap();
    side.cache.borrow_mut().clear();
    ui.handle_command(HIDE_PATHS);
    ui.handle_command(PATHS);
    side.cancel(ui.hwnd);
    let mut reordered = sample_paths();
    Arc::make_mut(&mut reordered).paths.swap(1, 2);
    ui.receive_paths(side.version.load(Ordering::Relaxed), reordered.clone());
    assert_eq!(send(list, LB_GETCURSEL, 0, 0), 2);
    assert_eq!(ui.selected_folder(), Some(expected));
    ui.select(Some(6));
    side.cancel(ui.hwnd);
    ui.receive_paths(side.version.load(Ordering::Relaxed), reordered);
    assert_eq!(send(list, LB_GETCURSEL, 0, 0), 0);
    unsafe { DestroyWindow(ui.hwnd) };
}

#[test]
fn lazy_worker_and_latest_selection_only() {
    let ui = Ui::new().unwrap();
    let (one, _one_key) = cleanup::fake_uninstaller(false);
    let (two, _two_key) = cleanup::fake_uninstaller(false);
    let items = [one, two].map(catalog::Item::new);
    ui.update_model(|m| m.replace(items.into()), false);
    let side = &ui.sidebar;
    let width = ui.layout.get().list.right;
    assert!(width < client(ui.hwnd).right);
    assert!(side.visible() && !side.has_preview() && !side.scheduled.get());
    ui.select_all(false);
    assert_eq!(ui.selection_count(), 2);
    assert_ne!(unsafe { IsWindowEnabled(ui.button(PATHS)) }, 0);
    send(ui.button(PATHS), BM_CLICK, 0, 0);
    assert!(!side.visible() && !side.has_preview());
    assert_eq!(ui.layout.get().list.right, client(ui.hwnd).right);
    ui.handle_command(PATHS);
    assert!(side.visible() && !side.has_preview() && !side.scheduled.get());
    assert_eq!(ui.layout.get().list.right, width);
    assert!(side.worker.borrow().is_none() && side.entries.borrow().is_none());
    assert!(side.list.get().is_null());
    ui.select(Some(0));
    let old = side.version.load(Ordering::Relaxed);
    assert!(side.scheduled.get() && side.worker.borrow().is_none());
    ui.select(Some(1));
    ui.receive_paths(old, sample_paths());
    ui.receive_estimate(
        old,
        Some(cleanup::Estimate {
            bytes: 42,
            complete: true,
        }),
    );
    assert!(side.paths.borrow().is_none());
    assert_eq!(ui.model.borrow().estimated_sizes, 0);
    // Pump the actual timer, background worker and window notification.
    let start = Instant::now();
    while side.paths.borrow().is_none() {
        let mut msg = MSG::default();
        unsafe {
            while PeekMessageW(&mut msg, ui.hwnd, 0, 0, PM_REMOVE) != 0 {
                DispatchMessageW(&msg);
            }
        }
        assert!(start.elapsed() < Duration::from_secs(15));
        thread::sleep(Duration::from_millis(10));
    }
    assert!(side.worker.borrow().is_some());
    assert!(!side.paths.borrow().as_ref().unwrap().stale);
    assert!(side.paths.borrow().as_ref().unwrap().paths.is_empty());
    ui.toggle(0);
    assert!(side.visible() && !side.has_preview() && !side.scheduled.get());
    assert_eq!(ui.layout.get().list.right, width);
    assert!(side.paths.borrow().is_none());
    ui.select(Some(1));
    assert!(
        !side.scheduled.get(),
        "cached selection must avoid another scan"
    );
    ui.refresh();
    assert!(side.visible() && !side.has_preview() && !side.scheduled.get());
    assert_eq!(ui.layout.get().list.right, width);
    unsafe {
        DestroyWindow(ui.hwnd);
    }
}

#[test]
fn shared_paths_explain_the_block_and_disable_keep() {
    let ui = Ui::new().unwrap();
    ui.choose_theme(Some(false));
    ui.scale_controls(Scale(96));
    place(ui.hwnd, rect(0, 0, 1050, 720));
    ui.update_model(|m| m.replace(examples()), false);
    ui.select(Some(7));
    ui.sidebar.cancel(ui.hwnd);
    let scan = cleanup::sample_scan();
    let shared = &scan.shared[0].1;
    let mut data = cleanup::Preview::default();
    data.paths = sample_paths().paths.clone();
    data.paths[0] = cleanup::PreviewPath {
        label: "路径重叠",
        path: shared.path.clone(),
        reason: shared.reason.clone(),
        policy: cleanup::PathPolicy::Shared,
    };
    ui.receive_paths(ui.sidebar.version.load(Ordering::Relaxed), Arc::new(data));
    assert_eq!(ui.keep_button_state(), ("自动跳过", false, false));
    assert_eq!(ui.selected_folder().as_deref(), Some(shared.path.as_str()));
    assert_ne!(
        unsafe { GetWindowLongW(ui.button(LOOKUP_PATH), GWL_STYLE) } as u32 & WS_VISIBLE,
        0
    );
    assert_eq!(unsafe { IsWindowEnabled(ui.button(KEEP_PATH)) }, 0);
    ui.handle_command(KEEP_PATH);
    assert!(ui.keep.borrow().paths().is_empty());
    ui.add_kept(scan.items[0].keep_path().into_iter());
    capture(&ui, "sidebar-shared");
    unsafe {
        DestroyWindow(ui.hwnd);
    }
}

#[test]
fn complete_partial_and_stale_sizes_preserve_selection_and_registration() {
    let ui = Ui::new().unwrap();
    ui.choose_theme(Some(false));
    ui.scale_controls(Scale(96));
    place(ui.hwnd, rect(0, 0, 1050, 720));
    ui.status.replace("已刷新  16:42".into());
    ui.update_model(|m| m.replace(examples()), false);
    ui.select(Some(7));
    let entry = ui.entry().unwrap();
    assert_eq!(entry.name, "Harbor Mail");
    let side = &ui.sidebar;
    side.cancel(ui.hwnd);
    let id = side.version.load(Ordering::Relaxed);
    let paths = sample_paths();
    ui.receive_paths(id, paths.clone());
    assert_eq!(send(side.list.get(), LB_GETCOUNT, 0, 0), 3);
    assert_eq!(
        unsafe { GetWindowTextLengthW(side.text.get()) } as usize,
        paths.paths[0].path.len()
    );
    ui.receive_estimate(
        id,
        Some(cleanup::Estimate {
            bytes: 14_041_088,
            complete: false,
        }),
    );
    assert_eq!(ui.model.borrow().items[7].amount, "—");
    assert_eq!(ui.model.borrow().estimated_sizes, 0);
    capture(&ui, "sidebar-partial");
    ui.handle_command(HIDE_PATHS);
    assert!(!side.visible());
    ui.receive_estimate(
        id,
        Some(cleanup::Estimate {
            bytes: 1,
            complete: true,
        }),
    );
    assert_eq!(ui.model.borrow().estimated_sizes, 0);
    ui.handle_command(PATHS);
    assert!(side.visible() && !side.scheduled.get());
    let id = side.version.load(Ordering::Relaxed);
    ui.receive_estimate(
        id,
        Some(cleanup::Estimate {
            bytes: 182_452_224,
            complete: true,
        }),
    );
    assert_eq!(ui.model.borrow().items[7].amount, "≈174 MB");
    assert_eq!(ui.model.borrow().estimated_sizes, 1);
    assert_eq!(ui.entry().unwrap(), entry);
    capture(&ui, "sidebar");
    send(side.list.get(), LB_SETCURSEL, 2, 0);
    ui.path_selected();
    assert!(ui.selected_folder().is_none());
    assert_eq!(
        unsafe { GetWindowLongW(ui.button(LOOKUP_PATH), GWL_STYLE) } as u32 & WS_VISIBLE,
        0
    );
    ui.choose_theme(Some(true));
    send(side.list.get(), LB_SETCURSEL, 1, 0);
    ui.path_selected();
    assert_eq!(
        unsafe { GetWindowTextLengthW(side.text.get()) } as usize,
        paths.paths[1].path.len()
    );
    ui.handle_command(KEEP_PATH);
    assert_eq!(ui.keep.borrow().paths().len(), 1);
    assert_eq!(ui.keep_button_state(), ("取消保留", true, true));
    capture(&ui, "sidebar-dark");
    ui.handle_command(HIDE_PATHS);
    ui.handle_command(KEEP_PATH);
    assert_eq!(ui.keep.borrow().paths().len(), 1);
    ui.handle_command(PATHS);
    send(side.list.get(), LB_SETCURSEL, 1, 0);
    ui.path_selected();
    assert_eq!(ui.keep_button_state(), ("取消保留", true, true));
    ui.handle_command(KEEP_PATH);
    assert!(ui.keep.borrow().paths().is_empty());
    assert_eq!(ui.keep_button_state(), ("清理时保留", false, true));
    ui.handle_command(FIRST_COL + 3);
    assert_eq!(ui.entry().unwrap(), entry);
    assert_eq!(side.index.get(), Some(7));
    place(ui.hwnd, rect(0, 0, 748, 420));
    ui.relayout();
    let mut current = RECT::default();
    send(
        ui.list,
        LVM_GETITEMRECT,
        ui.selected().unwrap(),
        &mut current as *mut _ as _,
    );
    assert!(current.top >= 0 && current.bottom <= client(ui.list).bottom);
    capture(&ui, "sidebar-small");
    assert!(ui.layout.get().columns[1] >= 190);
    ui.scale_controls(Scale(144));
    place(ui.hwnd, rect(0, 0, 1510, 990));
    ui.relayout();
    capture(&ui, "sidebar-dpi");
    let width = ui.layout.get().list.right;
    ui.select(None);
    assert!(side.visible() && !side.has_preview());
    assert_eq!(ui.layout.get().list.right, width);
    assert!(ui.selected_folder().is_none() && ui.selected_policy().is_none());
    ui.handle_command(HIDE_PATHS);
    assert!(!side.visible());
    assert_eq!(ui.layout.get().list.right, client(ui.hwnd).right);
    unsafe {
        DestroyWindow(ui.hwnd);
    }
}
