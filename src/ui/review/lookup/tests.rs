use super::*;
use crate::{
    catalog::{Item, fixture},
    ui::tests::capture_window,
};
use std::time::{Duration, Instant};

fn apps() -> Vec<Item> {
    let app = |name, directory: &str, icon: &str, version, user| {
        let mut e = fixture(name, "Harbor", version, None, user);
        e.location = Some(directory.into());
        e.icon = icon.into();
        e.source.view = windows_sys::Win32::System::Registry::KEY_WOW64_64KEY;
        Item::new(e)
    };
    vec![
        app(
            "Harbor Mail",
            r"D:\Apps\Harbor",
            r#""D:\Apps\Harbor\bin\mail.exe",0"#,
            "2.2.0",
            false,
        ),
        app("Harbor Calendar", r"D:\Apps\Harbor\bin", "", "1.8.1", true),
        app("Harbor Sync", r"D:\Apps\Harbor", "", "1.0.0", false),
        app("Lumen Photo", r"D:\Apps\Lumen Photo", "", "3.1.2", true),
    ]
}

fn dialog(ui: &Ui) -> Box<Dialog> {
    Dialog::create(
        ui,
        "路径反查",
        "",
        guidance(),
        Some("卸载预检"),
        View::Lookup,
    )
    .unwrap()
}

fn capture(d: &Dialog, tag: &str) {
    capture_window(
        d.hwnd,
        IDS.into_iter()
            .chain([LOCATE, INPUT, SEARCH, MEASURE])
            .map(|id| d.get(id))
            .filter(|h| !h.is_null()),
        tag,
    );
}

