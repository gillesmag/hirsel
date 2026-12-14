use super::{
    AdmissionError, AdmissionLimits, Limit, LimitContext, ObjectKey, ObjectKind, check_hash,
    decode_rows, listed_objects, open_object, read_recipe, read_verified,
};
use crate::code_store::CodeStore;
use hirsel_core_ids::ContentHash;
use hirsel_core_ir::address::Group;
use hirsel_core_ir::release_recipe::Recipe;
use std::io::{self, Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::time::Instant;

/// A connection accepted on the host's filesystem-authorized control listener.
/// The host must restrict access to the listener to principals that can attest a
/// complete release recipe, including its grant bindings and annexes.
pub struct ControlConnection {
    stream: UnixStream,
    need_sent: bool,
}

impl ControlConnection {
    pub fn local(peer: UnixStream) -> Self {
        Self {
            stream: peer,
            need_sent: false,
        }
    }

    pub fn refuse_before_need(&mut self, reason: &str, deadline: Instant) -> io::Result<()> {
        if self.need_sent {
            return Ok(());
        }
        let length = u32::try_from(reason.len()).map_err(|_| io::ErrorKind::InvalidInput)?;
        let mut exchange = Exchange::on(&mut self.stream, deadline);
        exchange.write_frame(&u64::MAX.to_le_bytes())?;
        exchange.write_frame(&length.to_le_bytes())?;
        exchange.write_frame(reason.as_bytes())
    }
    /// After a verified admission, the input must end here: one more byte is trailing
    /// input, and no end before the deadline is a missing boundary.
    pub fn finished(&mut self, deadline: Instant) -> Result<(), AdmissionError> {
        let mut exchange = Exchange::on(&mut self.stream, deadline);
        let read = exchange.read(&mut [0])?;
        exchange.check_deadline()?;
        match read {
            0 => Ok(()),
            _ => Err(AdmissionError::Malformed("trailing admission input")),
        }
    }

    /// Accept on the host's control listener. The filesystem permissions of
    /// that listener are the authority check for a raw recipe request.
    pub fn accept(control: &UnixListener) -> io::Result<Self> {
        control.accept().map(|(stream, _)| Self::local(stream))
    }

    /// Recover the stream for the host's result or deploy preview.
    pub fn into_stream(self) -> io::Result<UnixStream> {
        hirsel_host_tools::socket_option(self.stream.set_read_timeout(None))?;
        hirsel_host_tools::socket_option(self.stream.set_write_timeout(None))?;
        Ok(self.stream)
    }
}

// The request is R, recipe length, recipe bytes. Need is a count and that many
// typed keys. The sender answers with typed keys, lengths and bytes, then a
// zero tag. Counts and lengths on the socket are little-endian u64.
pub(super) struct Exchange<'a> {
    stream: &'a mut UnixStream,
    deadline: Instant,
    received: u64,
    need_sent: Option<&'a mut bool>,
}

impl<'a> Exchange<'a> {
    pub(super) fn new(connection: &'a mut ControlConnection, deadline: Instant) -> Self {
        Self {
            need_sent: Some(&mut connection.need_sent),
            ..Self::on(&mut connection.stream, deadline)
        }
    }

    fn on(stream: &'a mut UnixStream, deadline: Instant) -> Self {
        Self {
            stream,
            deadline,
            received: 0,
            need_sent: None,
        }
    }

