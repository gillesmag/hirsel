use std::{
    io,
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Resolved {
    pub mount_root: PathBuf,
    pub directory: PathBuf,
}

impl Resolved {
    /// Stops at `mount_root` rather than walking into `/sys/fs`, `/sys`, or `/`.
    pub fn ancestors(&self) -> impl Iterator<Item = &Path> {
        self.directory
            .ancestors()
            .take_while(|path| path.starts_with(&self.mount_root))
    }
}

/// Picks the cgroup2 mount with the longest matching root (first on tie).
/// Returns `Unsupported` with no v2 membership/mount, or `NotFound` if outside every mount root.
pub fn resolve(mountinfo: &str, cgroup: &str) -> io::Result<PathBuf> {
    resolve_mounted(mountinfo, cgroup).map(|resolved| resolved.directory)
}

pub fn resolve_mounted(mountinfo: &str, cgroup: &str) -> io::Result<Resolved> {
    let unsupported = |why| io::Error::new(io::ErrorKind::Unsupported, why);
    let path = cgroup
        .lines()
        .find_map(|line| line.strip_prefix("0::"))
        .ok_or_else(|| unsupported("no cgroup v2 membership"))?;
    let path = Path::new(path);
    let mut mounts = 0;
    let mut best: Option<(usize, Resolved)> = None;
    for line in mountinfo.lines() {
        // id parent major:minor root point options [optional...] - fstype source super
        let Some((before, after)) = line.split_once(" - ") else {
            continue;
        };
        if after.split(' ').next() != Some("cgroup2") {
            continue;
        }
        let mut fields = before.split(' ');
        let Some(root_field) = fields.nth(3) else {
            continue;
        };
        let Some(point_field) = fields.next() else {
            continue;
        };
        if fields.next().is_none() {
            continue;
        }
        mounts += 1;
        let root = unescape(root_field);
        let Ok(within) = path.strip_prefix(&root) else {
            continue;
        };
        let depth = root.components().count();
        if best.as_ref().is_none_or(|(best, _)| depth > *best) {
            let mount_root = unescape(point_field);
            let directory = if within.as_os_str().is_empty() {
                mount_root.clone()
            } else {
                mount_root.join(within)
            };
            best = Some((
                depth,
                Resolved {
                    mount_root,
                    directory,
                },
            ));
        }
    }
    match best {
        Some((_, resolved)) => Ok(resolved),
        None if mounts == 0 => Err(unsupported("no cgroup2 mount")),
        None => Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!(
                "cgroup v2 membership {} is outside every cgroup2 mount",
                path.display()
            ),
        )),
    }
}

fn unescape(field: &str) -> PathBuf {
    use std::os::unix::ffi::OsStringExt as _;
    let bytes = field.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let octal = bytes
            .get(i + 1..i + 4)
            .filter(|digits| bytes[i] == b'\\' && digits.iter().all(|d| (b'0'..=b'7').contains(d)))
            .map(|d| (d[0] - b'0') << 6 | (d[1] - b'0') << 3 | (d[2] - b'0'));
        match octal {
            Some(byte) => {
                out.push(byte);
                i += 4;
            }
            None => {
                out.push(bytes[i]);
                i += 1;
            }
        }
    }
    PathBuf::from(std::ffi::OsString::from_vec(out))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ancestors_stop_at_cgroup_v2_mount_root() {
        let mountinfo = "\
22 1 0:21 / /sys rw,nosuid - sysfs sysfs rw
28 22 0:26 / /sys/fs/cgroup rw,nosuid - cgroup2 cgroup2 rw,nsdelegate
";
        let resolved =
            resolve_mounted(mountinfo, "0::/user.slice/user-1000.slice/session-1.scope").unwrap();
        assert_eq!(resolved.mount_root, Path::new("/sys/fs/cgroup"));
        assert_eq!(
            resolved.directory,
            Path::new("/sys/fs/cgroup/user.slice/user-1000.slice/session-1.scope")
        );
        let walked: Vec<&Path> = resolved.ancestors().collect();
        assert_eq!(
            walked,
            vec![
                Path::new("/sys/fs/cgroup/user.slice/user-1000.slice/session-1.scope"),
                Path::new("/sys/fs/cgroup/user.slice/user-1000.slice"),
                Path::new("/sys/fs/cgroup/user.slice"),
                Path::new("/sys/fs/cgroup"),
            ]
        );
        assert!(!walked.contains(&Path::new("/sys/fs")));
        assert!(!walked.contains(&Path::new("/sys")));
        assert!(!walked.contains(&Path::new("/")));
    }

    #[test]
    fn root_cgroup_and_namespaced_mounts_resolve_within_mount_root() {
        let mountinfo = "\
28 22 0:26 / /sys/fs/cgroup rw - cgroup2 cgroup2 rw
29 22 0:26 /kubepods/pod1 /mnt/pod\\040cg rw - cgroup2 cgroup2 rw
";
        let root_cg = resolve_mounted(mountinfo, "0::/").unwrap();
        assert_eq!(
            root_cg.ancestors().collect::<Vec<_>>(),
            vec![Path::new("/sys/fs/cgroup")]
        );
        let namespaced = resolve_mounted(mountinfo, "0::/kubepods/pod1/crio-abc").unwrap();
        assert_eq!(namespaced.mount_root, Path::new("/mnt/pod cg"));
        assert_eq!(namespaced.directory, Path::new("/mnt/pod cg/crio-abc"));
        assert_eq!(
            namespaced.ancestors().collect::<Vec<_>>(),
            vec![Path::new("/mnt/pod cg/crio-abc"), Path::new("/mnt/pod cg")]
        );
        assert_eq!(
            resolve(mountinfo, "0::/kubepods/pod1/crio-abc").unwrap(),
            Path::new("/mnt/pod cg/crio-abc")
        );
    }

    #[test]
    fn missing_membership_or_mount_reports_expected_errors() {
        let mountinfo = "28 22 0:26 /only/sub /sys/fs/cgroup rw - cgroup2 cgroup2 rw\n";
        assert_eq!(
            resolve_mounted(mountinfo, "1:name=systemd:/a")
                .unwrap_err()
                .kind(),
            io::ErrorKind::Unsupported
        );
        assert_eq!(
            resolve_mounted("22 1 0:21 / /sys rw - sysfs sysfs rw\n", "0::/")
                .unwrap_err()
                .kind(),
            io::ErrorKind::Unsupported
        );
        assert_eq!(
            resolve_mounted(mountinfo, "0::/other").unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
    }
}
