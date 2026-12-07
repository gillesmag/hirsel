//! The bucket and role rights of a locally founded Fleet. Only the launcher and
//! infrastructure helpers get credentials; the Places get journal slot descriptors.
use std::{io, path::Path};

use hirsel_core_net::host_envelope::PrivateBytes;
use hirsel_core_net::secret_rights::{self, ENTRY_CRED, SecretRight};
use hirsel_launch::resolver::Ceiling;

use crate::fleet_dev::{
    self, LocalBucketProcess, LocalFleetProfile, RoleCredential, find_local_bucket_binary,
};
use crate::launch_settings::Assignments;

use super::ready::{READ, Readiness, ReadyEvent, Watch};
use super::{seat, session::Seat};

type Error = Box<dyn std::error::Error>;

pub(super) struct Bucket {
    watch: Watch,
    _process: LocalBucketProcess,
    root: Seat,
    control: PrivateBytes,
}

impl Bucket {
    pub(super) fn start(
        poll: &Readiness,
        state: &Path,
        profile: &LocalFleetProfile,
    ) -> Result<(Self, seat::Credentials), Error> {
        if state.join("store").try_exists()? {
            return Err("the existing controller Store cannot be opened on local_bucket".into());
        }
        let (process, credentials) =
            LocalBucketProcess::start(state, profile, &find_local_bucket_binary()?)?;
        let root = Seat {
            endpoint: process.endpoint.clone(),
            region: profile.aws_region.clone(),
            bucket: profile.bucket_name.clone(),
            prefix: String::new(),
        };
        let worker = seat::Credentials::Local {
            root: root.clone(),
            material: material(&credentials.worker)?,
        };
        let control = material(&credentials.control)?;
        // No control commands are sent after READY. Activity on stdout means the
        // control pipe was closed or the helper violated its startup protocol.
        let watch = poll.watch(process.stdout_fd(), READ)?;
        Ok((
            Self {
                watch,
                _process: process,
                root,
                control,
            },
            worker,
        ))
    }

    pub(super) fn control_rights(&self, resolver: &mut Ceiling) -> io::Result<Vec<SecretRight>> {
        let root = &self.root;
        let mut rights = seat::seat_records(
            [&root.endpoint, &root.region, &root.bucket, &root.prefix],
            "local_bucket_control",
            self.control.clone(),
            resolver,
        )?;
        rights.push(SecretRight {
            label: secret_rights::label(ENTRY_CRED, 0),
            policy: "kdf".into(),
            material: self.control.clone(),
        });
        Ok(rights)
    }

    pub(super) fn turn(&self, events: &[ReadyEvent]) -> io::Result<()> {
        if self.watch.fired(events) {
            return Err(io::Error::other(
                "local_bucket stopped; inspect its service log",
            ));
        }
        Ok(())
    }
}

pub(crate) fn profile(settings: &mut Assignments) -> Result<LocalFleetProfile, Error> {
    fn size(settings: &mut Assignments, key: &str) -> Result<u64, Error> {
        settings.take(key).map_or(Ok(0), |value| {
            value
                .parse()
                .map_err(|_| format!("{key}: expects bytes").into())
        })
    }
    let profile = LocalFleetProfile {
        nodes: 1,
        objects_cache_bytes: size(settings, "host.objects_cache_bytes")?,
        warmup_budget_bytes: size(settings, "host.warmup_budget_bytes")?,
        recover_days: crate::operator_cli::fleet_bucket::recover_days()?,
        ..LocalFleetProfile::default()
    };
    fleet_dev::validate_profile(&profile, "http://127.0.0.1", None, None)?;
    Ok(profile)
}

fn material(role: &RoleCredential) -> Result<PrivateBytes, serde_json::Error> {
    let encoded = serde_json::to_vec(&serde_json::json!({
        "Version": 1,
        "AccessKeyId": role.access_key_id,
        "SecretAccessKey": role.secret_access_key,
        "Token": "",
        "Expiration": "never",
    }))?;
    Ok(encoded.into())
}
