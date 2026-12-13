use super::{Armed, Controller, Point, Role, invalid};
use std::io::{self, Read, Write};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Identity {
    pub device: u64,
    pub inode: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Barrier {
    File(Identity),
    Directory {
        directory: Identity,
        entry: Option<Identity>,
    },
}

impl Armed {
    pub fn report_barrier(&self, barrier: Barrier) -> io::Result<()> {
        if self.plan.point != Point::PackageLock {
            return Err(invalid());
        }
        let (tag, identity, entry) = match barrier {
            Barrier::File(file) => (1, file, None),
            Barrier::Directory {
                directory,
                entry: None,
            } => (2, directory, None),
            Barrier::Directory {
                directory,
                entry: Some(entry),
            } => (3, directory, Some(entry)),
        };
        let mut bytes = [0; 34];
        bytes[..2].copy_from_slice(&[tag, Role::PackageLock as u8]);
        bytes[2..10].copy_from_slice(&identity.device.to_le_bytes());
        bytes[10..18].copy_from_slice(&identity.inode.to_le_bytes());
        let len = if let Some(entry) = entry {
            bytes[18..26].copy_from_slice(&entry.device.to_le_bytes());
            bytes[26..34].copy_from_slice(&entry.inode.to_le_bytes());
            34
        } else {
            18
        };
        (&self.socket).write_all(&bytes[..len])
    }
}

impl Controller {
    pub fn package_barriers(&self) -> io::Result<Vec<Barrier>> {
        if self.plan.point != Point::PackageLock {
            return Err(invalid());
        }
        let mut socket = &self.socket;
        let mut tag = [0];
        socket.read_exact(&mut tag)?;
        if tag != [0] {
            return Err(invalid());
        }
        let identity = || -> io::Result<Identity> {
            Ok(Identity {
                device: super::read_u64(&self.socket)?,
                inode: super::read_u64(&self.socket)?,
            })
        };
        let mut barriers = Vec::new();
        while socket.read(&mut tag)? != 0 {
            let mut role = [0];
            socket.read_exact(&mut role)?;
            if barriers.len() == 2 || role != [Role::PackageLock as u8] {
                return Err(invalid());
            }
            let descriptor = identity()?;
            barriers.push(match tag[0] {
                1 => Barrier::File(descriptor),
                2 | 3 => Barrier::Directory {
                    directory: descriptor,
                    entry: (tag == [3]).then(identity).transpose()?,
                },
                _ => return Err(invalid()),
            });
        }
        Ok(barriers)
    }
}
