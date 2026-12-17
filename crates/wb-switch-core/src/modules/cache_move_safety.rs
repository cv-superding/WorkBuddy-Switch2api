//! Cache operation decisions, with filesystem/shell effects supplied by the caller.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, TryLockError};

pub(crate) fn with_operation_gate<T>(
    gate: &Mutex<()>,
    operation: impl FnOnce() -> Result<T, String>,
) -> Result<T, String> {
    let _guard = match gate.try_lock() {
        Ok(guard) => guard,
        Err(TryLockError::WouldBlock) => {
            return Err("缓存迁移、回滚或备份清理正在执行，请等待当前操作完成后重试。".to_string());
        }
        Err(TryLockError::Poisoned(poisoned)) => {
            // This mutex only excludes operations; it protects no mutable state.
            // A previous unwind must not permanently disable all maintenance.
            gate.clear_poison();
            poisoned.into_inner()
        }
    };
    operation()
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum CleanupOutcome {
    Recycled,
    Deleted(u64, u64, u32),
}

pub(crate) fn cleanup_backup_with(
    permanent: bool,
    recycle: impl FnOnce() -> Result<(), String>,
    permanent_delete: impl FnOnce() -> Result<(u64, u64, u32), String>,
) -> Result<CleanupOutcome, String> {
    if permanent {
        permanent_delete()
            .map(|(files, bytes, acl_fixed)| CleanupOutcome::Deleted(files, bytes, acl_fixed))
            .map_err(|e| format!("永久删除失败：{e}"))
    } else {
        recycle().map(|()| CleanupOutcome::Recycled).map_err(|e| {
            format!(
                "移入回收站失败：{e}；未执行永久删除，原路径中剩余的备份已保留。\
                     请检查回收站和备份目录后重试；永久删除必须另行明确选择。"
            )
        })
    }
}

/// Fail closed before any Windows recycling effects until a recycle-only contract is verified.
#[cfg(any(windows, test))]
pub(crate) fn windows_recycle_admission() -> Result<(), String> {
    Err("当前 Windows 回收清理无法保证安全回收，已拒绝该操作；未执行永久删除，备份已保留。"
        .to_string())
}

#[derive(Debug)]
pub(crate) struct RestoreFailure {
    pub message: String,
    /// The source path could not be restored, even to its original junction.
    pub partial: bool,
}

pub(crate) fn restore_backup_with(
    source: &Path,
    backup: &Path,
    read_target: impl FnOnce(&Path) -> Result<PathBuf, String>,
    remove_link: impl FnOnce(&Path) -> Result<(), String>,
    rename_backup: impl FnOnce(&Path, &Path) -> Result<(), String>,
    rebuild_link: impl FnOnce(&Path, &Path) -> Result<(), String>,
) -> Result<(), RestoreFailure> {
    // Capture the only safe compensation target before removing anything.
    let original_target = read_target(source).map_err(|e| RestoreFailure {
        message: format!("无法保存原联接目标：{e}；原联接及备份未改动。"),
        partial: false,
    })?;
    remove_link(source).map_err(|e| RestoreFailure {
        message: format!("删除原联接失败：{e}；未改名备份 {}。", backup.display()),
        partial: false,
    })?;
    if let Err(rename_error) = rename_backup(backup, source) {
        return Err(match rebuild_link(source, &original_target) {
            Ok(()) => RestoreFailure {
                message: format!(
                    "恢复备份失败：{rename_error}；已重建原联接 {} → {}，\
                     原路径仍可用；备份保留在 {}。",
                    source.display(),
                    original_target.display(),
                    backup.display(),
                ),
                partial: false,
            },
            Err(rebuild_error) => RestoreFailure {
                message: format!(
                    "恢复备份失败：{rename_error}；重建原联接也失败：{rebuild_error}；\
                     原路径尚未恢复：{}（原目标 {}）。备份保留在 {}，请勿清理备份。",
                    source.display(),
                    original_target.display(),
                    backup.display(),
                ),
                partial: true,
            },
        });
    }
    Ok(())
}

#[derive(Debug)]
pub(crate) struct RollbackOutcome {
    pub ok: bool,
    pub partial: bool,
    pub error: Option<String>,
}

pub(crate) fn rollback_outcome(
    restored: usize,
    failures: &[String],
    unrecovered: bool,
) -> RollbackOutcome {
    let ok = failures.is_empty();
    RollbackOutcome {
        ok,
        partial: !ok && (restored > 0 || unrecovered),
        error: if ok { None } else { Some(failures.join("；")) },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{mpsc, Arc};
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    struct Fixture {
        root: PathBuf,
        source: PathBuf,
        backup: PathBuf,
        target: PathBuf,
    }

    impl Fixture {
        fn new() -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let root = std::env::temp_dir().join(format!(
                "wb-cache-safety-{}-{}-{}",
                std::process::id(),
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap()
                    .as_nanos(),
                NEXT.fetch_add(1, Ordering::Relaxed),
            ));
            // Exclusive creation: never delete/reuse a pre-existing directory.
            std::fs::create_dir(&root).unwrap();
            let source = root.join("synthetic-source");
            let backup = root.join("synthetic-source.moved-test");
            let target = root.join("synthetic-target");
            std::fs::create_dir(&backup).unwrap();
            std::fs::create_dir(&target).unwrap();
            std::fs::write(backup.join("saved-data"), b"backup must survive").unwrap();
            std::fs::write(target.join("live-data"), b"target must survive").unwrap();
            Self {
                root,
                source,
                backup,
                target,
            }
        }

        fn make_fake_link(&self) {
            // An ordinary file, not a real junction or symlink.
            std::fs::write(&self.source, b"synthetic original junction").unwrap();
        }

        fn assert_backup_preserved(&self) {
            assert_eq!(
                std::fs::read(self.backup.join("saved-data")).unwrap(),
                b"backup must survive",
            );
            assert_eq!(
                std::fs::read(self.target.join("live-data")).unwrap(),
                b"target must survive",
            );
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    fn assert_recycle_failure_preserves_backup(reason: &str) {
        let fixture = Fixture::new();
        let permanent_calls = Cell::new(0);
        let result = cleanup_backup_with(
            false,
            || Err(reason.to_string()),
            || {
                permanent_calls.set(permanent_calls.get() + 1);
                // The destructive spy is confined to this newly-created fixture.
                std::fs::remove_dir_all(&fixture.backup).map_err(|e| e.to_string())?;
                Ok((1, 19, 0))
            },
        );
        assert_eq!(
            permanent_calls.get(),
            0,
            "recycle failure must not authorize permanent deletion"
        );
        let error = result.unwrap_err();
        assert!(
            error.contains(reason),
            "original recycle failure was lost: {error}"
        );
        assert!(
            error.contains("未执行永久删除"),
            "failure must explain the safe stop: {error}"
        );
        assert!(fixture.backup.is_dir());
        fixture.assert_backup_preserved();
    }

    #[test]
    fn recycle_failure_never_falls_back_to_permanent_delete() {
        assert_recycle_failure_preserves_backup("injected trash failure");
    }

    #[test]
    fn recycle_interruption_never_falls_back_to_permanent_delete() {
        assert_recycle_failure_preserves_backup("移入回收站被中断");
    }

    #[test]
    fn successful_recycle_does_not_call_permanent_delete() {
        let permanent_calls = Cell::new(0);
        let result = cleanup_backup_with(
            false,
            || Ok(()),
            || {
                permanent_calls.set(permanent_calls.get() + 1);
                Ok((1, 19, 0))
            },
        );
        assert_eq!(result.unwrap(), CleanupOutcome::Recycled);
        assert_eq!(permanent_calls.get(), 0);
    }

    #[test]
    fn unverified_windows_recycle_is_rejected_before_shell_invocation() {
        let shell_calls = Cell::new(0);
        let result = windows_recycle_admission().map(|()| {
            // Even a shell operation reporting success must never be reached.
            shell_calls.set(shell_calls.get() + 1);
        });

        assert_eq!(
            shell_calls.get(),
            0,
            "an unverified shell recycler must not get a chance to delete"
        );
        let error = result.expect_err("unverified Windows recycling must fail closed");
        assert!(error.contains("无法保证安全回收"), "{error}");
        assert!(error.contains("未执行永久删除"), "{error}");
        assert!(error.contains("备份已保留"), "{error}");
    }

    #[test]
    fn blocked_windows_recycle_never_reaches_shell_or_permanent_delete() {
        let shell_called = Cell::new(false);
        let permanent_called = Cell::new(false);
        let result = cleanup_backup_with(
            false,
            || {
                windows_recycle_admission().map(|()| {
                    shell_called.set(true);
                })
            },
            || {
                permanent_called.set(true);
                Ok((1, 2, 0))
            },
        );

        assert!(
            !shell_called.get(),
            "cleanup must reject the unsafe recycler before invoking it"
        );
        assert!(!permanent_called.get());
        let error = result.expect_err("blocked recycling must not report cleanup success");
        assert!(error.contains("无法保证安全回收"), "{error}");
        assert!(error.contains("未执行永久删除"), "{error}");
        assert!(error.contains("备份已保留"), "{error}");
    }

    #[test]
    fn permanent_delete_requires_explicit_selection_and_skips_recycle() {
        let recycle_calls = Cell::new(0);
        let result = cleanup_backup_with(
            true,
            || {
                recycle_calls.set(recycle_calls.get() + 1);
                Ok(())
            },
            || Ok((2, 42, 0)),
        );
        assert_eq!(result.unwrap(), CleanupOutcome::Deleted(2, 42, 0));
        assert_eq!(recycle_calls.get(), 0);
    }

    #[test]
    fn operation_gate_rejects_reentrant_conflict_without_running_it() {
        let gate = Mutex::new(());
        let entered = Cell::new(false);
        with_operation_gate(&gate, || {
            let result = with_operation_gate(&gate, || {
                entered.set(true);
                Ok(())
            });
            assert!(
                result.is_err(),
                "a second dangerous operation must be refused"
            );
            assert!(result.unwrap_err().contains("正在执行"));
            Ok(())
        })
        .unwrap();
        assert!(!entered.get());
    }

    #[test]
    fn operation_gate_excludes_other_threads_for_the_whole_operation() {
        let gate = Arc::new(Mutex::new(()));
        let worker_gate = Arc::clone(&gate);
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            with_operation_gate(&worker_gate, || {
                entered_tx.send(()).unwrap();
                release_rx.recv_timeout(Duration::from_secs(5)).unwrap();
                Ok(())
            })
        });
        entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let entered = Cell::new(false);
        let conflict = with_operation_gate(&gate, || {
            entered.set(true);
            Ok(())
        });
        release_tx.send(()).unwrap();
        worker.join().unwrap().unwrap();
        assert!(
            conflict.is_err(),
            "the gate must remain held until the operation returns"
        );
        assert!(!entered.get());
        assert!(with_operation_gate(&gate, || Ok(())).is_ok());
    }

    #[test]
    fn operation_gate_releases_after_error() {
        let gate = Mutex::new(());
        let result = with_operation_gate::<()>(&gate, || Err("injected operation error".into()));
        assert_eq!(result.unwrap_err(), "injected operation error");
        assert!(with_operation_gate(&gate, || Ok(())).is_ok());
    }

    #[test]
    fn operation_gate_releases_after_unwind() {
        let gate = Mutex::new(());
        let result = std::panic::catch_unwind(|| {
            let _ = with_operation_gate::<()>(&gate, || panic!("injected operation panic"));
        });
        assert!(result.is_err());
        assert!(
            with_operation_gate(&gate, || Ok(())).is_ok(),
            "poisoned exclusion-only mutex must be reusable"
        );
    }

    #[test]
    fn rename_failure_rebuilds_original_link_and_preserves_backup() {
        let fixture = Fixture::new();
        fixture.make_fake_link();
        let result = restore_backup_with(
            &fixture.source,
            &fixture.backup,
            |source| {
                assert_eq!(source, fixture.source);
                Ok(fixture.target.clone())
            },
            |source| std::fs::remove_file(source).map_err(|e| e.to_string()),
            |backup, source| {
                assert_eq!(backup, fixture.backup);
                assert_eq!(source, fixture.source);
                Err("injected rename failure".into())
            },
            |source, target| {
                assert_eq!(source, fixture.source);
                assert_eq!(target, fixture.target);
                std::fs::write(source, b"synthetic original junction").map_err(|e| e.to_string())
            },
        );
        let failure = result.unwrap_err();
        assert!(
            fixture.source.is_file(),
            "the original source path must be repaired"
        );
        assert_eq!(
            std::fs::read(&fixture.source).unwrap(),
            b"synthetic original junction"
        );
        assert!(
            !failure.partial,
            "compensated rename failure leaves no broken source path"
        );
        assert!(failure.message.contains("injected rename failure"));
        assert!(failure.message.contains("已重建原联接"));
        fixture.assert_backup_preserved();
    }

    #[test]
    fn rename_and_compensation_failure_reports_both_errors_and_partial_state() {
        let fixture = Fixture::new();
        fixture.make_fake_link();
        let result = restore_backup_with(
            &fixture.source,
            &fixture.backup,
            |_| Ok(fixture.target.clone()),
            |source| std::fs::remove_file(source).map_err(|e| e.to_string()),
            |_, _| Err("injected rename failure".into()),
            |_, _| Err("injected compensation failure".into()),
        );
        let failure = result.unwrap_err();
        assert!(failure.message.contains("injected rename failure"));
        assert!(
            failure.message.contains("injected compensation failure"),
            "compensation error was lost: {}",
            failure.message
        );
        assert!(failure.message.contains("原路径尚未恢复"));
        assert!(failure.partial);
        assert!(!fixture.source.exists());
        fixture.assert_backup_preserved();
    }

    #[test]
    fn unreadable_link_target_stops_before_removing_the_link() {
        let fixture = Fixture::new();
        fixture.make_fake_link();
        let remove_calls = Cell::new(0);
        let result = restore_backup_with(
            &fixture.source,
            &fixture.backup,
            |_| Err("injected target read failure".into()),
            |source| {
                remove_calls.set(remove_calls.get() + 1);
                std::fs::remove_file(source).map_err(|e| e.to_string())
            },
            |_, _| Err("unexpected rename".into()),
            |_, _| Err("unexpected compensation".into()),
        );
        assert_eq!(
            remove_calls.get(),
            0,
            "the compensation target is required before unlinking"
        );
        let failure = result.unwrap_err();
        assert!(failure.message.contains("injected target read failure"));
        assert!(!failure.partial);
        assert_eq!(
            std::fs::read(&fixture.source).unwrap(),
            b"synthetic original junction"
        );
        fixture.assert_backup_preserved();
    }

    #[test]
    fn remove_link_failure_does_not_attempt_rename_or_compensation() {
        let fixture = Fixture::new();
        fixture.make_fake_link();
        let result = restore_backup_with(
            &fixture.source,
            &fixture.backup,
            |_| Ok(fixture.target.clone()),
            |_| Err("injected unlink failure".into()),
            |_, _| panic!("must not rename after unlink failure"),
            |_, _| panic!("must not rebuild after unlink failure"),
        );
        assert!(result
            .unwrap_err()
            .message
            .contains("injected unlink failure"));
        assert!(fixture.source.is_file());
        fixture.assert_backup_preserved();
    }

    #[test]
    fn successful_restore_renames_only_the_synthetic_backup() {
        let fixture = Fixture::new();
        fixture.make_fake_link();
        restore_backup_with(
            &fixture.source,
            &fixture.backup,
            |_| Ok(fixture.target.clone()),
            |source| std::fs::remove_file(source).map_err(|e| e.to_string()),
            |backup, source| std::fs::rename(backup, source).map_err(|e| e.to_string()),
            |_, _| panic!("successful restore must not rebuild a link"),
        )
        .unwrap();
        assert_eq!(
            std::fs::read(fixture.source.join("saved-data")).unwrap(),
            b"backup must survive"
        );
        assert!(!fixture.backup.exists());
        assert_eq!(
            std::fs::read(fixture.target.join("live-data")).unwrap(),
            b"target must survive"
        );
    }

    #[test]
    fn rollback_outcome_reports_failure_and_partial_progress_truthfully() {
        let failure = vec!["injected rollback failure".to_string()];
        for (restored, errors, unrecovered, ok, partial) in [
            (0, &[][..], false, true, false),
            (1, &[][..], false, true, false),
            (0, &failure[..], false, false, false),
            (1, &failure[..], false, false, true),
            (0, &failure[..], true, false, true),
        ] {
            let outcome = rollback_outcome(restored, errors, unrecovered);
            assert_eq!(
                outcome.ok, ok,
                "restored={restored}, errors={errors:?}, unrecovered={unrecovered}"
            );
            assert_eq!(outcome.partial, partial);
            if errors.is_empty() {
                assert!(outcome.error.is_none());
            } else {
                assert_eq!(outcome.error.as_deref(), Some("injected rollback failure"));
            }
        }
    }
}
