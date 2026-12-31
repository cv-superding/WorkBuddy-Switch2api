//! 持久化防护范围和手选的安装根。运行进程、注册表等已知路径要直接检查，
//! 只有 Programs 等安装容器才需要枚举一层子目录。
use super::{config, install_root_from_exe, read_install, Edition, InstallInfo};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

#[derive(Default, Serialize, Deserialize, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(super) struct GuardPreferences {
    pub manual_dirs: Vec<PathBuf>,
    pub protected_editions: Vec<Edition>,
    // 恢复失败时保留原范围，重试不会漏掉上次未恢复的版本或共享目录。
    #[serde(default)]
    pub pending_restore: Vec<Edition>,
    #[serde(default)]
    pub release_shared: bool,
}

impl GuardPreferences {
    fn file() -> PathBuf {
        config::store_dir().join("update-guard.json")
    }

    pub fn load(legacy_global: bool) -> Result<Self, String> {
        Self::read(&Self::file(), legacy_global)
    }

    fn read(file: &Path, legacy_global: bool) -> Result<Self, String> {
        match std::fs::read_to_string(file) {
            Ok(text) => {
                let saved: Self = serde_json::from_str(&text)
                    .map_err(|e| format!("更新防护配置损坏 {}：{e}", file.display()))?;
                if saved.manual_dirs.iter().any(|p| !p.is_absolute())
                    || !matches!(saved.protected_editions.as_slice(), [] | [_] | [Edition::Domestic, Edition::International])
                {
                    return Err(format!("更新防护配置无效：{}", file.display()));
                }
                Ok(saved)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let mut prefs = Self::default();
                if legacy_global {
                    prefs.protected_editions = Edition::ALL.to_vec();
                }
                Ok(prefs)
            }
            Err(e) => Err(format!("读取更新防护配置失败 {}：{e}", file.display())),
        }
    }

    pub fn save(&self) -> Result<(), String> {
        self.write(&Self::file())
    }

    fn write(&self, file: &Path) -> Result<(), String> {
        let json = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        if let Some(parent) = file.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("{}：{e}", parent.display()))?;
        }
        config::atomic_write(file, &json)
            .map_err(|e| format!("保存更新防护配置失败 {}：{e}", file.display()))?;
        if Self::read(file, false)? != *self {
            return Err("更新防护配置已被修改，请刷新后重试。".into());
        }
        Ok(())
    }

    pub fn missing_manual(&self, installs: &[InstallInfo]) -> Vec<&PathBuf> {
        self.manual_dirs.iter().filter(|path| {
            !installs.iter().any(|info| path_key(Path::new(&info.dir)) == path_key(path))
        }).collect()
    }

    pub fn add(&mut self, picked: &Path) -> Result<(), String> {
        if !picked.is_absolute() || !picked.is_dir() {
            return Err("请选择本机 WorkBuddy 安装目录。".into());
        }
        let root = normalize_root(picked);
        if read_install(&root).is_none() {
            return Err(format!("未识别到 WorkBuddy，请选安装根目录或 versions 下的版本目录：{}", picked.display()));
        }
        let key = path_key(&root);
        if !self.manual_dirs.iter().any(|dir| path_key(dir) == key) {
            self.manual_dirs.push(root);
        }
        Ok(())
    }
}

fn path_key(path: &Path) -> String {
    let canonical = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    canonical.to_string_lossy().to_lowercase()
}

fn normalize_root(dir: &Path) -> PathBuf {
    let versions = |p: &Path| p.file_name().is_some_and(|n| n.eq_ignore_ascii_case("versions"));
    let parent = if versions(dir) {
        dir.parent()
    } else {
        dir.parent().filter(|p| versions(p)).and_then(Path::parent)
    };
    if let Some(root) = parent {
        if super::product_json_in(root).is_some() {
            return root.to_path_buf();
        }
    }
    dir.to_path_buf()
}

