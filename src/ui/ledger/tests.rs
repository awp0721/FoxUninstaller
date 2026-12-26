use super::*;
use crate::ui::tests::{capture_window, examples};
use std::time::{Duration, Instant};

const MIB: u64 = 1024 * 1024;

fn sample(all: &[Entry]) -> Model {
    let mut rows: Vec<_> = all
        .iter()
        .enumerate()
        .map(|(i, app)| {
            let name = &app.name;
            let (drive, program, data) = match i {
                0 => ("E", 7600, 3260),
                1 => ("C", 612, 20),
                2 => ("D", 469, 720),
                3 => ("C", 210, 120),
                4 => ("C", 1020, 2230),
                5 => ("E", 12610, 0),
                7 => ("D", 280, 2210),
                8 => ("C", 248, 280),
                10 => ("E", 5300, 1340),
                14 => ("D", 0, 0),
                _ => ("C", 128 + i as u64 * 10, 0),
            };
            let mut folders = Vec::new();
            if program != 0 {
                folders.push(Folder::example(
                    &format!(r"{drive}:\Applications\{name}"),
                    Kind::Program,
                    program * MIB,
                    10 * i as u64 + 1,
                ));
            }
            if data != 0 {
                folders.push(Folder::example(
                    &format!(r"C:\Users\Example\AppData\Local\{name}"),
                    Kind::Related,
                    data * MIB,
                    10 * i as u64 + 2,
                ));
            }
            if i == 0 {
                folders.push(Folder::example(
                    r"C:\Users\Example\AppData\Roaming\Atlas Studio",
                    Kind::Related,
                    195 * MIB,
                    3,
                ));
                folders.push(Folder::example(
                    r"C:\ProgramData\Atlas Studio",
                    Kind::Related,
                    42 * MIB,
                    4,
                ));
            }
            Usage {
                index: i,
                folders,
                ..Default::default()
            }
        })
        .collect();
    let mut then = rows.clone();
    for (i, j, n) in [
        (0, 1, 920),
        (0, 2, 166),
        (1, 1, 15),
        (2, 1, 420),
        (4, 1, 1730),
        (5, 0, 12840),
        (7, 1, 860),
        (10, 1, 1750),
    ] {
        then[i].folders[j].size.as_mut().unwrap().bytes = n * MIB;
    }
    rows[11].folders[0].size.as_mut().unwrap().complete = false;
    rows[15].stale = true;
    rows[15].folders.clear();
    rows[16].folders = vec![Folder::example(
        r"C:\Applications\Plugin",
        Kind::Shared,
        0,
        0,
    )];
    then[13].folders.clear();
    let old = Baseline::from_scan("2026-12-19 16:23:10".into(), all, &then);
    let mut m = Model {
        rows,
        old: Some(old),
        time: "2026-12-26 17:52:31".into(),
        ..Default::default()
    };
    m.rebuild(all);
    m
}

#[test]
fn ranking_partitions_by_drive_and_only_compares_matching_directories() {
    let all: Vec<_> = examples().into_iter().map(|i| i.data).collect();
    let mut m = sample(&all);
    assert_eq!(m.view.lines[0].row, 5);
    assert_eq!(m.view.counted_apps, all.len() - 4);
    assert_eq!(m.view.lines[0].amount.delta(), Some(-230 * i128::from(MIB)));
    let total = m.view.amount;
    assert_eq!(
        Some(
            m.view
                .drives
                .values()
                .filter_map(|a| a.total())
                .sum::<u64>()
        ),
        total.total()
    );
    assert_eq!(
        m.view.drives.values().map(|a| a.change).sum::<i128>(),
        total.change
    );
    m.filter.growth = true;
    m.rebuild(&all);
    let first = &m.view.lines[0];
    assert_eq!(first.row, 0);
    assert_eq!(first.folders[0], 1);
    assert_eq!(first.amount.change, 2369 * i128::from(MIB));
    assert_eq!(
        m.view
            .lines
            .iter()
            .find(|l| l.row == 13)
            .unwrap()
            .amount
            .delta(),
        None
    );
    m.filter.drive = Some('C');
    m.filter.cross = true;
    m.rebuild(&all);
    assert_eq!(m.view.lines.len(), 4);
    assert_eq!(m.view.amount.program, 0);
    assert!(m.view.lines.iter().all(|l| {
        l.folders
            .iter()
            .all(|&j| m.rows[l.row].folders[j].drive() == 'C')
    }));
    assert_eq!(
        m.view.amount.related,
        (3260 + 195 + 42 + 720 + 2210 + 1340) * MIB
    );
    assert_eq!(m.view.amount.comparable, 6);
    m.filter.drive = Some('Q');
    m.rebuild(&all);
    assert!(m.view.lines.is_empty() && m.view.amount.total().is_none());
    m.load(Ok(None));
    m.rebuild(&all);
    assert!(!m.filter.growth);
}

