//! Exercise our own hidden window. Never select an entry for uninstallation from the real registry.
use super::*;
use crate::catalog::{Item, fixture};
use std::time::{Duration, Instant};

pub(super) fn examples() -> Vec<Item> {
    let rows = [
        ("Atlas Studio", "Atlas Software", "4.2.9", 873_520),
        ("Aurora PDF 阅读器", "Aurora Tools", "8.4.1", 65_536),
        ("Bluebird Music", "Bluebird", "1.1.0", 67_017),
        ("Cloud Desk", "Northwind Labs", "24.8.3.245", 152_018),
        ("Dune Browser", "Dune Software", "129.0.4", 310_014),
        ("Echo Studio", "Echo Project", "2026.1.4", 2_430_618),
        ("Fox Notes", "Fox Tools", "0.8.1", 12_345),
        ("Harbor Mail", "Harbor", "2.2", 0),
        ("Ink 画板", "Ink Studio", "9.2", 212_384),
        ("Juniper", "Juniper Labs", "22.01", 3_831),
        ("Lumen Photo", "Lumen Group", "0.8.1", 234_845),
        ("Maple Sync", "Maple Studio", "10.5.6.0", 718_482),
        ("Nova Audio", "Nova", "3.1", 172_508),
        ("Orbit 客户端", "Orbit", "7.2", 36_864),
        ("Pine Writer", "Pine", "0.7.5", 56_818),
        ("Quartz Runner", "Quartz", "2.5.6", 896_725),
        ("River Calendar", "River", "10.4", 50_100),
        ("Tide Player", "Tide Studio", "4.2", 119_104),
    ];
    rows.into_iter()
        .enumerate()
        .map(|(i, (name, publisher, version, kib))| {
            let mut item = fixture(
                name,
                publisher,
                version,
                (kib > 0).then_some(kib),
                i % 2 == 0,
            );
            item.date = format!("2026-{:02}-{:02}", 12 - i / 3, 24 - i);
            item.location = Some(std::env::current_dir().unwrap());
            if i != 0 {
                item.command = format!("\"{}\"", std::env::current_exe().unwrap().display());
            }
            if i == 6 {
                item.icon = std::env::current_dir()
                    .unwrap()
                    .join("assets/fox.ico")
                    .display()
                    .to_string();
            }
            Item::new(item)
        })
        .collect()
}

pub(super) fn capture(ui: &Ui, tag: &str) {
    capture_window(
        ui.hwnd,
        ui.buttons
            .iter()
            .copied()
            .chain([
                ui.edit,
                ui.list,
                ui.sidebar.list.get(),
                ui.sidebar.text.get(),
            ])
            .filter(|h| !h.is_null()),
        tag,
    )
}
pub(super) fn capture_window(hwnd: HWND, controls: impl Iterator<Item = HWND>, tag: &str) {
    if std::env::var_os("FOX_CAPTURE").is_none() {
        return;
    }
    let bounds = client(hwnd);
    let (w, h) = (bounds.right, bounds.bottom);
    unsafe {
        let win_dc = GetDC(hwnd);
        let dc = CreateCompatibleDC(win_dc);
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut ptr = null_mut();
        let bmp = CreateDIBSection(win_dc, &info, DIB_RGB_COLORS, &mut ptr, null_mut(), 0);
        assert!(!bmp.is_null() && !ptr.is_null());
        let old = SelectObject(dc, bmp);
        send(hwnd, WM_PRINTCLIENT, dc as usize, 0);
        for control in controls {
            assert!(print_child(hwnd, control, dc));
        }
        GdiFlush();
        let pixels = std::slice::from_raw_parts(ptr as *const u8, (w * h * 4) as usize);
        let mut rgb = Vec::with_capacity((w * h * 3) as usize);
        for px in pixels.as_chunks::<4>().0 {
            rgb.extend_from_slice(&[px[2], px[1], px[0]]);
        }
        SelectObject(dc, old);
        DeleteObject(bmp);
        DeleteDC(dc);
        ReleaseDC(hwnd, win_dc);
        let dir = std::env::var_os("FOX_CAPTURE_DIR")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| "target/previews".into());
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(format!("{tag}-{w}x{h}.rgb")), rgb).unwrap();
    }
}

