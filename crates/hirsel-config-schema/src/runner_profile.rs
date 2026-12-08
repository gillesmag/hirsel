//! The finite envelope shared by the Runner installer and supervisor.
use crate::{Config, Limits, PathPart, read_bounded};
use std::io;
use std::path::Path;
use std::time::{Duration, Instant};

pub use crate::runner_profile_v1::RunnerProfileV1;

const EMPTY: &[u8] = b"runner_profile_v1.RunnerProfileV1()";

pub fn load(path: Option<&Path>) -> io::Result<RunnerProfileV1> {
    match path {
        Some(path) => parse(&read_bounded(std::fs::File::open(path)?)?, Some(path)),
        None => parse(EMPTY, None),
    }
}

fn parse(bytes: &[u8], path: Option<&Path>) -> io::Result<RunnerProfileV1> {
    let document = hirsel_data::decode(bytes, &[RunnerProfileV1::schema()], Limits::default())
        .map_err(|error| io::Error::other(error.render(path, bytes)))?;
    for field in document.value.as_object().unwrap().keys() {
        let literal = document.literal(&[PathPart::Field(field.clone())]);
        if literal.is_some_and(|s| {
            !s.bytes().all(|b| b.is_ascii_digit()) || s.parse::<u64>().map_or(true, |n| n == 0)
        }) {
            return Err(io::Error::other(format!(
                "{field} requires a positive decimal u64"
            )));
        }
    }
    let profile = RunnerProfileV1::from_value(&document.value).unwrap();
    if profile.execution_ms > profile.custody_ms {
        return Err(io::Error::other("execution_ms must not exceed custody_ms"));
    }
    for (field, ms) in [
        ("execution_ms", profile.execution_ms),
        ("custody_ms", profile.custody_ms),
        ("stop_ms", profile.stop_ms),
    ] {
        if ms.checked_mul(1000).is_none_or(|us| us == u64::MAX)
            || Instant::now()
                .checked_add(Duration::from_millis(ms))
                .is_none()
        {
            return Err(io::Error::other(format!(
                "{field} exceeds the finite timer range"
            )));
        }
    }
    if profile
        .cpu_percent
        .checked_mul(10_000)
        .is_none_or(|us| us == u64::MAX)
    {
        return Err(io::Error::other(
            "cpu_percent exceeds the finite systemd quota range",
        ));
    }
    for (field, value) in [
        ("memory_bytes", profile.memory_bytes),
        ("scratch_bytes", profile.scratch_bytes),
        ("scratch_inodes", profile.scratch_inodes),
        ("tasks", profile.tasks),
        ("nofile", profile.nofile),
        ("file_bytes", profile.file_bytes),
    ] {
        if value > i64::MAX as u64 {
            return Err(io::Error::other(format!(
                "{field} exceeds the finite kernel limit range"
            )));
        }
    }
    if profile.scratch_inodes < 2 {
        return Err(io::Error::other(
            "scratch_inodes must accommodate the mount root and attempt directory",
        ));
    }
    Ok(profile)
}

pub fn canonical(profile: &RunnerProfileV1) -> String {
    let RunnerProfileV1 {
        memory_bytes,
        cpu_percent,
        scratch_bytes,
        scratch_inodes,
        tasks,
        nofile,
        file_bytes,
        execution_ms,
        custody_ms,
        stop_ms,
    } = profile;
    format!(
        "runner_profile_v1.RunnerProfileV1(\n    memory_bytes: {memory_bytes},\n    cpu_percent: {cpu_percent},\n    scratch_bytes: {scratch_bytes},\n    scratch_inodes: {scratch_inodes},\n    tasks: {tasks},\n    nofile: {nofile},\n    file_bytes: {file_bytes},\n    execution_ms: {execution_ms},\n    custody_ms: {custody_ms},\n    stop_ms: {stop_ms},\n)\n"
    )
}

#[cfg(test)]
#[test]
fn runner_profile_rejects_non_decimal_and_unrepresentable_limits() {
    let defaults = load(None).unwrap();
    assert_eq!(defaults.memory_bytes, 2147483648);
    assert_eq!(defaults.cpu_percent, 200);
    let source = |fields: &str| format!("runner_profile_v1.RunnerProfileV1({fields})");
    let smaller = parse(
        source("execution_ms: 20, custody_ms: 30, cpu_percent: 350").as_bytes(),
        None,
    )
    .unwrap();
    assert_eq!(
        (
            smaller.execution_ms,
            smaller.custody_ms,
            smaller.cpu_percent
        ),
        (20, 30, 350)
    );
    for fields in [
        "cpu_percent: 0",
        "cpu_percent: 0x20",
        "cpu_percent: 1_00",
        "cpu_percent: 20u64",
        "cpu_percent: -1",
        "cpu_percent: 10, cpu_percent: 20",
        "cpu_percent: infinity",
        "scratch_inodes: 1",
        "cpu_quota: 1",
        "file_bytes: 18446744073709551615",
        "execution_ms: 31, custody_ms: 30",
        "stop_ms: 18446744073709552",
    ] {
        assert!(parse(source(fields).as_bytes(), None).is_err(), "{fields}");
    }
}
