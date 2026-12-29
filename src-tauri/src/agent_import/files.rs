//! Agent 配置和备份都可能含密钥。错误只返回稳定码，不记录路径和内容。
use serde_json::Value;
use std::{
    fs::{self, File, OpenOptions},
    io::{self, ErrorKind, Read, Write},
    path::{Component, Path, PathBuf},
    sync::Mutex,
};

type Result<T> = std::result::Result<T, &'static str>;
const MAX_SIZE: u64 = 4 * 1024 * 1024;

fn is_link(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // 覆盖符号链接和目录联接点。
        meta.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    meta.is_symlink()
}

fn ensure_parent(path: &Path) -> Result<()> {
    if !path.is_absolute()
        || path.file_name().is_none()
        || path.components().any(|c| c == Component::ParentDir)
    {
        return Err("unsafePath");
    }
    let mut dir = PathBuf::new();
    for part in path.parent().ok_or("unsafePath")?.components() {
        dir.push(part);
        if !matches!(part, Component::Normal(_)) {
            continue;
        }
        let meta = match fs::symlink_metadata(&dir) {
            Err(e) if e.kind() == ErrorKind::NotFound => {
                let mut builder = fs::DirBuilder::new();
                builder.recursive(false);
                #[cfg(unix)]
                std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
                if let Err(e) = builder.create(&dir) {
                    if e.kind() != ErrorKind::AlreadyExists {
                        return Err("writeFailed");
                    }
                }
                fs::symlink_metadata(&dir)
            }
            result => result,
        }
        .map_err(|_| "writeFailed")?;
        if is_link(&meta) || !meta.is_dir() {
            return Err("unsafePath");
        }
    }
    Ok(())
}

fn read(path: &Path) -> Result<Option<Vec<u8>>> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err("writeFailed"),
    };
    if is_link(&meta) || !meta.is_file() {
        return Err("unsafePath");
    }
    #[cfg(unix)]
    if std::os::unix::fs::MetadataExt::nlink(&meta) != 1 {
        return Err("unsafePath");
    }
    let mut bytes = Vec::new();
    File::open(path)
        .and_then(|f| f.take(MAX_SIZE + 1).read_to_end(&mut bytes))
        .map_err(|_| "writeFailed")?;
    if bytes.len() as u64 > MAX_SIZE {
        return Err("invalidConfig");
    }
    Ok(Some(bytes))
}

#[cfg(windows)]
fn restrict_to_owner(file: &File) -> io::Result<()> {
    use std::{ffi::c_void, os::windows::io::AsRawHandle, ptr::null_mut};
    #[link(name = "advapi32")]
    extern "system" {
        fn ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl: *const u16,
            revision: u32,
            descriptor: *mut *mut c_void,
            size: *mut u32,
        ) -> i32;
        fn SetKernelObjectSecurity(handle: *mut c_void, flags: u32, descriptor: *mut c_void)
            -> i32;
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn LocalFree(ptr: *mut c_void) -> *mut c_void;
    }

    // 受保护的 DACL，仅所有者有权限。文件尚为空且以独占方式打开。
    let sddl: Vec<_> = "D:P(A;;FA;;;OW)\0".encode_utf16().collect();
    let mut descriptor = null_mut();
    // SAFETY: 文件句柄在本作用域内有效，转换成功后的描述符只释放一次。
    unsafe {
        if ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            1,
            &mut descriptor,
            null_mut(),
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        let ok = SetKernelObjectSecurity(file.as_raw_handle(), 0x8000_0004, descriptor);
        let error = (ok == 0).then(io::Error::last_os_error);
        LocalFree(descriptor);
        error.map_or(Ok(()), Err)
    }
}

fn write_new(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        opts.access_mode(0x4004_0000).share_mode(0); // GENERIC_WRITE | WRITE_DAC
    }
    let mut f = opts.open(path).map_err(|_| "writeFailed")?;
    let result = (|| -> io::Result<()> {
        #[cfg(windows)]
        restrict_to_owner(&f)?;
        f.write_all(bytes)?;
        f.sync_all()
    })();
    drop(f);
    result.map_err(|_| {
        let _ = fs::remove_file(path);
        "writeFailed"
    })
}

// 只有发布成功的备份才保留，任意一步失败都会清理本次创建的文件。
struct Staged(PathBuf);

impl Drop for Staged {
    fn drop(&mut self) {
        if !self.0.as_os_str().is_empty() {
            let _ = fs::remove_file(&self.0);
        }
    }
}

impl Staged {
    fn create(path: PathBuf, bytes: &[u8]) -> Result<Self> {
        write_new(&path, bytes)?;
        Ok(Self(path))
    }

    fn keep(mut self) -> PathBuf {
        std::mem::take(&mut self.0)
    }
}

pub(super) fn update(
    path: &Path,
    merge: impl FnOnce(&mut Value) -> Result<()>,
) -> Result<Option<PathBuf>> {
    update_config(path, false, merge)
}

pub(super) fn update_models(
    path: &Path,
    merge: impl FnOnce(&mut Value) -> Result<()>,
) -> Result<Option<PathBuf>> {
    update_config(path, true, merge)
}

