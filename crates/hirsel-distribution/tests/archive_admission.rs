//! The shared admission entry point is exercised without an install writer.
use flate2::{Compression, write::GzEncoder};
use hirsel_distribution::{ArchiveLimits, Code, Digest, MemberKind, extract};
use std::{
    ffi::OsStr,
    fs::{self, File},
    io::{Cursor, Write},
    os::unix::fs::PermissionsExt,
};
use tar::{Builder, EntryType, Header};

hirsel_guard::install!();

fn archive(define: impl FnOnce(&mut Builder<GzEncoder<Vec<u8>>>)) -> Vec<u8> {
    let mut builder = Builder::new(GzEncoder::new(Vec::new(), Compression::fast()));
    define(&mut builder);
    builder.into_inner().unwrap().finish().unwrap()
}

fn member(
    builder: &mut Builder<GzEncoder<Vec<u8>>>,
    path: &[u8],
    kind: EntryType,
    link: Option<&str>,
    data: &[u8],
) {
    let mut header = Header::new_gnu();
    header.as_mut_bytes()[..path.len()].copy_from_slice(path);
    header.set_mode(0o6755);
    header.set_entry_type(kind);
    header.set_size(data.len() as u64);
    if let Some(link) = link {
        header.set_link_name(link).unwrap();
    }
    header.set_cksum();
    builder.append(&header, data).unwrap();
}

fn write_archive(dir: &std::path::Path, bytes: &[u8]) -> File {
    let mut file = File::options()
        .create_new(true)
        .read(true)
        .write(true)
        .open(dir.join("download.gz"))
        .unwrap();
    file.write_all(bytes).unwrap();
    file
}

