use super::*;
use crate::{
    catalog::fixture,
    cleanup::{KeepList, Mode},
};

#[test]
fn queue_is_read_only_and_reports_skipped_and_unverified_separately() {
    let mut a = fixture("Alpha\nBeta", "Lab", "2.0", None, true);
    a.command = "sensitive-command".into();
    let b = fixture("Beta", "Lab", "2.1", None, true);
    let mut queue = batch::Queue::new(vec![a]);
    queue.exclude(&b, "未勾选。");
    queue.begin_next();
    queue.complete(batch::Outcome::Unverified("无法核实。"));
    queue.finalize();
    let receipt = Receipt::from_queue(&queue);
    assert_eq!(receipt.kind, Kind::Batch);
    assert_eq!(receipt.count(State::Unverified), 1);
    assert_eq!(receipt.count(State::Skipped), 1);
    assert_eq!(receipt.count(State::Removed), 0);
    assert!(receipt.lines[0].detail.contains("重新扫描"));
    assert_eq!(receipt.lines[0].label, "Alpha Beta");
    assert!(!format!("{receipt:?}").contains("sensitive-command"));
}

#[test]
fn cancelled_and_skipped_paths_are_not_recovery_links() {
    let entries = [fixture("Harbor Mail", "Harbor", "1", None, true)];
    assert!(Receipt::for_scan(Mode::Preview, &entries).is_none());
    let mut scan = cleanup::sample_scan();
    scan.skipped = 2;
    scan.issues.push(("Lab".into(), "无法读取目录。".into()));
    let mut keep = KeepList::default();
    keep.add(scan.items[1].keep_path().unwrap());
    let mut r = Receipt::for_scan(Mode::After, &entries).unwrap();
    r.scan(&scan, &keep, &[0], true);
    assert_eq!(r.count(State::Kept), 1);
    assert_eq!(r.count(State::Skipped), 4);
    assert!(r.lines.iter().any(|l| l.detail.contains("已取消确认")));
    assert!(r.lines.iter().any(|l| l.detail.contains("Harbor Calendar")));
    assert!(
        r.lines
            .iter()
            .any(|l| l.detail.contains("1 项登记无法读取"))
    );
    assert!(r.lines.iter().all(|l| l.link.is_none()));
    let mut force = Receipt::for_scan(Mode::Force, &entries).unwrap();
    force.scan(&scan, &keep, &[0], false);
    force.isolation(Err(std::io::Error::other("无法保存清单")));
    assert_eq!(force.count(State::Failed), 1);
    assert!(!force.lines.iter().any(|l| l.link.is_some()));
}