fn update_config(
    path: &Path,
    allow_model_array: bool,
    merge: impl FnOnce(&mut Value) -> Result<()>,
) -> Result<Option<PathBuf>> {
    // 本进程内串行合并，外部编辑器的修改在提交前再按字节核对。
    static LOCK: Mutex<()> = Mutex::new(());
    let _guard = LOCK.lock().map_err(|_| "writeFailed")?;
    ensure_parent(path)?;
    let original = read(path)?;
    let mut config = match &original {
        Some(bytes) => serde_json::from_slice::<Value>(bytes).map_err(|_| "invalidConfig")?,
        None => serde_json::json!({}),
    };
    let before = config.clone();
    if allow_model_array && config.is_array() {
        config = serde_json::json!({"models": config});
    }
    if !config.is_object() {
        return Err("invalidConfig");
    }
    merge(&mut config)?;
    if !config.is_object() {
        return Err("invalidConfig");
    }
    ensure_parent(path)?;
    if original.is_some() && before == config {
        return if read(path)? == original {
            Ok(None)
        } else {
            Err("changed")
        };
    }
    let mut bytes = serde_json::to_vec_pretty(&config).map_err(|_| "invalidConfig")?;
    bytes.push(b'\n');
    if bytes.len() as u64 > MAX_SIZE {
        return Err("invalidConfig");
    }

    let id = uuid::Uuid::new_v4().simple();
    let tmp = Staged::create(path.with_extension(format!("json.{id}.tmp")), &bytes)?;
    if let Some(old) = &original {
        let backup = Staged::create(path.with_extension(format!("json.{id}.bak")), old)?;
        if read(path)? != original {
            return Err("changed");
        }
        fs::rename(&tmp.0, path).map_err(|_| "writeFailed")?;
        tmp.keep();
        return Ok(Some(backup.keep()));
    }
    // 首次导入只在目标不存在时发布完整文件，避免覆盖并发创建的配置。
    fs::hard_link(&tmp.0, path).map_err(|e| match e.kind() {
        ErrorKind::AlreadyExists => "changed",
        _ => "writeFailed",
    })?;
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    struct Sandbox(PathBuf);

    impl Sandbox {
        fn new() -> Self {
            let temp = std::env::temp_dir();
            #[cfg(unix)]
            let temp = temp.canonicalize().unwrap();
            let dir = temp.join(format!("wb-agent-test-{}", uuid::Uuid::new_v4()));
            fs::create_dir(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for Sandbox {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn repeat_import_preserves_bytes_and_unique_backups() {
        let dir = Sandbox::new();
        let path = dir.0.join("nested/settings.json");
        let set_model = |name: &str| {
            update(&path, |config| {
                config["model"] = json!(name);
                Ok(())
            })
            .unwrap()
        };
        assert!(set_model("a").is_none());
        let original = br#"{ "other": true, "model": "a" }"#;
        fs::write(&path, original).unwrap();
        assert!(set_model("a").is_none());
        assert_eq!(fs::read(&path).unwrap(), original);
        let backup = set_model("b").unwrap();
        let b = fs::read(&path).unwrap();
        let next = set_model("c").unwrap();
        assert_ne!(backup, next);
        assert_eq!(fs::read(&backup).unwrap(), original);
        assert_eq!(fs::read(&next).unwrap(), b);
        let config: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(config, json!({ "other": true, "model": "c" }));
        assert_eq!(fs::read_dir(path.parent().unwrap()).unwrap().count(), 3);
        #[cfg(unix)]
        for file in [&backup, &next, &path] {
            use std::os::unix::fs::MetadataExt;
            assert_eq!(fs::metadata(file).unwrap().mode() & 0o777, 0o600);
        }
    }

    #[test]
    fn invalid_input_and_callback_error_never_replace_original() {
        let dir = Sandbox::new();
        let path = dir.0.join("settings.json");
        for text in ["", "{", "null", "[]", "// comment\n{}"] {
            fs::write(&path, text).unwrap();
            assert_eq!(update(&path, |_| Ok(())), Err("invalidConfig"));
            assert_eq!(fs::read_to_string(&path).unwrap(), text);
        }
        fs::write(&path, "{}").unwrap();
        assert_eq!(update(&path, |_| Err("conflict")), Err("conflict"));
        assert_eq!(fs::read_to_string(&path).unwrap(), "{}");
        assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 1);
    }

    #[test]
    fn external_changes_and_concurrent_creation_survive() {
        let dir = Sandbox::new();
        let path = dir.0.join("settings.json");
        for model in ["a", "b"] {
            let external = json!({"model":model}).to_string();
            let result = update(&path, |config| {
                fs::write(&path, &external).unwrap();
                config["model"] = json!("import");
                Ok(())
            });
            assert_eq!(result, Err("changed"));
            assert_eq!(fs::read_to_string(&path).unwrap(), external);
            assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 1);
        }
    }

    #[test]
    fn parallel_updates_keep_both_models() {
        let dir = Sandbox::new();
        let path = dir.0.join("settings.json");
        std::thread::scope(|scope| {
            for model in ["a", "b"] {
                let path = &path;
                scope.spawn(move || {
                    update(path, |config| {
                        config[model] = json!(true);
                        Ok(())
                    })
                    .unwrap();
                });
            }
        });
        let config: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
        assert_eq!(config, json!({ "a": true, "b": true }));
    }

    #[test]
    fn refuses_unsafe_paths() {
        let dir = Sandbox::new();
        for path in [
            PathBuf::from("settings.json"),
            dir.0.join("x/../settings.json"),
            dir.0.clone(),
        ] {
            assert_eq!(update(&path, |_| Ok(())), Err("unsafePath"), "{path:?}");
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let link = dir.0.join("link");
            symlink(&dir.0, &link).unwrap();
            assert_eq!(update(&link, |_| Ok(())), Err("unsafePath"));
            assert_eq!(
                update(&link.join("config.json"), |_| Ok(())),
                Err("unsafePath")
            );
        }
    }
}