#[test]
fn initial_frame_fits_the_work_area_at_different_scales() {
    for dpi in [96, 120, 144, 192] {
        let s = Scale(dpi);
        assert_eq!(
            initial_frame_size(s, s.px(1920), s.px(1040)),
            (s.px(1280), s.px(840))
        );
        for (w, h) in [(1366, 728), (1920, 1032), (1024, 768), (500, 340)] {
            let (cw, ch) = initial_frame_size(s, w, h);
            assert!(cw > 0 && cw <= w && ch > 0 && ch <= h);
        }
    }
    assert_eq!(initial_frame_size(Scale(96), 1366, 728), (1280, 692));
    assert_eq!(initial_frame_size(Scale(144), 1920, 1032), (1860, 978));
}

#[test]
fn window_filter_sort_selection_and_resize() {
    let ui = Ui::new().unwrap();
    let list = examples();
    ui.scale_controls(Scale(96));
    ui.choose_theme(Some(false));
    let (w, h) = initial_frame_size(Scale(96), 1920, 1040);
    place(ui.hwnd, rect(0, 0, w, h));
    ui.relayout();
    ui.icons.replace(
        list.iter()
            .map(|i| {
                if i.data.icon.is_empty() {
                    None
                } else {
                    native::Icon::load(&i.data, 24)
                }
            })
            .collect(),
    );
    ui.status.replace("已刷新  16:42".into());
    ui.update_model(|m| m.replace(list), false);
    let layout = ui.layout.get();
    assert!(layout.panel.left < layout.panel.right);
    assert!(layout.columns.windows(2).all(|pair| pair[0] < pair[1]));
    capture(&ui, "startup");
    assert_eq!(send(ui.list, LVM_GETITEMCOUNT, 0, 0), 18);
    assert!(!ui.logo.get().is_null());
    assert!(ui.icons.borrow()[6].is_some());
    assert_eq!(unsafe { IsWindowEnabled(ui.button(UNINSTALL)) }, 0);
    ui.select(Some(0));
    assert_eq!(unsafe { IsWindowEnabled(ui.button(UNINSTALL)) }, 0);
    assert_ne!(unsafe { IsWindowEnabled(ui.button(DETAILS)) }, 0);
    ui.select(Some(6));
    assert_eq!(ui.entry().unwrap().name, "Fox Notes");
    assert!(ui.issue().is_none());
    assert_ne!(unsafe { IsWindowEnabled(ui.button(UNINSTALL)) }, 0);
    capture(&ui, "wide");
    assert_ne!(unsafe { IsWindowEnabled(ui.button(FORCE)) }, 0);
    ui.toggle(2);
    ui.toggle(4);
    assert_eq!(ui.indices(), [2, 4, 6]);
    assert_eq!(unsafe { IsWindowEnabled(ui.button(FORCE)) }, 0);
    assert_ne!(unsafe { IsWindowEnabled(ui.button(UNINSTALL)) }, 0);
    assert!(ui.entry().is_none());
    ui.handle_command(THEME);
    assert!(theme::dark());
    capture(&ui, "dark");
    let names: HashSet<_> = ui.entries().into_iter().map(|e| e.name).collect();
    ui.handle_command(FIRST_COL + 2);
    assert_eq!(
        ui.entries()
            .into_iter()
            .map(|e| e.name)
            .collect::<HashSet<_>>(),
        names
    );
    ui.handle_command(UNINSTALL);
    assert!(!ui.confirming.get() && !ui.running.get());
    assert_eq!(ui.selection_count(), 3);
    ui.handle_command(SELECT_ALL);
    assert_eq!(ui.selection_count(), 18);
    ui.handle_command(SELECT_ALL);
    assert_eq!(ui.selection_count(), 0);
    ui.handle_command(FIRST_COL);
    send(ui.list, WM_LBUTTONDOWN, 0, (18 << 16) | 22);
    assert_eq!(ui.indices(), [0]);
    send(ui.list, WM_LBUTTONDOWN, 0, (18 << 16) | 22);
    assert_eq!(ui.selection_count(), 0);
    ui.handle_command(THEME);
    assert!(!theme::dark());
    ui.select(Some(6));
    // Test-only dialog callback cancels. Selection and focus protections must be restored.
    ui.handle_command(UNINSTALL);
    assert!(!ui.confirming.get() && !ui.running.get());
    assert_eq!(ui.entry().unwrap().name, "Fox Notes");
    assert_ne!(unsafe { IsWindowEnabled(ui.button(UNINSTALL)) }, 0);
    ui.handle_command(FIRST_COL + 3);
    assert_eq!(ui.model.borrow().visible[0], 5);
    assert_eq!(ui.entry().unwrap().name, "Fox Notes");
    ui.handle_command(FIRST_COL + 3);
    assert_eq!(ui.entry().unwrap().name, "Fox Notes");
    unsafe {
        SetWindowTextW(ui.edit, w!("fox tools"));
    }
    assert_eq!(send(ui.list, LVM_GETITEMCOUNT, 0, 0), 1);
    assert!(ui.entry().is_none());
    ui.handle_command(MACHINE);
    assert_eq!(send(ui.list, LVM_GETITEMCOUNT, 0, 0), 0);
    assert_eq!(unsafe { IsWindowEnabled(ui.button(UNINSTALL)) }, 0);
    capture(&ui, "empty");
    ui.handle_command(CLEAR);
    assert_eq!(send(ui.list, LVM_GETITEMCOUNT, 0, 0), 9);
    ui.handle_command(ALL);
    place(ui.hwnd, rect(0, 0, 748, 480));
    ui.relayout();
    ui.select(Some(1));
    capture(&ui, "small");
    ui.scale_controls(Scale(144));
    place(ui.hwnd, rect(0, 0, 1490, 990));
    ui.relayout();
    capture(&ui, "dpi150");
    let columns = ui.layout.get().columns;
    assert!(columns.windows(2).all(|w| w[1] >= w[0]));
    assert!(columns[1] > 0 && columns[4] > columns[3]);
    let wide = Layout::new(Scale(144), 1800, 1080, true);
    assert!(wide.columns.windows(2).all(|w| w[1] > w[0]));
    unsafe {
        DestroyWindow(ui.hwnd);
    }
    assert!(current().is_none());
}