#[test]
fn main_list_filter_and_selection_map_to_catalog_indices_not_rows() {
    let ui = Ui::new().unwrap();
    ui.sidebar.collapsed.set(true);
    let mut list = examples();
    list[0].data.component = true;
    ui.update_model(
        |m| {
            m.show_components = true;
            m.replace(list)
        },
        false,
    );
    ui.handle_command(FIRST_COL + 3);
    assert_eq!(ui.ledger_scope(), ((1..18).collect(), false));
    ui.select(Some(0));
    assert_eq!(ui.ledger_scope(), (vec![5], true));
    ui.toggle(1);
    assert_eq!(ui.ledger_scope(), (vec![5, 15], true));
    unsafe {
        SetWindowTextW(ui.edit, w!("Atlas Studio"));
    };
    assert_eq!(ui.ledger_scope(), (vec![], false));
    ui.select(Some(0));
    assert_eq!(ui.ledger_scope(), (vec![], true));
    ui.handle_command(LEDGER);
    assert!(!ui.confirming.get());
    unsafe { DestroyWindow(ui.hwnd) };
}

fn capture(window: &Window, tag: &str) {
    capture_window(window.hwnd, IDS.into_iter().map(|id| window.get(id)), tag)
}

#[test]
fn dialog_routes_selected_path_and_app_across_filter_sort_and_resize() {
    let ui = Ui::new().unwrap();
    ui.choose_theme(Some(false));
    ui.update_model(|m| m.replace(examples()), false);
    let win = Window::create(&ui).unwrap();
    win.rescale(Scale(96));
    place(win.hwnd, rect(0, 0, 980, 678));
    win.model.replace(sample(&win.all));
    win.phase.set(Phase::Done);
    win.rebuild(false);
    assert_eq!(win.selected_row(), Some(5));
    send(win.get(GROWTH), BM_CLICK, 0, 0);
    assert_eq!(win.selected_row(), Some(0));
    assert_eq!(
        win.action(CHECK),
        Some(Action::Locate(win.all[0].source.clone(), true))
    );
    assert_eq!(
        win.action(FIND),
        Some(Action::Lookup(
            r"C:\Users\Example\AppData\Local\Atlas Studio".into()
        ))
    );
    capture(&win, "ledger");
    ui.choose_theme(Some(true));
    send(win.hwnd, WM_SETTINGCHANGE, 0, 0);
    assert_eq!(win.selected_row(), Some(0));
    capture(&win, "ledger-dark");
    send(win.get(CROSS), BM_CLICK, 0, 0);
    assert!(win.model.borrow().filter.cross);
    win.model.borrow_mut().filter.drive = Some('C');
    win.rebuild(false);
    assert_eq!(send(win.get(APPS), LB_GETCOUNT, 0, 0), 4);
    assert_eq!(send(win.get(FOLDERS), LB_GETCOUNT, 0, 0), 3);
    capture(&win, "ledger-cross");
    assert!(win.model.borrow().view.lines[0].caption.contains("E:"));
    send(win.get(CROSS), BM_CLICK, 0, 0);
    assert!(!win.model.borrow().filter.cross);
    send(win.get(APPS), LB_SETCURSEL, 1, 0);
    send(
        win.hwnd,
        WM_COMMAND,
        APPS as usize | ((LBN_SELCHANGE as usize) << 16),
        win.get(APPS) as isize,
    );
    let action = win.action(LOCATE);
    let source = win.all[7].source.clone();
    assert_eq!(action, Some(Action::Locate(source, false)));
    // A late result can change the ranking while the user is reading a row.
    let mut incoming = win.model.borrow().rows[4].clone();
    incoming.folders[1].size.as_mut().unwrap().bytes = 16_000 * MIB;
    let original = std::mem::replace(&mut win.model.borrow_mut().rows[4], incoming);
    win.rebuild(win.manual.get());
    assert_eq!(win.selection(APPS), Some(2));
    assert_eq!(win.action(LOCATE), action);
    win.model.borrow_mut().rows[4] = original;
    win.rebuild(true);
    assert_eq!(win.selection(APPS), Some(1));
    assert_eq!(win.action(LOCATE), action);
    ui.choose_theme(Some(false));
    send(win.hwnd, WM_SETTINGCHANGE, 0, 0);
    win.rescale(Scale(144));
    place(win.hwnd, rect(0, 0, 1260, 805));
    assert_eq!(win.action(LOCATE), action);
    capture(&win, "ledger-dpi");
    let active_path = win.action(FIND);
    win.model.borrow_mut().load(Ok(None));
    win.rebuild(true);
    assert_eq!(win.action(FIND), active_path);
    win.rescale(Scale(96));
    place(win.hwnd, rect(0, 0, 740, 512));
    win.model.borrow_mut().filter = Filter::default();
    win.model.borrow_mut().load(Ok(None));
    win.rebuild(false);
    assert_eq!(unsafe { IsWindowEnabled(win.get(GROWTH)) }, 0);
    capture(&win, "ledger-small");
    win.model.borrow_mut().filter.drive = Some('Q');
    win.rebuild(false);
    assert!(win.action(CHECK).is_none() && win.action(FIND).is_none());
    assert_eq!(unsafe { IsWindowEnabled(win.get(FIND)) }, 0);
    capture(&win, "ledger-empty");
    assert_eq!(unsafe { IsWindowEnabled(win.get(RECORD)) }, 0);
    drop(win);
    unsafe { DestroyWindow(ui.hwnd) };
}

