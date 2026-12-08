//! Operator Git credentials are opened only at an authorized HTTPS acquisition.
use hirsel_config_schema::user_v1::GitCredential;
use ureq::http::HeaderValue;

pub(super) struct Authorization {
    header: HeaderValue,
    token: String,
}

impl Authorization {
    pub(super) fn read(binding: &GitCredential) -> Result<Self, &'static str> {
        use base64::Engine;

        let (path, user) = match binding {
            GitCredential::BearerFile(file) => (file, None),
            GitCredential::BasicTokenFile { user, file } => (file, Some(user)),
        };
        let token = read_token(std::path::Path::new(path))?;
        let value = match user {
            Some(user) => format!(
                "Basic {}",
                base64::engine::general_purpose::STANDARD.encode(format!("{user}:{token}"))
            ),
            None => format!("Bearer {token}"),
        };
        let mut header =
            HeaderValue::from_maybe_shared(value).map_err(|_| "cannot encode Git credential")?;
        header.set_sensitive(true);
        Ok(Self { header, token })
    }

    pub(super) fn header(&self) -> &HeaderValue {
        &self.header
    }

    /// A reference is the one free-text protocol value that can reach a lock or receipt.
    /// Check the raw token and, for Basic, the encoded username/password pair.
    pub(super) fn echoed_in(&self, text: &str) -> bool {
        text.contains(&self.token)
            || self
                .header
                .to_str()
                .ok()
                .and_then(|h| h.strip_prefix("Basic "))
                .is_some_and(|encoded| text.contains(encoded))
    }
}

#[cfg(unix)]
fn read_token(path: &std::path::Path) -> Result<String, &'static str> {
    use rustix::fs::{Mode, OFlags, open};
    use std::io::Read;
    use std::os::unix::fs::MetadataExt;

    const LIMIT: u64 = 16 * 1024;
    let fd = open(
        path,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|_| "cannot open Git credential file without following links")?;
    let file = std::fs::File::from(fd);
    let info = file
        .metadata()
        .map_err(|_| "cannot inspect Git credential file")?;
    if !info.is_file()
        || info.uid() != rustix::process::geteuid().as_raw()
        || info.mode() & 0o077 != 0
    {
        return Err(
            "Git credential file must be a regular file owned by the operator with no group or other access",
        );
    }
    let mut bytes = Vec::new();
    file.take(LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "cannot read Git credential file")?;
    if bytes.len() as u64 > LIMIT {
        return Err("Git credential file exceeds 16 KiB");
    }
    let bytes = bytes
        .strip_suffix(b"\r\n")
        .or_else(|| bytes.strip_suffix(b"\n"))
        .unwrap_or(&bytes);
    if bytes.is_empty() || !bytes.iter().all(u8::is_ascii_graphic) {
        return Err("Git credential must be a nonempty printable ASCII token without whitespace");
    }
    Ok(std::str::from_utf8(bytes)
        .expect("checked ASCII")
        .to_owned())
}

#[cfg(not(unix))]
fn read_token(_: &std::path::Path) -> Result<String, &'static str> {
    Err("cannot verify Git credential file ownership and permissions on this platform")
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt, symlink};

    #[test]
    fn git_auth_token_file_is_private_bounded_and_one_line() {
        let dir = tempfile::tempdir().unwrap();
        let token = dir.path().join("token");
        fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&token)
            .unwrap();
        for good in [b"t0ken!".as_slice(), b"t0ken!\n", b"t0ken!\r\n"] {
            fs::write(&token, good).unwrap();
            assert_eq!(read_token(&token), Ok("t0ken!".into()));
        }
        for bad in [
            b"".as_slice(),
            b"\n",
            b"x\n\n",
            b"x\r",
            b"x\tX",
            b" x",
            b"x y",
            b"\xff",
        ] {
            fs::write(&token, bad).unwrap();
            assert!(read_token(&token).is_err());
        }
        fs::write(&token, vec![b'x'; 16 * 1024]).unwrap();
        assert_eq!(read_token(&token).unwrap().len(), 16 * 1024);
        fs::write(&token, vec![b'x'; 16 * 1024 + 1]).unwrap();
        assert!(read_token(&token).unwrap_err().contains("exceeds 16 KiB"));
        fs::write(&token, "t0ken!").unwrap();
        let alias = dir.path().join("alias");
        symlink(&token, &alias).unwrap();
        assert!(read_token(&alias).is_err());
        assert!(read_token(dir.path()).is_err());
        fs::set_permissions(&token, fs::Permissions::from_mode(0o640)).unwrap();
        assert!(read_token(&token).is_err());
    }
}