fn wait_for_lookup(d: &Dialog) {
    let start = Instant::now();
    while d.rows.borrow()[0].title == "正在反查" {
        let mut msg = MSG::default();
        unsafe {
            while PeekMessageW(&mut msg, d.hwnd, 0, 0, PM_REMOVE) != 0 {
                DispatchMessageW(&msg);
            }
        }
        assert!(start.elapsed() < Duration::from_secs(10));
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn editing_cancels_old_links_and_only_latest_request_can_navigate() {
    let ui = Ui::new().unwrap();
    let apps = apps();
    let mail = apps[0].data.source.clone();
    ui.update_model(|m| m.replace(apps), false);
    ui.handle_command(USER);
    ui.select(Some(0));
    ui.toggle(1);
    assert_eq!(ui.selection_count(), 2);
    let d = dialog(&ui);
    assert!(d.lookup.as_ref().unwrap().worker.borrow().is_none());
    assert!(!d.has_checks() && !d.can_accept());
    d.lookup_input(Ok(r"D:\Apps\Lumen Photo".into()));
    d.lookup_input(Ok(r"D:\Apps\Harbor\bin\mail.exe".into()));
    wait_for_lookup(&d);
    assert_eq!(d.rows.borrow()[0].title, "Harbor Mail");
    assert!(d.can_accept() && d.change_target() == Some(0));
    unsafe {
        SetWindowTextW(d.get(INPUT), w!("D:\\Elsewhere"));
    }
    assert!(d.change_target().is_none() && !d.can_accept());
    d.command(ACCEPT);
    d.command(LOCATE);
    d.command(PURGE);
    assert_eq!(d.result.get(), 0);
    d.lookup_input(Err("测试无效输入"));
    assert!(d.rows.borrow()[0].detail.contains("测试无效输入"));
    assert!(d.lookup_choice().is_none());
    d.lookup_input(Ok(r"D:\Apps\Harbor\bin\mail.exe".into()));
    wait_for_lookup(&d);
    d.command(ACCEPT);
    let (Route::App(source), preview) = d.lookup_choice().unwrap() else {
        panic!()
    };
    assert!(preview && source == mail);
    drop(d);
    ui.locate_app(&source);
    assert_eq!(ui.selection_count(), 1);
    assert_eq!(ui.entry().unwrap().source, mail);
    unsafe {
        DestroyWindow(ui.hwnd);
    }
}

#[test]
fn receipt_only_lookup_explains_why_a_path_remains_and_never_offers_preflight() {
    let ui = Ui::new().unwrap();
    ui.scale_controls(Scale(96));
    ui.choose_theme(Some(false));
    let scan = cleanup::sample_scan();
    let mut keep = cleanup::KeepList::default();
    keep.add(scan.items[0].keep_path().unwrap());
    let mut receipt = receipts::Receipt::new(receipts::Kind::Single, "Harbor Mail", 1);
    receipt.date = "2026-12-25 16:48:23".into();
    receipt.scan(&scan, &keep, &[], false);
    ui.history.append(&receipt).unwrap();
    let path = r"C:\Users\Example\AppData\Roaming\Harbor Mail\Profiles\main.db";
    let d = dialog(&ui);
    d.lookup_input(Ok(path.into()));
    wait_for_lookup(&d);
    assert_eq!(d.rows.borrow().len(), 1);
    assert!(d.rows.borrow()[0].detail.contains("已保留"));
    assert!(d.rows.borrow()[0].detail.contains("与本次保留清单重叠"));
    assert!(!d.rows.borrow()[0].detail.contains("Harbor Calendar"));
    assert!(d.is_receipt_hit() && !d.can_accept());
    assert_eq!(d.link_text(), "查看卸载回执");
    for id in [ACCEPT, MEASURE, PURGE, TOGGLE] {
        assert_eq!(
            unsafe { GetWindowLongW(d.get(id), GWL_STYLE) } as u32 & WS_VISIBLE,
            0
        );
        d.command(id);
    }
    assert_eq!(d.result.get(), 0);
    capture(&d, "lookup-receipt");
    d.command(LOCATE);
    let (Route::Receipt(actual), false) = d.lookup_choice().unwrap() else {
        panic!()
    };
    assert_eq!(*actual, receipt);
    drop(d);

    // A new installation at the old location and its historical receipt
    // stay separate. Selecting a receipt must revoke the live app action.
    let mut current = fixture("Harbor Mail", "Harbor", "3.0", None, true);
    current.location = Some(scan.items[0].detail().into());
    ui.update_model(|m| m.replace(vec![Item::new(current)]), false);
    ui.sidebar.clear_cache();
    let d = dialog(&ui);
    d.lookup_input(Ok(path.into()));
    wait_for_lookup(&d);
    assert_eq!(d.rows.borrow().len(), 2);
    assert!(d.can_accept());
    send(d.get(ROWS), LB_SETCURSEL, 1, 0);
    d.update_detail();
    assert!(d.is_receipt_hit() && !d.can_accept());
    d.command(ACCEPT);
    assert_eq!(d.result.get(), 0);
    send(d.get(ROWS), LB_SETCURSEL, 0, 0);
    d.update_detail();
    assert!(d.can_accept() && !d.is_receipt_hit());
    assert_eq!(d.link_text(), "在列表中定位");
    assert_ne!(
        unsafe { GetWindowLongW(d.get(ACCEPT), GWL_STYLE) } as u32 & WS_VISIBLE,
        0
    );
    ui.history.clear().unwrap();
    d.search_path();
    wait_for_lookup(&d);
    assert_eq!(d.rows.borrow().len(), 1);
    assert!(d.can_accept());
    drop(d);
    unsafe {
        DestroyWindow(ui.hwnd);
    }
}

#[test]
fn a_verified_folder_can_only_open_its_own_recovery_entry() {
    let ui = Ui::new().unwrap();
    ui.scale_controls(Scale(96));
    ui.choose_theme(Some(false));
    let d = dialog(&ui);
    let item = Isolation::sample();
    let expected = item.record.clone();
    unsafe {
        SetWindowTextW(
            d.get(INPUT),
            wide(&item.folder.display().to_string()).as_ptr(),
        );
    }
    let (text, rows) = isolated(item);
    assert!(rows[0].detail.contains("已有内容"));
    assert!(rows[0].detail.contains(&expected.detail()));
    d.replace_lookup(text, rows);
    assert!(d.is_isolation() && !d.can_accept());
    assert_ne!(
        unsafe { GetWindowLongW(d.get(MEASURE), GWL_STYLE) } as u32 & WS_VISIBLE,
        0
    );
    d.show_space(
        Isolation::sample(),
        Some(cleanup::Estimate {
            bytes: 57_671_680,
            complete: true,
        }),
    );
    assert_eq!(d.link_text(), "打开恢复中心");
    assert_eq!(
        unsafe { GetWindowLongW(d.get(ACCEPT), GWL_STYLE) } as u32 & WS_VISIBLE,
        0
    );
    capture(&d, "lookup-recovery");
    d.command(ACCEPT);
    d.command(PURGE);
    assert_eq!(d.result.get(), 0);
    d.command(LOCATE);
    let (Route::Recovery(actual), false) = d.lookup_choice().unwrap() else {
        panic!()
    };
    assert_eq!(*actual, expected);
    drop(d);
    let d = dialog(&ui);
    let (text, rows) = isolated(Isolation::sample());
    d.replace_lookup(text, rows);
    unsafe {
        SetWindowTextW(d.get(INPUT), w!("D:\\Apps\\Other"));
    }
    assert_eq!(d.link_text(), "在列表中定位");
    assert!(!d.is_isolation() && d.change_target().is_none());
    drop(d);
    unsafe {
        DestroyWindow(ui.hwnd);
    }
}

#[test]
fn recovery_size_is_explicit_scoped_to_focus_and_independent_of_checks() {
    let ui = Ui::new().unwrap();
    ui.scale_controls(Scale(96));
    ui.choose_theme(Some(false));
    let sample = Isolation::sample();
    let rows = vec![
        Row::recovery_item(&sample.record, true),
        Row::recovery(
            "注册表   ·   Harbor Mail   ·   2026-12-25 16:48:23".into(),
            r"HKCU\Software\Harbor Mail  [64 位]".into(),
            true,
        ),
    ];
    let d = Dialog::create(
        &ui,
        "恢复中心   ·   2 项",
        "隔离项仍占用原磁盘空间。恢复不会覆盖同名文件。永久清理后无法撤销。",
        rows,
        Some("恢复所选"),
        View::Recovery,
    )
    .unwrap();
    let panel = d.lookup.as_ref().unwrap();
    assert!(panel.worker.borrow().is_none() && panel.apps.is_empty());
    assert!(d.selected().is_empty() && !d.can_accept());
    assert_ne!(
        unsafe { GetWindowLongW(d.get(MEASURE), GWL_STYLE) } as u32 & WS_VISIBLE,
        0
    );
    let body = || {
        let mut buf = vec![0u16; 1024];
        let n = unsafe { GetWindowTextW(d.get(INFO), buf.as_mut_ptr(), buf.len() as i32) };
        String::from_utf16(&buf[..n as usize]).unwrap()
    };
    d.show_space(
        Isolation::sample(),
        Some(cleanup::Estimate {
            bytes: 57_671_680,
            complete: true,
        }),
    );
    assert!(body().contains("55 MB") && body().contains("已占用"));
    capture(&d, "recovery-space");
    d.update_detail();
    d.toggle(0);
    assert!(body().contains("55 MB"));
    d.toggle(0);
    place(d.hwnd, rect(0, 0, 584, 406));
    d.layout();
    assert!(client(d.get(ROWS)).bottom >= d.row_height());
    assert!(body().starts_with("目录估算"));
    capture(&d, "recovery-space-small");
    place(d.hwnd, rect(0, 0, 1170, 890));
    d.rescale(Scale(144));
    capture(&d, "recovery-space-dpi");
    d.show_space(
        Isolation::sample(),
        Some(cleanup::Estimate {
            bytes: 0,
            complete: false,
        }),
    );
    assert!(body().contains("不完整"));
    d.show_space(Isolation::sample(), None);
    assert!(body().contains("无法估算"));
    d.measure_error("无法复核");
    assert!(body().contains("无法复核") && body().contains(&sample.record.detail()));
    assert!(d.selected().is_empty() && !d.can_accept());
    d.toggle(1);
    unsafe { SetFocus(d.get(MEASURE)) };
    d.command(MEASURE);
    let seq = panel.version.load(Ordering::Relaxed);
    assert_eq!(unsafe { IsWindowEnabled(d.get(MEASURE)) }, 0);
    assert_eq!(unsafe { GetFocus() }, d.get(ROWS));
    send(d.get(ROWS), LB_SETCURSEL, 1, 0);
    d.update_detail();
    panel
        .answers
        .0
        .send((
            seq,
            Ok(Found::Measured(Box::new(Isolation::sample()), None)),
        ))
        .unwrap();
    d.receive_lookup();
    assert!(body().starts_with("HKCU"));
    assert_eq!(
        unsafe { GetWindowLongW(d.get(MEASURE), GWL_STYLE) } as u32 & WS_VISIBLE,
        0
    );
    d.command(MEASURE);
    assert_eq!(d.selected(), [1]);
    assert_eq!(d.result.get(), 0);
    drop(d);
    unsafe {
        DestroyWindow(ui.hwnd);
    }
}

#[test]
fn reports_keep_old_and_component_rows_read_only_at_each_scale() {
    let ui = Ui::new().unwrap();
    ui.scale_controls(Scale(96));
    let mut apps = apps();
    apps[2].data.component = true;
    let mut old = apps[0].data.clone();
    old.name = "Harbor Reader".into();
    old.source.key = "Retired".into();
    let mut snapshot = compare::Snapshot::capture(&[Item::new(old)]);
    snapshot.time = "2026-12-25 14:32:08".into();
    ui.update_model(|m| m.replace(apps), false);
    let path = r"D:\Apps\Harbor\bin\mail.exe";
    for dark in [false, true] {
        ui.choose_theme(Some(dark));
        let d = dialog(&ui);
        assert!(d.change_target().is_none());
        assert_eq!(unsafe { IsWindowEnabled(d.get(ACCEPT)) }, 0);
        capture(
            &d,
            if dark {
                "lookup-start-dark"
            } else {
                "lookup-start"
            },
        );
        unsafe {
            SetWindowTextW(d.get(INPUT), wide(path).as_ptr());
        }
        let (caption, rows) = render(lookup::sample(
            path,
            &ui.catalog_snapshot(),
            snapshot.clone(),
        ));
        assert_eq!(rows.len(), 4);
        assert!(rows[0].detail.contains("图标文件") && rows[0].detail.contains("可能涉及共用目录"));
        assert!(rows[3].detail.contains(&snapshot.time));
        d.replace_lookup(caption, rows);
        capture(&d, if dark { "lookup-dark" } else { "lookup" });
        let select = |i| {
            send(d.get(ROWS), LB_SETCURSEL, i, 0);
            d.update_detail();
        };
        for index in [2, 3] {
            select(index);
            assert!(!d.can_accept() && d.change_target().is_none());
            assert_eq!(unsafe { IsWindowEnabled(d.get(LOCATE)) }, 0);
            for cmd in [ACCEPT, LOCATE, PURGE, TOGGLE] {
                d.command(cmd);
            }
            assert_eq!(d.result.get(), 0);
        }
        place(d.hwnd, rect(0, 0, 584, 406));
        d.layout();
        let mut current = RECT::default();
        let list = d.get(ROWS);
        assert_eq!(send(list, LB_GETCURSEL, 0, 0), 3);
        send(list, LB_GETITEMRECT, 3, &mut current as *mut _ as _);
        assert!(current.top >= 0 && current.bottom <= client(list).bottom);
        assert!(client(d.get(INPUT)).right > 300 && client(d.get(INFO)).bottom > 100);
        if !dark {
            capture(&d, "lookup-small");
        }
        place(d.hwnd, rect(0, 0, 1312, 936));
        d.rescale(Scale(144));
        select(1);
        if dark {
            capture(&d, "lookup-dpi");
        }
        d.command(LOCATE);
        let action = d.lookup_choice().unwrap();
        assert!(matches!(action.0, Route::App(source) if source.user) && !action.1);
        if dark {
            unsafe {
                SetWindowTextW(d.get(INPUT), w!(""));
            }
            assert_eq!(
                send(d.get(INPUT), WM_GETFONT, 0, 0),
                d.fonts.borrow().body.handle() as isize
            );
            assert_ne!(
                send(d.get(INPUT), WM_GETFONT, 0, 0),
                send(ui.edit, WM_GETFONT, 0, 0)
            );
            capture(&d, "lookup-guide-dpi");
        }
    }
    unsafe {
        DestroyWindow(ui.hwnd);
    }
}

fn drop_files(hwnd: HWND, names: &[&str]) {
    use windows_sys::Win32::{System::Memory::*, UI::Shell::DROPFILES};
    let data: Vec<u16> = names.iter().flat_map(|s| wide(s)).chain([0]).collect();
    let offset = size_of::<DROPFILES>();
    unsafe {
        let handle = GlobalAlloc(GHND, offset + data.len() * 2);
        assert!(!handle.is_null());
        let ptr = GlobalLock(handle).cast::<u8>();
        assert!(!ptr.is_null());
        ptr.cast::<DROPFILES>().write(DROPFILES {
            pFiles: offset as u32,
            fWide: 1,
            ..Default::default()
        });
        std::ptr::copy_nonoverlapping(data.as_ptr(), ptr.add(offset).cast(), data.len());
        GlobalUnlock(handle);
        // WM_DROPFILES transfers ownership. The receiving window must DragFinish.
        send(hwnd, WM_DROPFILES, handle as usize, 0);
    }
}

#[test]
fn query_icon_and_padding_focus_the_edit_without_intercepting_other_clicks() {
    let ui = Ui::new().unwrap();
    let d = dialog(&ui);
    let area = d.query_box(client(d.hwnd));
    for x in [area.left + 10, area.right - 2] {
        unsafe { SetFocus(d.get(ROWS)) };
        let click = |y| send(d.hwnd, WM_LBUTTONDOWN, 1, ((y << 16) | x) as isize);
        click(area.bottom + 1);
        assert_eq!(unsafe { GetFocus() }, d.get(ROWS));
        click((area.top + area.bottom) / 2);
        assert_eq!(unsafe { GetFocus() }, d.get(INPUT));
    }
    drop(d);
    unsafe { DestroyWindow(ui.hwnd) };
}

#[test]
fn native_drop_accepts_a_single_path_and_never_acts_on_multi_drop_or_a_miss() {
    let ui = Ui::new().unwrap();
    ui.update_model(|m| m.replace(apps()), false);
    let text = r#""D:\Apps\Harbor\bin\mail.exe""#;
    for query in ["1:23", "A:B", "C++", "D:relative", "notes", ""] {
        assert!(!Ui::looks_like_path(query));
    }
    for query in [text, "e:/Apps/Files", r"\\server\share", r" D:\Apps"] {
        assert!(Ui::looks_like_path(query));
    }
    unsafe {
        SetWindowTextW(ui.edit, wide(text).as_ptr());
    }
    assert_eq!(ui.query_path().unwrap(), text);
    assert!(ui.model.borrow().visible.is_empty());
    unsafe {
        SetFocus(ui.edit);
    }
    assert!(ui.shortcut(&MSG {
        hwnd: ui.edit,
        message: WM_KEYDOWN,
        wParam: VK_RETURN as usize,
        ..Default::default()
    }));
    assert_eq!(ui.query_path().unwrap(), text);
    assert!(ui.idle() && !ui.confirming.get());
    let d = dialog(&ui);
    assert_ne!(
        unsafe { GetWindowLongW(ui.hwnd, GWL_EXSTYLE) } as u32 & WS_EX_ACCEPTFILES,
        0
    );
    assert_ne!(
        unsafe { GetWindowLongW(d.hwnd, GWL_EXSTYLE) } as u32 & WS_EX_ACCEPTFILES,
        0
    );
    unsafe { SetFocus(d.get(ROWS)) };
    drop_files(d.hwnd, &[r"D:\Apps\Harbor\bin\邮件.dll"]);
    wait_for_lookup(&d);
    assert_eq!(unsafe { GetFocus() }, d.get(INPUT));
    assert_eq!(d.rows.borrow()[0].title, "Harbor Calendar");
    assert!(d.rows.borrow()[0].detail.contains("邮件.dll"));
    unsafe { SetFocus(d.get(LOCATE)) };
    drop_files(d.hwnd, &[r"D:\Apps\Harbor", r"D:\Apps\Lumen Photo"]);
    assert_eq!(unsafe { GetFocus() }, d.get(INPUT));
    assert!(d.change_target().is_none());
    assert!(d.rows.borrow()[0].detail.contains("一次只能"));
    let (caption, rows) = render(lookup::sample(
        r"D:\Unknown",
        &[],
        compare::Snapshot::capture(&[]),
    ));
    d.replace_lookup(caption, rows);
    assert!(d.rows.borrow()[0].detail.contains("不代表"));
    assert!(d.change_target().is_none() && !d.can_accept());
    drop(d);
    drop_files(ui.hwnd, &[r"D:\Apps\Harbor"]);
    assert!(ui.idle() && !ui.confirming.get());
    assert_eq!(ui.query_path().unwrap(), text);
    assert_eq!(ui.selection_count(), 0);
    unsafe {
        DestroyWindow(ui.hwnd);
    }
}
