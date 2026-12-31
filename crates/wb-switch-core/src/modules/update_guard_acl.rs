//! 只读取暂存根目录中当前用户的显式 DENY。通过 SID 匹配，不解析本地化的 icacls 文本。
use std::fs::{self, OpenOptions};
use std::mem::size_of;
use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
use std::path::{Path, PathBuf};
use std::ptr::null_mut;
use windows::core::Owned;
use windows::Win32::Foundation::{HANDLE, HLOCAL};
use windows::Win32::Security::Authorization::{GetSecurityInfo, SetSecurityInfo, SE_FILE_OBJECT};
use windows::Win32::Security::{
    AddAccessDeniedAceEx, AddAce, EqualSid, GetAce, GetLengthSid, GetTokenInformation,
    InitializeAcl, IsValidAcl, TokenUser, ACCESS_DENIED_ACE, ACE_FLAGS, ACE_HEADER, ACE_REVISION,
    ACL, CONTAINER_INHERIT_ACE, DACL_SECURITY_INFORMATION, OBJECT_INHERIT_ACE,
    PSECURITY_DESCRIPTOR, PSID, SECURITY_MAX_SID_SIZE, TOKEN_USER,
};

const WRITE: u32 = 0x0006; // FILE_ADD_FILE | FILE_ADD_SUBDIRECTORY
const DELETE: u32 = 0x10000;
const INHERIT: u32 = OBJECT_INHERIT_ACE.0 | CONTAINER_INHERIT_ACE.0;
const FROZEN: u32 = WRITE | DELETE;

pub(super) fn state(dirs: &[PathBuf]) -> Result<(bool, bool), String> {
    let (mut all, mut any) = (!dirs.is_empty(), false);
    for dir in dirs {
        let mask = access(dir, None)?;
        all &= mask == FROZEN;
        any |= mask != 0;
    }
    Ok((all, any))
}

pub(super) fn set_dirs(dirs: &[PathBuf], freeze: bool) -> Result<Vec<String>, String> {
    let mut done = Vec::new();
    let mut errors = Vec::new();
    for dir in dirs {
        match set(dir, if freeze { FROZEN } else { 0 }) {
            Ok(()) => done.push(dir.display().to_string()),
            Err(e) => errors.push(e),
        }
    }
    if errors.is_empty() {
        Ok(done)
    } else {
        Err(errors.join("；"))
    }
}

pub(super) fn while_thawed(
    dir: &Path,
    action: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    let previous = access(dir, None)?;
    if previous == 0 {
        return action();
    }
    let result = set(dir, 0).and_then(|()| action());
    let restored = set(dir, previous);
    match (result, restored) {
        (Err(e), Err(r)) => Err(format!("{e}；恢复冻结失败：{r}")),
        (r, Ok(())) => r,
        (Ok(()), Err(r)) => Err(format!("恢复冻结失败：{r}")),
    }
}

fn set(dir: &Path, mask: u32) -> Result<(), String> {
    if mask != 0 {
        fs::create_dir_all(dir).map_err(|e| format!("创建暂存目录 {} 失败：{e}", dir.display()))?;
    }
    if access(dir, None)? != mask {
        if mask == 0 {
            clear_legacy_children(dir)?;
        }
        access(dir, Some(mask))?;
        if access(dir, None)? != mask {
            return Err(format!("暂存目录 {} 权限写入后校验失败", dir.display()));
        }
    }
    Ok(())
}

// 旧版 icacls /T 会给已有子目录另加一份显式写入限制，单纯解除根目录继承不能恢复写入。
// 仅在解冻已识别的根目录时清理对应旧规则，忽略链接、文件和其它权限。
fn clear_legacy_children(dir: &Path) -> Result<(), String> {
    let err = |e| format!("检查旧版暂存目录 {} 失败：{e}", dir.display());
    for entry in fs::read_dir(dir).map_err(err)? {
        let entry = entry.map_err(err)?;
        let meta = entry.metadata().map_err(err)?;
        if !meta.is_dir() || super::is_link(&meta) {
            continue;
        }
        let child = entry.path();
        if access(&child, None)? == WRITE {
            access(&child, Some(0))?;
        }
        clear_legacy_children(&child)?;
    }
    Ok(())
}

