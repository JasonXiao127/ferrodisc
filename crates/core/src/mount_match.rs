//! Pure path-to-mount matching (no filesystem syscalls).

use crate::types::MountTarget;
use std::path::Path;

/// Resolve the mount target that contains `path` using the longest matching prefix.
///
/// Paths are compared component-wise after lexical normalization; Windows verbatim prefixes
/// (`\\?\`) and `\\?\UNC\` forms are stripped, and separators are normalized so matching is
/// deterministic across hosts. Callers should canonicalize symlinks before calling this pure
/// helper.
pub fn resolve_mount_for_path<'a>(
    path: &Path,
    mounts: &'a [MountTarget],
) -> Option<&'a MountTarget> {
    let target = normalize_components(path);
    let mut best: Option<(&'a MountTarget, usize)> = None;
    for mount in mounts {
        let mount_components = normalize_components(&mount.path);
        if !is_component_prefix(&target, &mount_components) {
            continue;
        }
        let len = mount_components.len();
        let replace = match best {
            Some((_, best_len)) => len > best_len,
            None => true,
        };
        if replace {
            best = Some((mount, len));
        }
    }
    best.map(|(mount, _)| mount)
}

fn normalize_components(path: &Path) -> Vec<String> {
    let raw = path.to_string_lossy();
    let mut normalized = raw.replace('\\', "/");
    let mut windows_style = raw.contains('\\');
    if normalized
        .get(..8)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("//?/unc/"))
    {
        windows_style = true;
        normalized = format!("//{}", &normalized[8..]);
    } else if let Some(rest) = normalized.strip_prefix("//?/").map(str::to_string) {
        windows_style = true;
        normalized = rest;
    }
    if normalized.starts_with("//") {
        windows_style = true;
    }

    let mut parts: Vec<String> = Vec::new();
    for part in normalized.split('/') {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." {
            if matches!(parts.last(), Some(last) if last != "..") {
                parts.pop();
            } else {
                parts.push(part.to_string());
            }
            continue;
        }
        if parts.is_empty() && is_drive_component(part) {
            windows_style = true;
        }
        if windows_style {
            parts.push(part.to_ascii_lowercase());
        } else {
            parts.push(part.to_string());
        }
    }
    parts
}

fn is_drive_component(part: &str) -> bool {
    let bytes = part.as_bytes();
    bytes.len() == 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

fn is_component_prefix(path: &[String], mount: &[String]) -> bool {
    if mount.len() > path.len() {
        return false;
    }
    path.iter().zip(mount.iter()).all(|(p, m)| p == m)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn mount(path: &str) -> MountTarget {
        MountTarget {
            path: PathBuf::from(path),
            label: Some(path.to_string()),
            fs_type: "ext4".to_string(),
            total_bytes: 1_000,
            available_bytes: 500,
            is_multi_device: false,
        }
    }

    #[test]
    fn selects_longest_canonical_prefix() {
        let mounts = vec![mount("/"), mount("/home"), mount("/home/user/data")];
        let found = resolve_mount_for_path(Path::new("/home/user/data/file.bin"), &mounts);
        assert_eq!(
            found.map(|m| m.path.clone()),
            Some(PathBuf::from("/home/user/data"))
        );

        let found = resolve_mount_for_path(Path::new("/home/user/other/file.bin"), &mounts);
        assert_eq!(found.map(|m| m.path.clone()), Some(PathBuf::from("/home")));

        let found = resolve_mount_for_path(Path::new("/tmp/file.bin"), &mounts);
        assert_eq!(found.map(|m| m.path.clone()), Some(PathBuf::from("/")));
    }

    #[test]
    fn respects_component_boundaries_and_trailing_slashes() {
        let mounts = vec![mount("/home/")];
        assert!(resolve_mount_for_path(Path::new("/home2/file"), &mounts).is_none());
        assert!(resolve_mount_for_path(Path::new("/home/user/file"), &mounts).is_some());
        assert!(resolve_mount_for_path(Path::new("/home"), &mounts).is_some());
        assert!(resolve_mount_for_path(Path::new("/hom"), &mounts).is_none());
    }

    #[test]
    fn strips_windows_verbatim_prefix_and_normalizes_drive_case() {
        let mounts = vec![mount(r"C:\"), mount(r"C:\Users")];
        let found = resolve_mount_for_path(Path::new(r"\\?\C:\Users\alice\bench.tmp"), &mounts);
        assert_eq!(
            found.map(|m| m.path.clone()),
            Some(PathBuf::from(r"C:\Users"))
        );

        let found = resolve_mount_for_path(Path::new(r"c:\temp\bench.tmp"), &mounts);
        assert_eq!(found.map(|m| m.path.clone()), Some(PathBuf::from(r"C:\")));
    }

    #[test]
    fn strips_verbatim_unc_prefix() {
        let mounts = vec![mount(r"\\server\share")];
        let found =
            resolve_mount_for_path(Path::new(r"\\?\UNC\server\share\dir\file.tmp"), &mounts);
        assert_eq!(
            found.map(|m| m.path.clone()),
            Some(PathBuf::from(r"\\server\share"))
        );

        let found =
            resolve_mount_for_path(Path::new(r"\\?\unc\SERVER\Share\dir\file.tmp"), &mounts);
        assert_eq!(
            found.map(|m| m.path.clone()),
            Some(PathBuf::from(r"\\server\share"))
        );
    }

    #[test]
    fn matches_windows_components_case_insensitively_but_unix_sensitively() {
        let mounts = vec![mount(r"C:\"), mount(r"C:\Users")];
        let found = resolve_mount_for_path(Path::new(r"c:\users\alice\bench.tmp"), &mounts);
        assert_eq!(
            found.map(|m| m.path.clone()),
            Some(PathBuf::from(r"C:\Users"))
        );

        let unix_mounts = vec![mount("/"), mount("/home/User")];
        let found = resolve_mount_for_path(Path::new("/home/user/file"), &unix_mounts);
        assert_eq!(found.map(|m| m.path.clone()), Some(PathBuf::from("/")));
        assert!(resolve_mount_for_path(Path::new("/home/user/file"), &unix_mounts[1..]).is_none());
    }

    #[test]
    fn handles_empty_mount_list_and_lexical_dot_segments() {
        assert!(resolve_mount_for_path(Path::new("/tmp/a"), &[]).is_none());
        let mounts = vec![mount("/home/user")];
        let found = resolve_mount_for_path(Path::new("/home/./user/../user/file"), &mounts);
        assert_eq!(
            found.map(|m| m.path.clone()),
            Some(PathBuf::from("/home/user"))
        );
    }

    #[test]
    fn unmatched_path_returns_none() {
        let mounts = vec![mount("/mnt/data")];
        assert!(resolve_mount_for_path(Path::new("/var/tmp/file"), &mounts).is_none());
    }
}
