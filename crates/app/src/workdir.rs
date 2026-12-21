//! Where session captures are kept while measuring.

use std::path::{Path, PathBuf};

/// `sessions/` next to the app (a portable install keeps its data with it),
/// or under `fallback` (the per-user app data folder) when the app's folder
/// cannot be written.
pub fn sessions_root(app_dir: Option<&Path>, fallback: &Path) -> PathBuf {
    sub_root("sessions", app_dir, fallback)
}

/// `apps/` directory for installed HTML / bundle apps, next to the app when
/// writable or under `fallback` otherwise.
pub fn apps_root(app_dir: Option<&Path>, fallback: &Path) -> PathBuf {
    sub_root("apps", app_dir, fallback)
}

/// `calibrations/` directory for saved calibration packages (`.impcal.json` or
/// `.ady`), next to the app when writable or under `fallback` otherwise.
pub fn calibrations_root(app_dir: Option<&Path>, fallback: &Path) -> PathBuf {
    sub_root("calibrations", app_dir, fallback)
}

fn sub_root(name: &str, app_dir: Option<&Path>, fallback: &Path) -> PathBuf {
    if let Some(dir) = app_dir {
        let target = dir.join(name);
        if std::fs::create_dir_all(&target).is_ok() {
            let probe = target.join(".write-test");
            if std::fs::write(&probe, b"").is_ok() {
                let _ = std::fs::remove_file(probe);
                return target;
            }
        }
    }
    fallback.join(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sessions_go_next_to_the_app_when_that_folder_is_writable() {
        let tmp = tempfile::tempdir().unwrap();
        let fallback = tmp.path().join("appdata");
        assert_eq!(sessions_root(Some(tmp.path()), &fallback), tmp.path().join("sessions"));
    }

    #[test]
    fn sessions_fall_back_when_the_app_folder_is_not_writable() {
        let tmp = tempfile::tempdir().unwrap();
        let blocker = tmp.path().join("file");
        std::fs::write(&blocker, "").unwrap(); // a file: no folder can be made inside it
        let fallback = tmp.path().join("appdata");
        assert_eq!(sessions_root(Some(&blocker), &fallback), fallback.join("sessions"));
        assert_eq!(sessions_root(None, &fallback), fallback.join("sessions"));
    }
}