fn access(dir: &Path, target: Option<u32>) -> Result<u32, String> {
    const READ_CONTROL: u32 = 0x20000;
    const WRITE_DAC: u32 = 0x40000;
    const BACKUP_SEMANTICS: u32 = 0x02000000;
    const OPEN_REPARSE_POINT: u32 = 0x00200000;
    let err = |e| format!("检查暂存目录 {} 失败：{e}", dir.display());
    let file = match OpenOptions::new()
        .access_mode(READ_CONTROL | if target.is_some() { WRITE_DAC } else { 0 })
        .custom_flags(BACKUP_SEMANTICS | OPEN_REPARSE_POINT)
        .open(dir)
    {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && target.is_none() => return Ok(0),
        Err(e) => return Err(err(e)),
    };
    let meta = file.metadata().map_err(err)?;
    if !meta.is_dir() || super::is_link(&meta) {
        return Err(format!("无法操作非普通暂存目录 {}", dir.display()));
    }
    // 始终使用刚校验过的同一个句柄，避免对目录联接的实际目标修改权限。
    access_file(HANDLE(file.as_raw_handle()), target)
        .map_err(|e| format!("处理暂存目录 {} 的权限失败：{e}", dir.display()))
}

fn access_file(handle: HANDLE, target: Option<u32>) -> windows::core::Result<u32> {
    // GetTokenInformation 中的 User.Sid 指向同一缓冲区，使用 usize 保证结构体对齐。
    const TOKEN_SIZE: usize = size_of::<TOKEN_USER>() + SECURITY_MAX_SID_SIZE as usize;
    let mut token = [0usize; TOKEN_SIZE.div_ceil(size_of::<usize>())];
    let mut descriptor = PSECURITY_DESCRIPTOR::default();
    let mut dacl: *mut ACL = null_mut();
    // SAFETY: handle 来自仍打开的目录。token 和 Owned 保持 SID、ACL 及 ACE 在整个操作中有效。
    unsafe {
        GetTokenInformation(
            HANDLE(-4isize as _), // GetCurrentProcessToken()，Windows 8+ 伪句柄，无需 CloseHandle
            TokenUser,
            Some(token.as_mut_ptr().cast()),
            TOKEN_SIZE as u32,
            &mut 0,
        )?;
        let sid = (*token.as_ptr().cast::<TOKEN_USER>()).User.Sid;
        let deny_size = size_of::<ACE_HEADER>() + size_of::<u32>() + GetLengthSid(sid) as usize;
        GetSecurityInfo(
            handle,
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            None,
            None,
            Some(&mut dacl),
            None,
            Some(&mut descriptor),
        )
        .ok()?;
        let _owner = Owned::new(HLOCAL(descriptor.0));
        if dacl.is_null() || !IsValidAcl(dacl).as_bool() {
            // NULL DACL 原本允许所有访问，不能用只有拒绝项的列表覆盖它。
            return Err(windows::Win32::Foundation::ERROR_INVALID_ACL
                .to_hresult()
                .into());
        }
        let mut entries = Vec::new();
        let (mut write, mut delete) = (false, false);
        for i in 0..(*dacl).AceCount {
            let mut entry = null_mut();
            GetAce(dacl, i.into(), &mut entry)?;
            let h = *entry.cast::<ACE_HEADER>();
            let mut own = 0;
            if h.AceType == 1 && usize::from(h.AceSize) == deny_size {
                // ACCESS_DENIED_ACE_TYPE，忽略继承项、其他用户以及其他权限的 DENY。
                let ace = entry.cast::<ACCESS_DENIED_ACE>();
                let trustee = PSID(std::ptr::addr_of_mut!((*ace).SidStart).cast());
                if EqualSid(trustee, sid).is_ok() {
                    match (u32::from(h.AceFlags), (*ace).Mask) {
                        (INHERIT, WRITE | FROZEN) => {
                            own = (*ace).Mask;
                            write = true;
                            delete |= own == FROZEN;
                        }
                        (0, DELETE) if !delete => {
                            own = DELETE;
                            delete = true;
                        }
                        _ => (),
                    }
                }
            }
            entries.push((entry, h.AceSize, own));
        }
        // 单独的删除限制可能由用户设置，不代表防护，必须保留。
        let old = if !write {
            0
        } else if delete {
            FROZEN
        } else {
            WRITE
        };
        let Some(mask) = target.filter(|m| *m != old) else {
            return Ok(old);
        };
        // 先放本工具的显式 DENY，其余 ACE 原样原序复制。子目录通过 Windows 的继承机制同步。
        let revision = ACE_REVISION((*dacl).AclRevision.into());
        let len = size_of::<ACL>()
            + entries
                .iter()
                .map(|(_, len, _)| usize::from(*len))
                .sum::<usize>()
            + 2 * deny_size;
        let mut buf = vec![0u32; len.div_ceil(4)];
        let new = buf.as_mut_ptr().cast::<ACL>();
        InitializeAcl(new, len as u32, revision)?;
        if mask & WRITE != 0 {
            AddAccessDeniedAceEx(new, revision, ACE_FLAGS(INHERIT), WRITE, sid)?;
        }
        if mask & DELETE != 0 {
            AddAccessDeniedAceEx(new, revision, ACE_FLAGS(0), DELETE, sid)?;
        }
        for (ptr, len, own) in entries {
            if own == 0 || !write {
                AddAce(new, revision, u32::MAX, ptr, len.into())?;
            }
        }
        SetSecurityInfo(
            handle,
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            PSID::default(),
            PSID::default(),
            Some(new),
            None,
        )
        .ok()?;
        Ok(old)
    }
}