#[test]
fn rows_are_whole_and_commands_remain_separate_on_small_and_scaled_screens() {
    for dpi in [96, 120, 144, 168, 192, 240, 288] {
        let s = Scale(dpi);
        for w in [480, 600, 724, 818, 964, 1280] {
            for h in (350..=900).step_by(7) {
                let l = draw::Layout::new(s, s.px(w), s.px(h));
                for (i, r) in l.controls.iter().enumerate() {
                    assert!(r.left >= 0 && r.top >= 0 && r.right <= s.px(w) && r.bottom <= s.px(h));
                    assert!(r.right > r.left && r.bottom > r.top);
                    for b in &l.controls[..i] {
                        assert!(
                            r.left >= b.right
                                || r.right <= b.left
                                || r.top >= b.bottom
                                || r.bottom <= b.top,
                            "overlap at {dpi} dpi, {w}x{h}, {}",
                            IDS[i]
                        );
                    }
                }
                for (r, height) in [
                    (l.controls[5], l.app_height),
                    (l.controls[6], l.folder_height),
                ] {
                    assert_eq!((r.bottom - r.top) % height, 0);
                    assert!(height >= s.px(54));
                }
            }
        }
    }
}

#[test]
fn stop_and_restart_ignore_old_replies_and_never_enable_a_partial_save() {
    let ui = Ui::new().unwrap();
    ui.update_model(|m| m.replace(examples()), false);
    let win = Window::create(&ui).unwrap();
    let mut m = sample(&win.all);
    let filter = Filter {
        drive: Some('C'),
        cross: true,
        growth: true,
    };
    m.filter = filter;
    win.model.replace(m);
    win.phase.set(Phase::Done);
    win.rebuild(false);
    assert!(win.action(FIND).is_some());
    assert!(win.key(&MSG {
        message: WM_KEYDOWN,
        wParam: VK_F5 as usize,
        ..Default::default()
    }));
    assert_eq!(win.model.borrow().filter, filter);
    assert!(win.action(FIND).is_none());
    assert!(win.model.borrow().rows.is_empty());
    assert!(win.phase.get().running());
    win.command(AGAIN);
    assert_eq!(win.phase.get(), Phase::Stopped);
    assert_eq!(unsafe { IsWindowEnabled(win.get(RECORD)) }, 0);
    assert_eq!(win.model.borrow().filter, filter);
    win.command(CROSS);
    assert!(!win.model.borrow().filter.cross);
    win.model.borrow_mut().filter.drive = None;
    win.command(AGAIN);
    let start = Instant::now();
    while win.phase.get().running() && start.elapsed() < Duration::from_secs(10) {
        win.poll();
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(win.phase.get(), Phase::Done);
    assert_eq!(win.model.borrow().rows.len(), win.all.len());
    assert!(win.model.borrow().rows.iter().all(|r| r.stale));
    assert!(win.action(LOCATE).is_none());
    assert_eq!(unsafe { IsWindowEnabled(win.get(RECORD)) }, 0);
    drop(win);
    unsafe { DestroyWindow(ui.hwnd) };
}
