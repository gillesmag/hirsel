use super::*;

#[test]
fn publishing_a_file_distinguishes_replacement_from_creation() {
    let root = tempfile::tempdir().unwrap();
    let staged = root.path().join("staged");
    let target = root.path().join("target");
    fs::write(&staged, b"first").unwrap();
    durable_publish_new(&staged, &target).unwrap();
    assert_eq!(fs::read(&target).unwrap(), b"first");
    assert!(!staged.exists());

    fs::write(&staged, b"second").unwrap();
    let error = durable_publish_new(&staged, &target).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
    assert_eq!(fs::read(&target).unwrap(), b"first");
    assert_eq!(fs::read(&staged).unwrap(), b"second");

    durable_publish(&staged, &target).unwrap();
    assert_eq!(fs::read(&target).unwrap(), b"second");
    assert!(!staged.exists());
}