#[test]
fn archive_admission() {
    let allowed = archive(|builder| {
        member(builder, b"./", EntryType::Directory, None, b"");
        member(
            builder,
            b"./libexec/hirsel/darwin-foreign/darwin-cc",
            EntryType::Regular,
            None,
            b"synthetic darwin-cc",
        );
        member(
            builder,
            b"libexec/hirsel/darwin-foreign/",
            EntryType::Directory,
            None,
            b"",
        );
        member(
            builder,
            b"libexec/hirsel/darwin-foreign/darwin-cxx",
            EntryType::Symlink,
            Some("darwin-cc"),
            b"",
        );
        member(
            builder,
            b"bin/tool",
            EntryType::Symlink,
            Some("../libexec/hirsel/darwin-foreign/darwin-cc"),
            b"",
        );
        let long_path = format!("long/{}", "x".repeat(110));
        let mut header = Header::new_gnu();
        header.set_size(1);
        header.set_mode(0o644);
        builder
            .append_data(&mut header, &long_path, Cursor::new(b"x"))
            .unwrap();
        builder
            .append_pax_extensions([("path", b"pax/long-file".as_slice())])
            .unwrap();
        member(builder, b"fallback", EntryType::Regular, None, b"pax");
    });
    let root = tempfile::tempdir().unwrap();
    let parent = File::open(root.path()).unwrap();
    let mut file = write_archive(root.path(), &allowed);
    let valid = Digest::of(&allowed);
    let limits = ArchiveLimits::default();
    let wrong_hash = extract(
        &mut file,
        Digest::of(b"tampered"),
        &parent,
        OsStr::new("uncreated"),
        limits,
    )
    .unwrap_err();
    assert_eq!(wrong_hash.code, Code::IntegrityFailure);
    assert!(!root.path().join("uncreated").exists());

    let inventory = extract(&mut file, valid, &parent, OsStr::new("stage"), limits).unwrap();
    let stage = root.path().join("stage");
    let kit = stage.join("libexec/hirsel/darwin-foreign");
    assert_eq!(
        fs::read_link(kit.join("darwin-cxx")).unwrap(),
        std::path::Path::new("darwin-cc")
    );
    assert_eq!(
        fs::read(stage.join("bin/tool")).unwrap(),
        b"synthetic darwin-cc"
    );
    assert_eq!(
        fs::read(kit.join("darwin-cxx")).unwrap(),
        b"synthetic darwin-cc"
    );
    assert_eq!(fs::read(stage.join("pax/long-file")).unwrap(), b"pax");
    assert_eq!(
        fs::read(stage.join("long").join("x".repeat(110))).unwrap(),
        b"x"
    );
    assert_eq!(
        kit.join("darwin-cc")
            .metadata()
            .unwrap()
            .permissions()
            .mode()
            & 0o7777,
        0o755
    );
    assert!(inventory.iter().any(|member| matches!(member.kind,
        MemberKind::File { executable: 0o111, sha256, .. } if sha256 == Digest::of(b"synthetic darwin-cc"))));

    for (name, cap, message) in [
        (
            "compressed",
            ArchiveLimits {
                compressed: allowed.len() as u64 - 1,
                ..limits
            },
            "compressed archive",
        ),
        (
            "expanded",
            ArchiveLimits {
                expanded: 511,
                ..limits
            },
            "expanded archive",
        ),
        (
            "member",
            ArchiveLimits {
                member: 1,
                ..limits
            },
            "member exceeds",
        ),
        (
            "count",
            ArchiveLimits {
                members: 1,
                ..limits
            },
            "member count",
        ),
    ] {
        let error = extract(&mut file, valid, &parent, OsStr::new(name), cap).unwrap_err();
        assert_eq!(error.code, Code::IntegrityFailure);
        assert!(error.detail.contains(message), "{error:?}");
    }

    for (name, path, kind, target) in [
        (
            "traversal",
            b"../outside".as_slice(),
            EntryType::Regular,
            None,
        ),
        ("absolute", b"/outside".as_slice(), EntryType::Regular, None),
        ("non-utf8", b"dir/\xff".as_slice(), EntryType::Regular, None),
        (
            "reserved",
            b"./install-receipt.json".as_slice(),
            EntryType::Regular,
            None,
        ),
        (
            "hardlink",
            b"alias".as_slice(),
            EntryType::Link,
            Some("real"),
        ),
        (
            "external-link",
            b"alias".as_slice(),
            EntryType::Symlink,
            Some("../outside"),
        ),
        (
            "dangling",
            b"alias".as_slice(),
            EntryType::Symlink,
            Some("missing"),
        ),
        (
            "symlink-directory",
            b"alias".as_slice(),
            EntryType::Symlink,
            Some("dir"),
        ),
        ("duplicate", b"./real".as_slice(), EntryType::Regular, None),
    ] {
        let bytes = archive(|builder| {
            member(builder, b"real", EntryType::Regular, None, b"fixture");
            member(builder, b"dir", EntryType::Directory, None, b"");
            member(builder, path, kind, target, b"");
        });
        let case = tempfile::tempdir().unwrap();
        let mut input = write_archive(case.path(), &bytes);
        let error = extract(
            &mut input,
            Digest::of(&bytes),
            &parent,
            OsStr::new(name),
            limits,
        )
        .unwrap_err();
        assert_eq!(error.code, Code::IntegrityFailure, "{name}: {error:?}");
        assert!(!root.path().join("outside").exists());
    }

    let bytes = archive(|builder| {
        member(builder, b"alias", EntryType::Symlink, Some("regular"), b"");
        member(
            builder,
            b"alias/file",
            EntryType::Regular,
            None,
            b"never write through a link",
        );
        member(builder, b"regular", EntryType::Regular, None, b"fixture");
    });
    let case = tempfile::tempdir().unwrap();
    let mut input = write_archive(case.path(), &bytes);
    assert_eq!(
        extract(
            &mut input,
            Digest::of(&bytes),
            &parent,
            OsStr::new("collision"),
            limits
        )
        .unwrap_err()
        .code,
        Code::IntegrityFailure
    );

    let truncated = &allowed[..allowed.len() - 4];
    let case = tempfile::tempdir().unwrap();
    let mut input = write_archive(case.path(), truncated);
    assert_eq!(
        extract(
            &mut input,
            Digest::of(truncated),
            &parent,
            OsStr::new("truncated"),
            limits
        )
        .unwrap_err()
        .code,
        Code::IntegrityFailure
    );
}
