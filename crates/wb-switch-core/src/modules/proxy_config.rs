// Pure configuration transaction seam: no account access, sockets, environment, or async runtime.
use std::{net::SocketAddr, sync::{Mutex, OnceLock}};

pub(crate) fn locked<R>(action: impl FnOnce() -> R) -> R {
    static CONFIG_LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    let _guard = CONFIG_LOCK.get_or_init(|| Mutex::new(())).lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    action()
}

pub(crate) fn normalize_listen(raw: &str, default: &str) -> Result<String, String> {
    let listen = if raw.trim().is_empty() { default } else { raw.trim() };
    let addr: SocketAddr = listen.parse().map_err(|_| format!("监听地址无效: {listen}（需要 IP:端口）"))?;
    if addr.port() == 0 {
        return Err("监听端口必须在 1–65535 之间".to_string());
    }
    Ok(addr.to_string())
}

/// Keep read/merge/write/apply in one critical section. Neither validation nor disk errors may apply.
pub(crate) fn update<C, R>(
    read: impl FnOnce() -> Result<C, String>,
    prepare: impl FnOnce(&mut C) -> Result<(), String>,
    write: impl FnOnce(&C) -> Result<(), String>,
    apply: impl FnOnce(&C) -> R,
) -> Result<R, String> {
    locked(|| {
        let mut cfg = read()?;
        prepare(&mut cfg)?;
        write(&cfg)?;
        Ok(apply(&cfg))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::RefCell, fs, sync::{Arc, Barrier}, thread};

    #[test]
    fn listen_normalizes_defaults_and_rejects_invalid_addresses() {
        assert_eq!(normalize_listen("  ", "127.0.0.1:7863").unwrap(), "127.0.0.1:7863");
        assert_eq!(normalize_listen(" [::1]:7864 ", "unused").unwrap(), "[::1]:7864");
        for bad in ["localhost:7863", "127.0.0.1:bad", "127.0.0.1:99999", "127.0.0.1:0"] {
            assert!(normalize_listen(bad, "unused").is_err(), "{bad}");
        }
    }

    #[test]
    fn validation_and_write_errors_cannot_apply_or_persist_a_bad_change() {
        let events = RefCell::new(Vec::new());
        let bad = update(
            || Ok(1),
            |_| Err("bad listen".to_string()),
            |_| { events.borrow_mut().push("write"); Ok(()) },
            |_| events.borrow_mut().push("apply"),
        );
        assert_eq!(bad.unwrap_err(), "bad listen");
        assert!(events.borrow().is_empty());
        let failed_write = update(
            || Ok(1), |_| Ok(()), |_| Err("disk full".to_string()),
            |_| events.borrow_mut().push("apply"),
        );
        assert_eq!(failed_write.unwrap_err(), "disk full");
        assert!(events.borrow().is_empty());
    }

    #[test]
    fn concurrent_edition_patches_preserve_latest_other_edition_and_apply_only_the_target() {
        let dir = std::env::temp_dir().join(format!("wb-proxy-config-test-{}-{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        fs::create_dir(&dir).unwrap();
        let path = dir.join("synthetic-config");
        fs::write(&path, "old-domestic|new-international").unwrap();
        let start = Arc::new(Barrier::new(3));
        let applied = Arc::new(std::sync::Mutex::new(Vec::new()));
        let handles: Vec<_> = (0..2).map(|edition| {
            let path = path.clone(); let start = start.clone(); let applied = applied.clone();
            thread::spawn(move || {
                start.wait();
                update(
                    || Ok(fs::read_to_string(&path).unwrap().split('|').map(str::to_string).collect::<Vec<_>>()),
                    |cfg| { cfg[edition] = if edition == 0 { "new-domestic" } else { "newer-international" }.to_string(); Ok(()) },
                    |cfg| fs::write(&path, cfg.join("|")).map_err(|e| e.to_string()),
                    |_| applied.lock().unwrap().push(edition),
                ).unwrap();
            })
        }).collect();
        start.wait();
        for handle in handles { handle.join().unwrap(); }
        assert_eq!(fs::read_to_string(&path).unwrap(), "new-domestic|newer-international");
        let mut applied = applied.lock().unwrap().clone(); applied.sort();
        assert_eq!(applied, [0, 1]);
        fs::remove_dir_all(dir).unwrap();
    }
}