#[test]
fn scrolling_does_not_paint_phantom_icons_under_the_header() {
    let ui = Ui::new().unwrap();
    let items = (0..183)
        .map(|i| {
            Item::new(fixture(
                &format!("App {i:03}"),
                "Studio",
                "1.0",
                None,
                false,
            ))
        })
        .collect();
    ui.update_model(|m| m.replace(items), false);
    let mut icon_entry = fixture("Fox Notes", "Fox", "1", None, false);
    icon_entry.icon = std::env::current_dir()
        .unwrap()
        .join("assets/fox.ico")
        .display()
        .to_string();
    for dpi in [96, 120, 144, 192] {
        let s = Scale(dpi);
        let px = |v| s.px(v);
        ui.choose_theme(Some(dpi >= 144));
        ui.scale_controls(s);
        place(ui.hwnd, rect(0, 0, px(1050), px(720)));
        ui.relayout();
        send(ui.list, LVM_ENSUREVISIBLE, 0, 0);
        send(ui.list, LVM_ENSUREVISIBLE, 120, 0);
        let first = send(ui.list, LVM_GETTOPINDEX, 0, 0) as usize;
        assert!(first > 0 && first < 120);
        let mut icons: Vec<_> = (0..183).map(|_| None).collect();
        icons[first + 1] = native::Icon::load(&icon_entry, px(24));
        assert!(icons[first + 1].is_some());
        ui.icons.replace(icons);
        if dpi == 96 {
            capture(&ui, "scrolled");
        }

        // Neither a zero-sized paint nor a narrow update for the next row
        // can center its fixed-size icon or checkbox at the top of the list.
        let (painted, clean) = unsafe {
            let screen = GetDC(ui.list);
            let dc = CreateCompatibleDC(screen);
            let bmp = CreateCompatibleBitmap(screen, px(120), px(90));
            ReleaseDC(ui.list, screen);
            let old = SelectObject(dc, bmp);
            send(ui.list, WM_PRINTCLIENT, dc as usize, PRF_CLIENT as isize);
            let bg = theme::tone(WHITE);
            let clean_margin =
                || (0..px(6)).all(|y| (px(8)..px(80)).all(|x| GetPixel(dc, x, y) == bg));
            let painted = GetPixel(dc, px(53), px(19)) != bg;
            let mut clean = clean_margin();
            let mut draw = NMLVCUSTOMDRAW::default();
            draw.nmcd.hdr.hwndFrom = ui.list;
            draw.nmcd.hdr.code = NM_CUSTOMDRAW;
            draw.nmcd.dwDrawStage = CDDS_ITEMPREPAINT;
            draw.nmcd.hdc = dc;
            for (idx, bounds) in [
                (first + 1, RECT::default()),
                (first, rect(0, 0, px(80), 1)),
                (first + 1, rect(0, 0, px(80), px(2))),
            ] {
                draw.nmcd.dwItemSpec = idx;
                draw.nmcd.rc = bounds;
                notification(&ui, &mut draw as *mut _ as isize);
                clean &= clean_margin();
            }
            SelectObject(dc, old);
            DeleteObject(bmp);
            DeleteDC(dc);
            (painted, clean)
        };
        assert!(painted, "first row did not render at {dpi} DPI");
        assert!(clean, "phantom checkbox or icon at {dpi} DPI");
    }
    unsafe {
        DestroyWindow(ui.hwnd);
    }
}

