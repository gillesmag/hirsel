//! Read the restore's code prefix over the read-only Bucket helper.
use crate::operator_cli::bucket;
use hirsel_core_driver::code_admission::{
    AdmissionError, AdmissionLimits, ObjectKey, ObjectKind, send_fetched_release,
};
use hirsel_core_ids::ContentHash;
use hirsel_core_ir::release_recipe::Recipe;
use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::Child;
use std::time::{Duration, Instant};

struct Fetcher {
    stream: UnixStream,
    deadline: Instant,
}

struct Helper(Child);

impl Drop for Helper {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn remaining(deadline: Instant) -> io::Result<Duration> {
    deadline
        .checked_duration_since(Instant::now())
        .filter(|remaining| !remaining.is_zero())
        .ok_or(io::ErrorKind::TimedOut.into())
}

impl Fetcher {
    fn request(&mut self, key: ObjectKey, cap: u64) -> io::Result<u64> {
        let tag = match key.kind {
            ObjectKind::Recipe => 0,
            ObjectKind::Group => 1,
            ObjectKind::Body => 2,
            ObjectKind::Annex => 3,
            ObjectKind::ForeignArchive => 4,
            ObjectKind::Value => 5,
        };
        let mut frame = [0; 41];
        frame[0] = tag;
        frame[1..33].copy_from_slice(&key.hash.0);
        frame[33..].copy_from_slice(&cap.to_le_bytes());
        self.stream
            .set_write_timeout(Some(remaining(self.deadline)?))?;
        self.stream.write_all(&frame)?;
        let mut length = [0; 8];
        self.read_exact(&mut length).map_err(|error| {
            if error.kind() == io::ErrorKind::UnexpectedEof {
                io::Error::other(format!(
                    "{:?} {} is unavailable at the code prefix",
                    key.kind, key.hash
                ))
            } else {
                error
            }
        })?;
        Ok(u64::from_le_bytes(length))
    }
}

impl Read for Fetcher {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        self.stream
            .set_read_timeout(Some(remaining(self.deadline)?))?;
        self.stream.read(bytes)
    }
}

pub(in super::super) fn send(
    stream: &mut UnixStream,
    profile: &Path,
    root: ContentHash,
    limits: &AdmissionLimits,
    deadline: Instant,
) -> Result<(), AdmissionError> {
    let (here, there) = UnixStream::pair()?;
    let _helper = Helper(bucket::fetch_code(profile, there, remaining(deadline)?)?);
    relay(stream, here, root, limits, deadline)
}

