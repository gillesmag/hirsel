use super::*;

pub fn check_mount_records() {
    let mounts = br"10 1 0:40 / /foreign/Windows\040drive rw shared:3 - 9p C:\134 rw,aname=drvfs;path=C:\134Users\040and\040Data
11 1 0:40 /Users/Ada /srv/aliased rw - 9p C:\134 rw,aname=drvfs;path=C:\134
12 10 8:1 / /foreign/Windows\040drive/ext rw - ext4 /dev/vda rw
13 1 0:41 / /mnt/c rw - 9p host rw,aname=ordinary
14 1 0:42 / /mnt/d rw - 9p host rw,aname=drvfs-extra;path=D:\134
15 1 0:43 / /mounted/legacy rw - drvfs C:\134 rw
16 1 0:44 / /foreign/e rw - virtiofs drvfsE rw
17 1 0:45 / /mnt/f rw - virtiofs linux-share rw
18 1 0:46 /{00000000-0000-0000-0000-000000000001}/notes /srv/bind rw - virtiofs drvfsa rw
19 1 0:47 / /other rw - virtiofs {00000000-0000-0000-0000-000000000002} rw
20 1 0:48 / /windows-share rw - 9p host rw,aname=drvfs;path=UNC\134host\134share
21 1 0:49 / /mnt/g rw - 9p host rw,aname=drvfs;path=/root
22 1 0:50 / /mnt/h rw - fuse.drvfs H:\134 rw";
    for (id, expected) in [
        ("10", Some("9p")),
        ("11", Some("9p")),
        ("12", None),
        ("13", None),
        ("14", None),
        ("15", Some("drvfs")),
        ("16", Some("virtiofs")),
        ("17", None),
        ("18", Some("virtiofs")),
        ("19", None),
        ("20", Some("9p")),
        ("21", None),
        ("22", None),
        ("23", None),
    ] {
        assert_eq!(
            classify(mounts, id.as_bytes(), |tag| tag
                == b"{00000000-0000-0000-0000-000000000001}"),
            expected,
            "mount ID {id}"
        );
    }
    assert!(windows_path(br"C:\Users\Ada"));
    assert!(windows_path(br"\\host\share"));
    assert!(!windows_path(b"/host/share"));
}
