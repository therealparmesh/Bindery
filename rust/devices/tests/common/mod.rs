use std::{path::PathBuf, process::Command};

pub fn isolated_config_dir(test_name: &str, env_guard: &str) -> Option<PathBuf> {
    if std::env::var(env_guard).ok().as_deref() != Some(test_name) {
        let cfg = tempfile::tempdir().unwrap();
        let cache = tempfile::tempdir().unwrap();
        let status = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", test_name, "--nocapture"])
            .env(env_guard, test_name)
            .env("BINDERY_CONFIG_DIRECTORY", cfg.path())
            .env("CALIBRE_CACHE_DIRECTORY", cache.path())
            .status()
            .unwrap();
        assert!(status.success(), "child test {test_name} failed");
        return None;
    }
    Some(PathBuf::from(
        std::env::var_os("BINDERY_CONFIG_DIRECTORY").unwrap(),
    ))
}