fn relay(
    stream: &mut UnixStream,
    source: UnixStream,
    root: ContentHash,
    limits: &AdmissionLimits,
    deadline: Instant,
) -> Result<(), AdmissionError> {
    let mut fetcher = Fetcher {
        stream: source,
        deadline,
    };
    let recipe = ObjectKey {
        kind: ObjectKind::Recipe,
        hash: root,
    };
    let length = fetcher.request(recipe, limits.recipe_bytes as u64)?;
    let length = usize::try_from(length)
        .ok()
        .filter(|&n| n <= limits.recipe_bytes)
        .ok_or(AdmissionError::Malformed("archived recipe length"))?;
    let mut bytes = vec![0; length];
    fetcher.read_exact(&mut bytes)?;
    if Recipe::hash(&bytes) != root {
        return Err(AdmissionError::Hash(root));
    }
    send_fetched_release(stream, root, &bytes, limits, deadline, |key, len, out| {
        let frame = fetcher.request(key, len)?;
        if len.checked_add(41) != Some(frame) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "archived object length",
            ));
        }
        if io::copy(&mut (&mut fetcher).take(frame), out)? != frame {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "archived object frame",
            ));
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::launcher::{
        objects::Records,
        recovery::{Release, retained},
    };
    use crate::operator::RestoreCode;
    use hirsel_core_driver::code_admission::{
        AdmissionStore, ControlConnection, NativeSemantics, Verdicts,
    };
    use hirsel_core_driver::code_store::CodeStore;
    use hirsel_core_driver::test_fixtures::admission::{Fixture, limits};

    #[test]
    fn restored_release_fetches_needed_code_when_assembly_was_collected() {
        let dir = tempfile::tempdir().unwrap();
        let records = Records::open(dir.path()).unwrap();
        let identity = ContentHash([7; 32]);
        let mut fixture = Fixture::leaf();
        let recipe = fixture.recipe.encode();
        let expected = Recipe::hash(&recipe);
        let source = RestoreCode {
            recipe: expected.0.to_vec(),
            profile: "/restore-source.json".into(),
        };
        let error = retained(records.assembly(identity), None).err().unwrap();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
        let Release::Archived { recipe: root, .. } =
            retained(records.assembly(identity), Some(&source)).unwrap()
        else {
            panic!("collected assembly must use the code prefix");
        };
        assert_eq!(root, expected);

        let local = fixture.objects.pop_first().unwrap();
        for missing in [false, true] {
            let limits = limits();
            let deadline = Instant::now() + limits.timeout.unwrap();
            let temp = tempfile::tempdir().unwrap();
            let store = AdmissionStore::open(temp.path(), 1 << 20).unwrap();
            let code = CodeStore::new(temp.path());
            code.put(local.0.kind, &local.1).unwrap();
            let (mut client, server) = UnixStream::pair().unwrap();
            let (source, mut bucket) = UnixStream::pair().unwrap();
            std::thread::scope(|scope| {
                let serve = scope.spawn(|| {
                    let mut request = [0; 41];
                    bucket.read_exact(&mut request).unwrap();
                    assert_eq!(request[0], 0);
                    assert_eq!(&request[1..33], &expected.0);
                    bucket
                        .write_all(&(recipe.len() as u64).to_le_bytes())
                        .unwrap();
                    bucket.write_all(&recipe).unwrap();
                    let mut keys = std::collections::BTreeSet::new();
                    while bucket.read_exact(&mut request).is_ok() {
                        assert_ne!(&request[1..33], &local.0.hash.0);
                        let hash = ContentHash(request[1..33].try_into().unwrap());
                        let (&key, data) = fixture
                            .objects
                            .iter()
                            .find(|(key, _)| key.hash == hash)
                            .unwrap();
                        assert!(keys.insert(key), "duplicate key {key:?}");
                        assert_eq!(
                            u64::from_le_bytes(request[33..].try_into().unwrap()),
                            data.len() as u64
                        );
                        if missing {
                            break;
                        }
                        let mut frame = fixture.objects(&[key]);
                        assert_eq!(frame.pop(), Some(0));
                        assert_eq!(request[0], frame[0]);
                        bucket
                            .write_all(&(frame.len() as u64).to_le_bytes())
                            .unwrap();
                        bucket.write_all(&frame).unwrap();
                    }
                    drop(bucket);
                    keys
                });
                let fetch =
                    scope.spawn(move || relay(&mut client, source, root, &limits, deadline));
                let mut connection = ControlConnection::local(server);
                let admitted = store.admit_for_runtime(
                    hirsel_compiler_id::IDENTITY,
                    &mut connection,
                    &limits,
                    deadline,
                    &NativeSemantics,
                    false,
                    None,
                    None,
                    Some(root),
                    None,
                    &Verdicts::default(),
                );
                drop(connection);
                let fetched = fetch.join().unwrap();
                let keys = serve.join().unwrap();
                if missing {
                    assert!(matches!(admitted, Err(AdmissionError::Disconnected)));
                    assert!(
                        fetched
                            .unwrap_err()
                            .to_string()
                            .contains("is unavailable at the code prefix")
                    );
                    assert_eq!(keys.len(), 1);
                } else {
                    assert_eq!(admitted.unwrap().release().root(), expected);
                    assert_eq!(keys, fixture.objects.keys().copied().collect());
                    fetched.unwrap();
                }
            });
        }
    }
}