    pub(super) fn recipe(
        &mut self,
        max_bytes: usize,
    ) -> Result<(ContentHash, Vec<u8>), AdmissionError> {
        let root = ContentHash(self.read_array()?);
        let raw_length = u64::from_le_bytes(self.read_array()?);
        let length = usize::try_from(raw_length)
            .ok()
            .filter(|&length| length <= max_bytes)
            .ok_or_else(|| {
                AdmissionError::limit_with(
                    super::Limit::RecipeBytes,
                    LimitContext {
                        recipe: Some(root),
                        object_kind: Some(ObjectKind::Recipe),
                        hash: Some(root),
                        used: Some(raw_length),
                        limit: Some(max_bytes as u64),
                    },
                )
            })?;
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(length).map_err(|_| {
            AdmissionError::limit_with(
                super::Limit::RecipeBytes,
                LimitContext {
                    recipe: Some(root),
                    object_kind: Some(ObjectKind::Recipe),
                    hash: Some(root),
                    used: Some(raw_length),
                    limit: Some(max_bytes as u64),
                },
            )
        })?;
        let mut scratch = [0; 8192];
        while bytes.len() < length {
            let chunk = (length - bytes.len()).min(scratch.len());
            let n = self.read(&mut scratch[..chunk])?;
            if n == 0 {
                return Err(AdmissionError::Disconnected);
            }
            bytes.extend_from_slice(&scratch[..n]);
        }
        self.check_deadline()?;
        Ok((root, bytes))
    }

    pub(super) fn need(
        &mut self,
        count: usize,
        keys: impl Iterator<Item = ObjectKey>,
    ) -> Result<(), AdmissionError> {
        self.write_frame(&(count as u64).to_le_bytes())?;
        if let Some(sent) = &mut self.need_sent {
            **sent = true;
        }
        for key in keys {
            self.write_frame(&key_frame(key))?;
        }
        Ok(())
    }

    pub(super) fn next_key(&mut self) -> Result<Option<ObjectKey>, AdmissionError> {
        let [tag] = self.read_array()?;
        let kind = match tag {
            0 => return Ok(None),
            1 => ObjectKind::Group,
            2 => ObjectKind::Body,
            3 => ObjectKind::Annex,
            4 => ObjectKind::ForeignArchive,
            5 => ObjectKind::Value,
            _ => return Err(AdmissionError::Malformed("object frame tag")),
        };
        Ok(Some(ObjectKey {
            kind,
            hash: ContentHash(self.read_array()?),
        }))
    }

    pub(super) fn length(&mut self) -> Result<u64, AdmissionError> {
        Ok(u64::from_le_bytes(self.read_array()?))
    }

    pub(super) fn object(
        &mut self,
        key: ObjectKey,
        len: u64,
        max_bytes: u64,
        output: &mut impl Write,
    ) -> Result<(), AdmissionError> {
        if len > max_bytes - self.received {
            return Err(AdmissionError::limit_with(
                super::Limit::ObjectBytes,
                LimitContext {
                    object_kind: Some(key.kind),
                    hash: Some(key.hash),
                    used: Some(self.received.saturating_add(len)),
                    limit: Some(max_bytes),
                    ..LimitContext::default()
                },
            ));
        }
        let hash = key.kind.hash_stream(len, |hasher| {
            let mut remaining = len;
            let mut scratch = [0; 8192];
            while remaining != 0 {
                let chunk = remaining.min(scratch.len() as u64) as usize;
                let n = self.read(&mut scratch[..chunk])?;
                if n == 0 {
                    return Err(io::ErrorKind::UnexpectedEof.into());
                }
                self.received += n as u64;
                remaining -= n as u64;
                output.write_all(&scratch[..n])?;
                hasher.write_all(&scratch[..n])?;
            }
            Ok(())
        })?;
        self.check_deadline()?;
        check_hash(hash, key.hash)
    }

    #[cfg(test)]
    pub(super) fn received_bytes(&self) -> u64 {
        self.received
    }

    fn read_array<const N: usize>(&mut self) -> Result<[u8; N], AdmissionError> {
        let mut bytes = [0; N];
        self.read_exact(&mut bytes)?;
        Ok(bytes)
    }

    fn write_frame(&mut self, mut bytes: &[u8]) -> io::Result<()> {
        while !bytes.is_empty() {
            match self.write(bytes) {
                Ok(0) => return Err(io::ErrorKind::BrokenPipe.into()),
                Ok(n) => bytes = &bytes[n..],
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error),
            }
        }
        self.remaining().map(|_| ())
    }

    fn remaining(&self) -> io::Result<std::time::Duration> {
        self.deadline
            .checked_duration_since(Instant::now())
            .filter(|remaining| !remaining.is_zero())
            .ok_or(io::ErrorKind::TimedOut.into())
    }

    pub(super) fn check_deadline(&self) -> Result<(), AdmissionError> {
        self.remaining()?;
        Ok(())
    }
}