#[test]
fn asynchronous_live_read_only_scan() {
    let ui = Ui::new().unwrap();
    ui.refresh();
    let start = Instant::now();
    let mut msg = MSG::default();
    while ui.scanning.get() || ui.icons.borrow().iter().all(Option::is_none) {
        unsafe {
            while PeekMessageW(&mut msg, ui.hwnd, 0, 0, PM_REMOVE) != 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        if !ui.scanning.get() && start.elapsed() > Duration::from_secs(2) {
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(20), "scan timed out");
        std::thread::sleep(Duration::from_millis(10));
    }
    let m = ui.model.borrow();
    assert_eq!(
        send(ui.list, LVM_GETITEMCOUNT, 0, 0) as usize,
        m.visible.len()
    );
    println!(
        "Window ready in {:?}, {} visible, {} icons in first batches",
        start.elapsed(),
        m.visible.len(),
        ui.icons.borrow().iter().flatten().count()
    );
    assert!(ui.entry().is_none());
    drop(m);
    unsafe {
        DestroyWindow(ui.hwnd);
    }
}

fn until(ui: &Ui, condition: impl Fn() -> bool) {
    let start = Instant::now();
    while !condition() {
        ui.dispatch();
        assert!(
            start.elapsed() < Duration::from_secs(90),
            "test queue did not finish"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}
#[test]
fn cancelling_analysis_never_starts_the_queue_or_writes_a_receipt() {
    let ui = Ui::new().unwrap();
    let (one, _key) = cleanup::fake_uninstaller(false);
    let selected = vec![one.clone()];
    ui.prepare_uninstall(batch::Queue::new(selected.clone()), selected);
    assert!(ui.analysis.preparing() && ui.queue.borrow().can_stop());
    ui.stop_queue();
    until(&ui, || !ui.running.get());
    assert!(registry::unchanged(&one));
    assert!(ui.history.read().unwrap().is_empty());
    assert!(ui.analysis.last().is_none() && !ui.analysis.preparing());
    assert!(ui.last_removed.borrow().is_empty());
    assert!(ui.idle());
    unsafe {
        DestroyWindow(ui.hwnd);
    }
}

#[test]
fn batch_round_trip_only_with_our_test_binary() {
    let ui = Ui::new().unwrap();
    let (one, first) = cleanup::fake_uninstaller(false);
    let (two, second) = cleanup::fake_uninstaller(false);
    let selected = vec![one, two];
    ui.update_model(
        |m| m.replace(selected.iter().cloned().map(catalog::Item::new).collect()),
        false,
    );
    ui.prepare_uninstall(batch::Queue::new(selected.clone()), selected.clone());
    assert!(ui.analysis.preparing());
    until(&ui, || !ui.analysis.preparing());
    assert!(ui.queue.borrow().can_stop());
    assert_ne!(unsafe { IsWindowEnabled(ui.button(UNINSTALL)) }, 0);
    // Only the parent removes its own volatile fixtures. The child just exits with code 0.
    drop(first);
    until(&ui, || ui.queue.borrow().reports.len() == 1);
    assert!(!ui.queue.borrow().can_stop());
    assert_eq!(ui.queue.borrow().removed[0], selected[0]);
    drop(second);
    until(&ui, || !ui.running.get() && !ui.scanning.get());
    assert_eq!(*ui.last_removed.borrow(), selected);
    assert_eq!(ui.last_catalog.borrow().as_slice(), selected);
    assert!(ui.catalog_snapshot().iter().all(|e| !selected.contains(e)));
    let history = ui.history.read().unwrap();
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].kind, receipts::Kind::Batch);
    assert_eq!(history[0].count(receipts::State::Removed), 2);
    assert!(
        ui.analysis
            .last()
            .is_some_and(|r| r.batch && r.subjects.len() == 2)
    );
    assert!(
        history[0]
            .lines
            .iter()
            .any(|l| l.label == "卸载前后对比" && l.link.is_none())
    );
    assert!(
        !history[0]
            .lines
            .iter()
            .any(|l| l.detail.contains("child_probe"))
    );
    unsafe {
        DestroyWindow(ui.hwnd);
    }
}
#[test]
fn batch_stops_on_a_real_nonzero_child_exit() {
    let ui = Ui::new().unwrap();
    let (one, _first) = cleanup::fake_uninstaller(true);
    let (two, _second) = cleanup::fake_uninstaller(false);
    let chosen = vec![one, two.clone()];
    ui.prepare_uninstall(batch::Queue::new(chosen.clone()), chosen);
    until(&ui, || !ui.running.get() && !ui.scanning.get());
    assert!(ui.last_removed.borrow().is_empty());
    assert!(registry::unchanged(&two));
    let history = ui.history.read().unwrap();
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].count(receipts::State::Removed), 0);
    assert_eq!(history[0].count(receipts::State::Failed), 1);
    assert_eq!(history[0].count(receipts::State::Skipped), 1);
    assert!(history[0].lines[1].detail.contains("未执行"));
    unsafe {
        DestroyWindow(ui.hwnd);
    }
}

#[test]
fn first_paint_during_scan_and_empty_status_are_safe() {
    let ui = Ui::new().unwrap();
    assert!(ui.status.borrow().is_empty() && ui.model.borrow().visible.is_empty());
    for dark in [false, true] {
        ui.choose_theme(Some(dark));
        for loading in [true, false] {
            ui.scanning.set(loading);
            ui.check_frame().unwrap();
        }
    }
    unsafe {
        DestroyWindow(ui.hwnd);
    }
}