fn collect_installs(roots: Vec<PathBuf>, containers: Vec<PathBuf>) -> Vec<InstallInfo> {
    let children = containers.iter().filter_map(|p| std::fs::read_dir(p).ok())
        .flatten().flatten().map(|e| e.path());
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for dir in roots.into_iter().chain(children) {
        if !dir.is_dir() || super::product_json_in(&dir).is_none() {
            continue;
        }
        let root = normalize_root(&dir);
        if seen.insert(path_key(&root)) {
            if let Some(info) = read_install(&root) {
                out.push(info);
            }
        }
    }
    out.sort_by(|a, b| a.dir.cmp(&b.dir));
    out
}

pub(super) fn discover_installs(manual: &[PathBuf]) -> Vec<InstallInfo> {
    let mut roots = manual.to_vec();
    let mut containers = Vec::new();
    if let Some(local) = std::env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty()) {
        containers.push(PathBuf::from(local).join("Programs"));
    }
    for var in ["PROGRAMFILES", "PROGRAMFILES(X86)"] {
        if let Some(dir) = std::env::var_os(var).filter(|v| !v.is_empty()) {
            containers.push(PathBuf::from(dir));
        }
    }
    if let Some(exe) = config::load_workbuddy_exe_cache() {
        roots.extend(install_root_from_exe(&exe));
    }
    #[cfg(windows)]
    {
        use crate::modules::process;
        for drive in process::existing_windows_drives() {
            let base = PathBuf::from(format!("{drive}:/"));
            containers.push(base.join("AdobeAll"));
            for name in ["WorkBuddy", "WorkBuddyAI", "CodeBuddy", "WorkBuddy Code CN"] {
                roots.push(base.join(name));
            }
        }
        let running = process::windows_running_workbuddy_exes();
        let registered = process::windows_registry_exe_candidates();
        for exe in running.into_iter().chain(registered) {
            roots.extend(install_root_from_exe(&exe));
        }
    }
    collect_installs(roots, containers)
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::{patch_installs, plan_scope, PRODUCT_JSON_REL, STARTUP_UPDATE_KEY};
    use std::fs;
    use std::process::Command;

    struct Fixture(PathBuf);

    impl Fixture {
        fn new() -> Self {
            let root = std::env::temp_dir().join(format!("guard-install-{}", uuid::Uuid::new_v4()));
            fs::create_dir(&root).unwrap();
            Self(root)
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn product(dir: &Path, data: &str) -> PathBuf {
        let file = dir.join(PRODUCT_JSON_REL);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, serde_json::json!({
            "dataFolderName": data,
            "isOversea": data == ".workbuddy-ai",
            "updates": { "startupForceAutoUpdate": true },
        }).to_string()).unwrap();
        file
    }

    #[test]
    fn custom_versioned_root_is_found_once_and_tracks_upgrades() {
        let sandbox = Fixture::new();
        let root = sandbox.0.join("本地 软件").join("客户自定义");
        let version = root.join("versions/5.13.2");
        let exe = version.join("WorkBuddy-app.exe");
        product(&version, ".workbuddy");
        let auto_root = install_root_from_exe(&exe).unwrap();
        let auto = collect_installs(vec![auto_root.clone()], vec![]);
        assert_eq!(auto.len(), 1);
        assert_eq!(auto[0].version.as_deref(), Some("5.13.2"));
        let mut prefs = GuardPreferences::default();
        prefs.add(&version).unwrap();
        prefs.add(&root).unwrap();
        prefs.add(&root.join("versions")).unwrap();
        assert_eq!(prefs.manual_dirs, [root.clone()]);
        let file = sandbox.0.join("switch/update-guard.json");
        prefs.write(&file).unwrap();
        product(&root.join("versions/5.13.10"), ".workbuddy");
        product(&root.join("versions/.5.15.1.staging"), ".workbuddy-ai");
        let saved = GuardPreferences::read(&file, false).unwrap();
        let mut candidates = saved.manual_dirs.clone();
        candidates.push(auto_root);
        let all = collect_installs(candidates, vec![root.parent().unwrap().into()]);
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].version.as_deref(), Some("5.13.10"));
        assert_eq!(all[0].edition.as_deref(), Some("domestic"));
        assert!(saved.missing_manual(&all).is_empty());
        assert_eq!(saved.missing_manual(&[]), [&root]);
    }

    #[test]
    fn unrelated_folders_and_corrupt_prefs_are_not_adopted() {
        let sandbox = Fixture::new();
        let mut prefs = GuardPreferences::default();
        for name in ["../foreign", "other-product", ".workbuddy/../other"] {
            product(&sandbox.0, name);
            assert!(prefs.add(&sandbox.0).is_err());
        }
        assert!(prefs.manual_dirs.is_empty());
        let file = sandbox.0.join("update-guard.json");
        assert_eq!(GuardPreferences::read(&file, true).unwrap().protected_editions, Edition::ALL);
        fs::write(&file, "{").unwrap();
        assert!(GuardPreferences::read(&file, true).is_err());
    }

    #[test]
    fn scope_changes_and_retries_only_touch_selected_installations() {
        // 客户端设置使用 home_dir()。在独立进程中切换测试目录，避免影响并行测试。
        const MARKER: &str = "WB_SWITCH_TEST_INSTALL_SCOPE";
        if std::env::var_os(MARKER).is_none() {
            let sandbox = Fixture::new();
            let status = Command::new(std::env::current_exe().unwrap())
                .arg("--exact")
                .arg(concat!(module_path!(), "::scope_changes_and_retries_only_touch_selected_installations").split_once("::").unwrap().1)
                .env(MARKER, &sandbox.0)
                .env("WB_SWITCH_HOME_OVERRIDE", &sandbox.0)
                .status().unwrap();
            assert!(status.success());
            assert!(sandbox.0.join("checked").is_file());
            return;
        }
        let base = PathBuf::from(std::env::var_os(MARKER).unwrap());
        assert_eq!(base, config::home_dir());
        assert!(base.file_name().unwrap().to_string_lossy().starts_with("guard-install-"));
        let domestic = base.join("test-cn");
        let overseas = base.join("test-ai");
        let cn = product(&domestic.join("versions/5.13.2"), ".workbuddy");
        let ai = product(&overseas, ".workbuddy-ai");
        let pristine = fs::read(&ai).unwrap();
        let mut prefs = GuardPreferences::default();
        prefs.add(&domestic).unwrap();
        prefs.add(&overseas).unwrap();
        let apply = |prefs: &GuardPreferences| {
            let mut errors = vec![];
            let installs = collect_installs(prefs.manual_dirs.clone(), vec![]);
            patch_installs(&installs, prefs, &mut errors);
            errors
        };
        let flag = |path: &Path| {
            let value: serde_json::Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
            value["updates"][STARTUP_UPDATE_KEY].as_bool().unwrap()
        };
        plan_scope(&mut prefs, vec![Edition::Domestic], false);
        prefs.save().unwrap();
        assert!(apply(&prefs).is_empty());
        assert!(!flag(&cn));
        assert_eq!(pristine, fs::read(&ai).unwrap());
        assert!(!base.join(".workbuddy-ai").exists());
        assert!(!prefs.release_shared);
        let next_cn = product(&domestic.join("versions/5.13.3"), ".workbuddy");
        let mut prefs = GuardPreferences::load(false).unwrap();
        assert!(apply(&prefs).is_empty());
        assert!(!flag(&next_cn));
        assert!(flag(&ai));
        plan_scope(&mut prefs, Edition::ALL.to_vec(), false);
        assert!(apply(&prefs).is_empty());
        assert!(!flag(&ai));
        let app = base.join(".workbuddy/app/app-config.json");
        let valid = fs::read(&app).unwrap();
        fs::write(&app, "invalid").unwrap();
        plan_scope(&mut prefs, vec![Edition::International], true);
        assert!(prefs.release_shared);
        assert!(!apply(&prefs).is_empty());
        prefs.save().unwrap();
        fs::write(&app, valid).unwrap();
        let mut retry = GuardPreferences::load(false).unwrap();
        plan_scope(&mut retry, vec![Edition::International], false);
        assert!(retry.release_shared);
        assert!(apply(&retry).is_empty());
        assert!(flag(&next_cn));
        assert!(!flag(&ai));
        assert_eq!(read_install(&domestic).unwrap().user_flag, Some(true));
        assert_eq!(read_install(&overseas).unwrap().user_flag, Some(false));
        fs::write(base.join("checked"), []).unwrap();
    }
}