impl Read for Exchange<'_> {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        loop {
            hirsel_host_tools::socket_option(
                self.stream.set_read_timeout(Some(self.remaining()?)),
            )?;
            match self.stream.read(bytes) {
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                result => return result,
            }
        }
    }
}

impl Write for Exchange<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        hirsel_host_tools::socket_option(self.stream.set_write_timeout(Some(self.remaining()?)))?;
        self.stream.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.stream.flush()
    }
}

/// Offer a recipe and stream only objects named by the host's one Need.
/// The caller explicitly attests the complete recipe rooted at `root`.
pub fn send_release(
    stream: &mut UnixStream,
    store: &CodeStore,
    root: ContentHash,
    limits: &AdmissionLimits,
) -> Result<(), AdmissionError> {
    send_release_until(stream, store, root, limits, super::deadline(limits)?)
}

pub fn send_release_until(
    stream: &mut UnixStream,
    store: &CodeStore,
    root: ContentHash,
    limits: &AdmissionLimits,
    deadline: Instant,
) -> Result<(), AdmissionError> {
    let budget = super::budget(limits, Some(deadline));
    let held = budget.debit();
    let bytes = read_recipe(store, root, limits.recipe_bytes, &held)?;
    let recipe = Recipe::decode(&bytes, &held)?;
    let mut exchange = Exchange::on(stream, deadline);
    exchange.write_frame(&root.0)?;
    exchange.write_frame(&(bytes.len() as u64).to_le_bytes())?;
    exchange.write_frame(&bytes)?;
    send_needed(&mut exchange, store, root, recipe, limits, &held)
}

/// Send the objects the receiver requests after it has received the recipe in Begin.
pub fn send_release_objects(
    stream: &mut UnixStream,
    store: &CodeStore,
    recipe: Recipe,
    limits: &AdmissionLimits,
) -> Result<(), AdmissionError> {
    let deadline = super::deadline(limits)?;
    let budget = super::budget(limits, Some(deadline));
    let root = Recipe::hash(&recipe.encode());
    send_needed(
        &mut Exchange::on(stream, deadline),
        store,
        root,
        recipe,
        limits,
        &budget.debit(),
    )
}

/// Offer a recipe from an archive and stream frames only for objects selected by Need.
/// The receiver still verifies the recipe, lengths, keys, and hashes.
pub fn send_fetched_release(
    stream: &mut UnixStream,
    root: ContentHash,
    bytes: &[u8],
    limits: &AdmissionLimits,
    deadline: Instant,
    mut fetch_frame: impl FnMut(ObjectKey, u64, &mut dyn Write) -> io::Result<()>,
) -> Result<(), AdmissionError> {
    let budget = super::budget(limits, Some(deadline));
    let held = budget.debit();
    let recipe = Recipe::decode(bytes, &held)?;
    let mut listing = listed_objects(root, &recipe, limits, &held)?;
    let mut exchange = Exchange::on(stream, deadline);
    exchange.write_frame(&root.0)?;
    exchange.write_frame(&(bytes.len() as u64).to_le_bytes())?;
    exchange.write_frame(bytes)?;
    read_need(&mut exchange, root, limits, &mut listing)?;
    for (key, row) in listing {
        if row.requested {
            fetch_frame(key, row.len, &mut exchange)?;
        }
    }
    exchange.write_frame(&[0])?;
    Ok(())
}

