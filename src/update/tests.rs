use super::*;
use serde_json::json;

fn fixture() -> Value {
    json!({
        "tag_name": "v3.20.1", "draft": false, "prerelease": false,
        "name": "新版", "published_at": "2026-12-26T10:22:00Z",
        "body": "### 修复\r\n- **启动**更快\u{202e}\0",
        "assets": [{
            "name":"FoxUninstaller.exe", "state":"uploaded", "size": 850000,
            "digest": format!("sha256:{}", "ff".repeat(32)),
            "browser_download_url": "https://github.com/awp0721/FoxUninstaller/releases/download/v3.20.1/FoxUninstaller.exe"
        }]
    })
}

#[test]
fn only_a_stable_newer_latest_can_be_downloaded() {
    let mut f = fixture();
    let r = latest_from(&serde_json::to_vec(&f).unwrap()).unwrap();
    assert_eq!(r.size(), Some(850000));
    assert_eq!(r.summary, "新版\n\n修复\n•  启动更快");
    assert_eq!(parse_release(&f).unwrap().size(), None);
    assert!(version("v0.10.0") > version("v0.9.99"));
    for s in [
        "../3.2.1",
        "3.02.1",
        "v3.2",
        "v+1.2.3",
        "v3.2.1-rc.1",
        "v3.2.65536",
        "3.2.1/",
    ] {
        assert!(version(s).is_none());
    }
    for key in ["prerelease", "draft"] {
        f[key] = json!(true);
        assert!(parse_release(&f).is_none());
        f[key] = json!(false);
    }
    for tag in [CURRENT, "v0.0.1"] {
        f["tag_name"] = json!(tag);
        f["assets"][0]["browser_download_url"] = json!(format!(
            "https://github.com/awp0721/FoxUninstaller/releases/download/{tag}/FoxUninstaller.exe"
        ));
        let r = latest_from(&serde_json::to_vec(&f).unwrap()).unwrap();
        assert!(r.asset.is_some() && !r.newer() && r.size().is_none());
        assert!(r.download(|_| panic!()).is_err());
    }
}

#[test]
fn incomplete_ambiguous_and_foreign_assets_are_never_offered() {
    for (name, value) in [
        ("digest", Value::Null),
        ("digest", json!("sha256:abc")),
        ("state", json!("open")),
        ("size", json!(0)),
        ("size", json!(MAX_EXE + 1)),
        (
            "browser_download_url",
            json!("https://example.com/FoxUninstaller.exe"),
        ),
        ("name", json!("Other.exe")),
    ] {
        let mut data = fixture();
        data["assets"][0][name] = value;
        let r = latest_from(&serde_json::to_vec(&data).unwrap()).unwrap();
        assert!(r.newer() && r.size().is_none());
    }
    let mut data = fixture();
    let first = data["assets"][0].clone();
    data["assets"].as_array_mut().unwrap().push(first);
    assert!(
        latest_from(&serde_json::to_vec(&data).unwrap())
            .unwrap()
            .size()
            .is_none()
    );
    assert!(latest_from(b"<html>").is_err());
    assert!(records(b"[]").is_err());
}

#[test]
fn history_prefers_github_notes_and_retains_local_current_offline() {
    let local = with_local(Vec::new());
    assert_eq!(local.first().unwrap().tag, CURRENT);
    assert!(local.iter().all(|r| r.size().is_none()));
    let mut f = fixture();
    f["tag_name"] = json!(CURRENT);
    let rows = with_local(records(&serde_json::to_vec(&[f.clone(), f]).unwrap()).unwrap());
    assert_eq!(rows.len(), local.len());
    assert_eq!(rows[0].date, "2026-12-26");
    assert!(rows[0].summary.contains("启动更快"));
    assert_eq!(text("测试测试", 4), "测…");
}

#[test]
#[ignore = "requires public GitHub Releases access, never installs or runs a download"]
fn github_release_round_trip_read_only() {
    let latest = latest().unwrap();
    let all = history().unwrap();
    assert!(all.iter().any(|r| r.tag == latest.tag));
    let asset = latest.asset.unwrap();
    let mut received = 0;
    let bytes = http::download(&latest.tag, asset.size, &mut |n| {
        assert!(n >= received);
        received = n;
    })
    .unwrap();
    assert_eq!(received, asset.size);
    package::verify(&bytes, asset.size, &asset.digest, latest.number).unwrap();
    println!(
        "{} / {} public releases / {} bytes / SHA-256 and PE identity OK",
        latest.tag,
        all.len(),
        received
    );
}
