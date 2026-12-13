use super::*;

fn path(r: &mut Reader<'_>) -> io::Result<PathBuf> {
    Ok(PathBuf::from(r.string()?))
}

fn hash(r: &mut Reader<'_>) -> io::Result<[u8; 32]> {
    r.bytes()?
        .try_into()
        .map_err(|_| malformed("pack host digest"))
}

fn text(path: &std::path::Path) -> &[u8] {
    path.as_os_str().as_encoded_bytes()
}

impl Wire for Order {
    fn put(&self, w: &mut Writer) {
        match self {
            Self::Start(start) => {
                w.u32(1);
                start.launch.put(w);
                w.bytes(text(&start.code));
                w.bytes(&start.root.hash.0);
                w.u64(start.root.len);
                w.u64(start.decoded_bytes);
                w.bytes(text(&start.module));
                w.bytes(&start.digest);
                w.u64(start.n_place);
                w.bytes(text(&start.scratch));
                w.bool(start.places);
                w.bool(start.journal);
                w.bool(start.assets);
                w.bool(start.store);
                w.bool(start.entry_rights);
                w.option(&start.resolver, |w, instance| w.bytes(instance));
            }
            Self::Stop(child) => {
                w.u32(2);
                child.put(w);
            }
            Self::Kill(child) => {
                w.u32(3);
                child.put(w);
            }
            Self::Stage(stage) => {
                w.u32(4);
                stage.child.put(w);
                w.bytes(text(&stage.code));
                w.bytes(&stage.root.hash.0);
                w.u64(stage.root.len);
                w.u64(stage.decoded_bytes);
                w.bytes(text(&stage.module));
                w.bytes(&stage.digest);
                w.u64(stage.n_place);
                w.0.extend_from_slice(&stage.generation);
            }
            Self::Publish(child) => {
                w.u32(5);
                child.put(w);
            }
            Self::Abandon(child) => {
                w.u32(6);
                child.put(w);
            }
            Self::Tail(req_id, child, cursor, max_bytes) => {
                w.u32(7);
                w.u64(*req_id);
                child.put(w);
                w.bytes(cursor);
                w.u64(*max_bytes);
            }
        }
    }
    fn get(r: &mut Reader<'_>) -> io::Result<Self> {
        Ok(match r.u32()? {
            1 => Self::Start(Box::new(Start {
                launch: Launch::get(r)?,
                code: path(r)?,
                root: hirsel_core_ir::release_recipe::ObjectRef {
                    hash: ContentHash(hash(r)?),
                    len: r.u64()?,
                },
                decoded_bytes: r.u64()?,
                module: path(r)?,
                digest: hash(r)?,
                n_place: r.u64()?,
                scratch: path(r)?,
                places: r.bool()?,
                journal: r.bool()?,
                assets: r.bool()?,
                store: r.bool()?,
                entry_rights: r.bool()?,
                resolver: r.option(|r| {
                    r.bytes()?
                        .try_into()
                        .map_err(|_| malformed("resolver instance"))
                })?,
            })),
            2 => Self::Stop(Child::get(r)?),
            3 => Self::Kill(Child::get(r)?),
            4 => Self::Stage(Box::new(Stage {
                child: Child::get(r)?,
                code: path(r)?,
                root: hirsel_core_ir::release_recipe::ObjectRef {
                    hash: ContentHash(hash(r)?),
                    len: r.u64()?,
                },
                decoded_bytes: r.u64()?,
                module: path(r)?,
                digest: hash(r)?,
                n_place: r.u64()?,
                generation: r.fixed()?,
            })),
            5 => Self::Publish(Child::get(r)?),
            6 => Self::Abandon(Child::get(r)?),
            7 => Self::Tail(r.u64()?, Child::get(r)?, r.bytes()?, r.u64()?),
            _ => return Err(malformed("pack host order")),
        })
    }
}

impl Wire for Notice {
    fn put(&self, w: &mut Writer) {
        match self {
            Self::Started(child) => {
                w.u32(1);
                child.put(w);
            }
            Self::Refused(child, why) => {
                w.u32(2);
                child.put(w);
                w.bytes(why.as_bytes());
            }
            Self::Ended(child, status) => {
                w.u32(3);
                child.put(w);
                let (tag, value) = match *status {
                    Status::Code(code) => (0, code),
                    Status::Signal(signal) => (1, signal),
                    Status::Unconfirmed => unreachable!("a packed Place has no exec pipe"),
                };
                w.u32(tag);
                w.i32(value);
            }
            Self::Staged(child) => {
                w.u32(4);
                child.put(w);
            }
            Self::Published(child) => {
                w.u32(5);
                child.put(w);
            }
            Self::Drain(child) => {
                w.u32(7);
                child.put(w);
            }
            Self::Tailed(req_id, outcome) => {
                w.u32(8);
                w.u64(*req_id);
                outcome.put(w);
            }
            Self::Unstaged(child, why) => {
                w.u32(6);
                child.put(w);
                match why {
                    Unstaged::Grants => w.u32(0),
                    Unstaged::Failed(why) => {
                        w.u32(1);
                        w.bytes(why.as_bytes());
                    }
                    Unstaged::Draining(handle) => {
                        w.u32(2);
                        w.u64(*handle);
                    }
                }
            }
        }
    }
    fn get(r: &mut Reader<'_>) -> io::Result<Self> {
        Ok(match r.u32()? {
            1 => Self::Started(Child::get(r)?),
            2 => Self::Refused(Child::get(r)?, r.string()?),
            3 => {
                let child = Child::get(r)?;
                let status = match (r.u32()?, r.i32()?) {
                    (0, code) => Status::Code(code),
                    (1, signal) => Status::Signal(signal),
                    _ => return Err(malformed("pack host status")),
                };
                Self::Ended(child, status)
            }
            4 => Self::Staged(Child::get(r)?),
            5 => Self::Published(Child::get(r)?),
            6 => {
                let child = Child::get(r)?;
                let why = match r.u32()? {
                    0 => Unstaged::Grants,
                    1 => Unstaged::Failed(r.string()?),
                    2 => Unstaged::Draining(r.u64()?),
                    _ => return Err(malformed("pack host unstaged reason")),
                };
                Self::Unstaged(child, why)
            }
            7 => Self::Drain(Child::get(r)?),
            8 => Self::Tailed(r.u64()?, crate::launcher::session::TailOutcome::get(r)?),
            _ => return Err(malformed("pack host notice")),
        })
    }
}

impl super::Host<'_> {
    pub(super) fn tail_place(
        &self,
        child: &Child,
        cursor: &[u8],
        max_bytes: usize,
    ) -> crate::launcher::session::TailOutcome {
        let Some(held) = self.places.get(child) else {
            return crate::launcher::session::TailOutcome::Stopped;
        };
        match hirsel_rt_kernel::telemetry::peek_execution(
            held.execution,
            held.tail_source,
            cursor,
            max_bytes,
        ) {
            Some(slice) => crate::launcher::session::TailOutcome::Records {
                cursor: slice.cursor,
                gap: slice.gap,
                records: slice.records,
            },
            None => crate::launcher::session::TailOutcome::Unavailable,
        }
    }
}
