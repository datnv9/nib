mod common;
use common::*;
use std::process::{Command, Stdio};

fn bin(data: &std::path::Path) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_nib-web"));
    c.env("NIB_DATA_DIR", data).env_remove("NIB_WEB_TOKEN");
    c
}

#[test]
fn background_serve_status_preview_stop() {
    let root = tmpdir("cli-root");
    std::fs::write(root.join("a.md"), "# hi\n").unwrap();
    let data = tmpdir("cli-data");
    // help works
    let o = bin(&data).arg("help").output().unwrap();
    assert!(o.status.success());
    assert!(String::from_utf8_lossy(&o.stdout).contains("serve"));
    // background serve with piped stdout: must return promptly (no inherited handles)
    let t0 = std::time::Instant::now();
    let o = bin(&data).args(["serve", "--background", "--json", "--port", "0"]).arg(&root).stdout(Stdio::piped()).stderr(Stdio::piped()).output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert!(t0.elapsed().as_secs() < 20, "output() would hang if the daemon inherited the pipe");
    let j: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap_or_else(|_| panic!("{}", String::from_utf8_lossy(&o.stdout)));
    let url = j["url"].as_str().unwrap().to_string();
    let pid = j["pid"].as_u64().unwrap();
    assert!(pid > 0);
    let token = url.split("t=").nth(1).unwrap().split(['#', '&']).next().unwrap().to_string();
    assert!(token.len() >= 32);
    let hostport = url.trim_start_matches("http://").split('/').next().unwrap().to_string();
    let addr: std::net::SocketAddr = hostport.parse().unwrap();
    assert!(addr.ip().is_loopback());
    assert_eq!(get(addr, "/health", &[]).status, 200);
    assert_eq!(bearer(addr, "/api/info", &token).status, 200);
    let states: Vec<_> = std::fs::read_dir(&data).unwrap().filter_map(|e| e.ok()).filter(|e| e.file_name().to_string_lossy().starts_with("server-")).collect();
    assert_eq!(states.len(), 1);
    // status
    let o = bin(&data).args(["serve", "--status", "--json"]).output().unwrap();
    assert!(o.status.success());
    assert!(String::from_utf8_lossy(&o.stdout).contains(&addr.port().to_string()));
    // preview (does not open a browser without --open-browser)
    let o = bin(&data).args(["preview", "--json"]).arg(root.join("a.md")).output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert!(String::from_utf8_lossy(&o.stdout).contains("a.md"));
    // stop
    let o = bin(&data).args(["serve", "--stop"]).output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    for _ in 0..50 {
        if std::net::TcpStream::connect_timeout(&addr, std::time::Duration::from_millis(200)).is_err() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert!(std::net::TcpStream::connect_timeout(&addr, std::time::Duration::from_millis(300)).is_err(), "server must be down");
    let left = std::fs::read_dir(&data).unwrap().filter_map(|e| e.ok()).filter(|e| e.file_name().to_string_lossy().starts_with("server-")).count();
    assert_eq!(left, 0, "state file removed");
    let _ = std::fs::remove_dir_all(&root);
    let _ = std::fs::remove_dir_all(&data);
}