#[cfg(test)]
mod tests {
    use super::super::{quarantine_dirs, staging_dirs_in};
    use super::*;

    struct Fixture(PathBuf, Vec<PathBuf>);
    impl Fixture {
        fn new() -> Self {
            let root = std::env::var_os("WB_SWITCH_HOME_OVERRIDE")
                .map(PathBuf::from)
                .unwrap_or_else(std::env::temp_dir)
                .join(format!("wb-guard-{}", uuid::Uuid::new_v4()));
            let temp = root.join("Temp");
            fs::create_dir_all(&temp).unwrap();
            let dirs = staging_dirs_in(&root, &temp).unwrap();
            Self(root, dirs)
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = set_dirs(&self.1, false);
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn empty_and_relocated_temp_include_known_locations_only() {
        let f = Fixture::new();
        assert_eq!(f.1.len(), 2);
        let temp = f.0.join("其他目录");
        fs::create_dir_all(temp.join("workbuddy-update-backup")).unwrap();
        fs::create_dir_all(f.0.join("Temp/workbuddy-update-x64")).unwrap();
        let dirs = staging_dirs_in(&f.0, &temp).unwrap();
        assert_eq!(dirs.len(), 3);
        assert!(dirs[1].starts_with(temp));
        assert!(dirs[2].ends_with("Temp/workbuddy-update-x64"));
    }

    #[test]
    fn freeze_rechecks_root_and_blocks_writes_in_children() {
        let f = Fixture::new();
        let dirs = &f.1;
        let child = dirs[0].join("versioned-x64");
        fs::create_dir_all(&child).unwrap();
        assert_eq!(state(dirs).unwrap(), (false, false));
        set_dirs(&dirs[..1], true).unwrap();
        assert_eq!(state(dirs).unwrap(), (false, true));
        for dir in [&dirs[0], &child] {
            let e = fs::write(dir.join("test.zip"), b"package").unwrap_err();
            assert_eq!(e.kind(), std::io::ErrorKind::PermissionDenied);
        }
        set_dirs(dirs, true).unwrap();
        set_dirs(dirs, true).unwrap();
        assert_eq!(state(dirs).unwrap(), (true, true));
        set_dirs(dirs, false).unwrap();
        assert_eq!(state(dirs).unwrap(), (false, false));
        fs::write(child.join("test.zip"), b"package").unwrap();
        fs::write(dirs[1].join("test.exe"), b"package").unwrap();
    }

    #[test]
    fn partial_acl_is_repaired_and_thaw_does_not_create_absent_directories() {
        let f = Fixture::new();
        let dirs = &f.1;
        set_dirs(dirs, false).unwrap();
        assert!(dirs.iter().all(|dir| !dir.exists()));
        fs::create_dir_all(&dirs[0]).unwrap();
        access(&dirs[0], Some(WRITE)).unwrap();
        assert_eq!(state(&dirs[..1]).unwrap(), (false, true));
        set_dirs(&dirs[..1], true).unwrap();
        assert_eq!(state(&dirs[..1]).unwrap(), (true, true));
    }

    #[test]
    fn explicit_legacy_subfolder_rules_do_not_replace_root_state_and_are_cleared_on_thaw() {
        let f = Fixture::new();
        let dirs = &f.1;
        let child = dirs[0].join("versioned-x64");
        fs::create_dir_all(&child).unwrap();
        access(&child, Some(WRITE)).unwrap();
        assert_eq!(state(dirs).unwrap(), (false, false));
        set_dirs(&dirs[..1], true).unwrap();
        set_dirs(&dirs[..1], false).unwrap();
        fs::write(child.join("package.zip"), b"package").unwrap();
    }

    #[test]
    fn quarantine_restores_only_originally_frozen_directories_even_on_error() {
        let f = Fixture::new();
        let dirs = &f.1;
        let child = dirs[0].join("versioned-x64");
        let package = child.join("WorkBuddy-Versioned-5.13.2.zip");
        let other = child.join("metadata.json");
        fs::create_dir_all(&child).unwrap();
        fs::write(&package, b"package").unwrap();
        fs::write(&other, b"{}").unwrap();
        fs::create_dir_all(&dirs[1]).unwrap();
        let sibling = dirs[1].join("WorkBuddy-Setup-5.13.2.exe");
        fs::write(&sibling, b"installer").unwrap();
        set_dirs(&dirs[..1], true).unwrap();
        // 不允许重命名已打开的文件，模拟安装程序还在占用安装包。
        let guard = OpenOptions::new()
            .read(true)
            .share_mode(3) // FILE_SHARE_READ | FILE_SHARE_WRITE
            .open(&package)
            .unwrap();
        let err = quarantine_dirs(dirs).unwrap_err();
        assert!(err.contains("WorkBuddy-Versioned-5.13.2.zip"), "{err}");
        assert!(package.exists());
        assert!(!sibling.exists(), "另一处的安装包仍应隔离");
        assert_eq!(state(dirs).unwrap(), (false, true));
        drop(guard);
        let (moved, bytes) = quarantine_dirs(dirs).unwrap();
        assert_eq!((moved.len(), bytes), (1, 7));
        assert!(!package.exists());
        assert!(other.exists());
        assert_eq!(state(&dirs[..1]).unwrap(), (true, true));
        assert_eq!(state(&dirs[1..]).unwrap(), (false, false));
        assert!(quarantine_dirs(dirs).unwrap().0.is_empty());
    }

    #[test]
    fn error_includes_bad_path_and_remaining_directory_is_processed() {
        let f = Fixture::new();
        let dirs = &f.1;
        fs::write(&dirs[0], b"not a directory").unwrap();
        let err = set_dirs(dirs, true).unwrap_err();
        assert!(err.contains(&dirs[0].to_string_lossy().to_string()));
        assert!(state(dirs).is_err());
        assert_eq!(state(&dirs[1..]).unwrap(), (true, true));
        assert_eq!(fs::read(&dirs[0]).unwrap(), b"not a directory");
    }
}
