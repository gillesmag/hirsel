use hirsel_test_platform::fault::{self, Armed, InstallScope, Point, Role};
use std::fs::File;
use std::io;
use std::os::unix::net::UnixStream;
use std::sync::Mutex;
use std::time::Duration;

static CONTROLLER: Mutex<Option<Armed>> = Mutex::new(None);

pub fn arm_dev(args: &mut Vec<String>) -> io::Result<()> {
    let [flag, fd, verb, ..] = args.as_slice() else {
        return Ok(());
    };
    if flag != fault::CONTROLLER_FLAG {
        return Ok(());
    }
    let fd = fd.parse().ok().filter(|_| verb == "dev").ok_or_else(|| {
        io::Error::other("the fault controller requires an inherited socket and a dev request")
    })?;
    // SAFETY: this entry point adopts the explicitly designated inherited
    // descriptor before taking any application or child-launch descriptors.
    let socket = unsafe { fault::inherit(fd) }?;
    socket.set_read_timeout(Some(Duration::from_secs(300)))?;
    socket.set_write_timeout(Some(Duration::from_secs(300)))?;
    let mut slot = CONTROLLER.lock().unwrap();
    if slot.is_some() {
        return Err(io::Error::other("dev fault controller already armed"));
    }
    *slot = Some(Armed::receive(socket, |role| {
        matches!(role, Role::Dev | Role::Installer)
    })?);
    args.drain(..2);
    Ok(())
}

pub fn before_state_rename() -> io::Result<()> {
    let mut slot = CONTROLLER.lock().unwrap();
    if let Some(controller) = slot.as_mut() {
        controller.hit(Point::DevStateBeforeRename)?;
    }
    Ok(())
}

pub(crate) fn installer(scope: InstallScope, answer: &File) -> io::Result<Option<UnixStream>> {
    let mut slot = CONTROLLER.lock().unwrap();
    let Some(controller) = slot
        .as_ref()
        .filter(|controller| controller.plan().point.role() == Role::Installer)
    else {
        return Ok(None);
    };
    let (own, subject) = controller.install_pair(scope)?;
    let answer = answer.try_clone()?;
    if let Some(mut controller) = slot.take() {
        std::thread::Builder::new()
            .name("fault-controller".into())
            .spawn(move || {
                let result = controller.supervise_install(own, scope, |bytes| {
                    if installed_answer(bytes) {
                        if answer.metadata()?.len() != 0 {
                            return Err(io::Error::other("the install answer already escaped"));
                        }
                        return Ok(true);
                    }
                    Ok(false)
                });
                if let Err(error) = result {
                    eprintln!("hirsel fault controller: {error}");
                }
            })?;
    }
    Ok(Some(subject))
}

fn installed_answer(bytes: &[u8]) -> bool {
    use crate::launcher::session::{HostReply, Wire};
    matches!(HostReply::decode(bytes), Ok(HostReply::Installed(v, false)) if v != 0)
}

#[test]
fn only_a_successful_install_matches_the_reply_cut() {
    use crate::launcher::session::{HostReply, InstallRefusal, Wire};
    assert!(installed_answer(&HostReply::Installed(7, false).encode()));
    for reply in [
        HostReply::Installed(0, false),
        HostReply::Installed(7, true),
        HostReply::InstallRefused(InstallRefusal::Held),
        HostReply::Staged(7, vec![]),
    ] {
        assert!(!installed_answer(&reply.encode()));
    }
    let mut invalid = HostReply::Installed(7, false).encode();
    invalid.push(0);
    assert!(!installed_answer(&invalid));
    invalid.truncate(12);
    assert!(!installed_answer(&invalid));
}

#[test]
fn installer_rejects_the_wrong_role_attempt_and_closed_socket() {
    use fault::{Action, Installer, Plan};
    let scope = InstallScope {
        image: [2; 32],
        store: (3, 4),
        attempt: 5,
    };
    let plan = Plan {
        invocation: 1,
        point: Point::InstallBeforeClaim,
        action: Action::Exit,
        occurrence: 1,
    };
    let (parent, child) = UnixStream::pair().unwrap();
    plan.send(&parent).unwrap();
    assert!(Armed::receive(child, |role| role == Role::Dev).is_err());

    let (parent, child) = UnixStream::pair().unwrap();
    plan.send(&parent).unwrap();
    let armed = Armed::receive(child, |role| role == Role::Installer).unwrap();
    let (relay, subject) = armed.install_pair(scope).unwrap();
    assert!(
        Installer::receive(
            subject,
            InstallScope {
                attempt: 6,
                ..scope
            }
        )
        .is_err()
    );
    drop(relay);
    let (relay, subject) = UnixStream::pair().unwrap();
    drop(relay);
    assert!(Installer::receive(subject, scope).is_err());
}
