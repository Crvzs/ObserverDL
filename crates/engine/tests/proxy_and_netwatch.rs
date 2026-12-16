use observerdl_core::dpapi::protect_string;
use observerdl_engine::netwatch::NetworkChangeWatcher;
use observerdl_engine::proxy::{ProxyEntry, ProxyPool};
use std::time::Duration;

#[test]
fn test_proxy_entry_redacts_password_in_debug_and_display() {
    let entry = ProxyEntry::parse("socks5://alice:top-secret-pw@127.0.0.1:1080").unwrap();
    assert!(!format!("{entry:?}").contains("top-secret-pw"));
    assert!(!format!("{entry}").contains("top-secret-pw"));
    assert!(entry.redacted_url().contains("<redacted>"));
    assert!(entry.to_reqwest_proxy().is_ok());

    assert!(ProxyEntry::parse("ftp://127.0.0.1:21").is_err());
}

#[test]
fn test_proxy_pool_dpapi_load_rotation_and_cooldown() {
    let p1 = protect_string("http://user1:pw1@127.0.0.1:8081").unwrap();
    let p2 = protect_string("socks5h://user2:pw2@127.0.0.1:8082").unwrap();
    let pool = ProxyPool::from_dpapi_encrypted(&[p1, p2], Duration::from_millis(80)).unwrap();
    assert_eq!(pool.len(), 2);
    assert_eq!(pool.healthy_count(), 2);

    let first = pool.acquire().unwrap();
    let second = pool.acquire().unwrap();
    assert_ne!(first.id(), second.id());

    // Bench both proxies -> pool exhausted
    pool.report_quota_or_stall(first.id(), None);
    assert_eq!(pool.healthy_count(), 1);
    let only_healthy = pool.acquire().unwrap();
    assert_eq!(only_healthy.id(), second.id());

    pool.report_quota_or_stall(second.id(), None);
    assert_eq!(pool.healthy_count(), 0);
    assert!(pool.acquire().is_none());

    // After cooldown expires, proxies become healthy again
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(pool.healthy_count(), 2);
    assert!(pool.acquire().is_some());
}

#[tokio::test]
async fn test_network_change_watcher_starts_notifies_and_drops_cleanly() {
    let watcher = NetworkChangeWatcher::start().unwrap();
    let mut rx = watcher.subscribe();
    watcher.notify_for_test();
    tokio::time::timeout(Duration::from_secs(1), rx.recv())
        .await
        .expect("watcher should deliver notification")
        .expect("channel open");
    drop(watcher);
}