fn read_need(
    exchange: &mut Exchange<'_>,
    root: ContentHash,
    limits: &AdmissionLimits,
    listing: &mut super::Listing,
) -> Result<(), AdmissionError> {
    let count = exchange.length()?;
    if count == u64::MAX {
        let length = u32::from_le_bytes(exchange.read_array()?) as usize;
        if length > 4096 {
            return Err(AdmissionError::Malformed("admission refusal length"));
        }
        let mut reason = vec![0; length];
        exchange.read_exact(&mut reason)?;
        let reason = String::from_utf8(reason)
            .map_err(|_| AdmissionError::Malformed("admission refusal"))?;
        return Err(AdmissionError::Refused(reason));
    }
    if count > listing.len() as u64 || count > limits.outstanding as u64 {
        return Err(AdmissionError::limit_with(
            Limit::Outstanding,
            LimitContext {
                recipe: Some(root),
                used: Some(count),
                limit: Some((limits.outstanding as u64).min(listing.len() as u64)),
                ..LimitContext::default()
            },
        ));
    }
    for _ in 0..count {
        let key = exchange
            .next_key()?
            .ok_or(AdmissionError::Malformed("end inside Need"))?;
        let row = listing
            .get_mut(&key)
            .filter(|row| !row.requested)
            .ok_or(AdmissionError::Unsolicited(key))?;
        row.requested = true;
    }
    Ok(())
}

fn send_needed(
    exchange: &mut Exchange<'_>,
    store: &CodeStore,
    root: ContentHash,
    mut recipe: Recipe,
    limits: &AdmissionLimits,
    held: &hirsel_core_ir::decode::Debit<'_>,
) -> Result<(), AdmissionError> {
    let mut listing = listed_objects(root, &recipe, limits, held)?;
    read_need(exchange, root, limits, &mut listing)?;
    recipe.groups.retain(|group| {
        listing[&ObjectKey {
            kind: ObjectKind::Group,
            hash: group.hash,
        }]
            .requested
    });
    let groups = decode_rows(&recipe.groups, held, |group, budget| {
        let file = open_object(store, ObjectKind::Group, group.hash)?;
        let bytes = read_verified(file, ObjectKind::Group, group, budget)?;
        Ok(std::sync::Arc::new(Group::decode(&bytes, budget)?))
    })?;
    let order = hirsel_code_admission::send_order(&recipe, &groups, held)?;
    for (&key, row) in &listing {
        if row.requested && key.kind != ObjectKind::Group {
            send_object(exchange, store, key, row.len)?;
        }
    }
    for i in order {
        let object = recipe.groups[i];
        send_object(
            exchange,
            store,
            ObjectKey {
                kind: ObjectKind::Group,
                hash: object.hash,
            },
            object.len,
        )?;
    }
    exchange.write_frame(&[0])?;
    Ok(())
}

fn send_object(
    exchange: &mut Exchange<'_>,
    store: &CodeStore,
    key: ObjectKey,
    length: u64,
) -> Result<(), AdmissionError> {
    let file = open_object(store, key.kind, key.hash)?;
    let mut remaining = length;
    if file.len() != length {
        return Err(AdmissionError::Hash(key.hash));
    }
    let mut file = file.take(length);
    exchange.write_frame(&key_frame(key))?;
    exchange.write_frame(&length.to_le_bytes())?;
    let mut scratch = [0; 8192];
    while remaining != 0 {
        let n = file.read(&mut scratch).map_err(AdmissionError::Io)?;
        if n == 0 {
            return Err(AdmissionError::Hash(key.hash));
        }
        exchange.write_frame(&scratch[..n])?;
        remaining -= n as u64;
    }
    Ok(())
}

fn key_frame(key: ObjectKey) -> [u8; 33] {
    let mut frame = [0; 33];
    frame[0] = tag(key.kind);
    frame[1..].copy_from_slice(&key.hash.0);
    frame
}

fn tag(kind: ObjectKind) -> u8 {
    match kind {
        ObjectKind::Group => 1,
        ObjectKind::Body => 2,
        ObjectKind::Annex => 3,
        ObjectKind::ForeignArchive => 4,
        ObjectKind::Value => 5,
        ObjectKind::Recipe => unreachable!("recipes are in the request header"),
    }
}
