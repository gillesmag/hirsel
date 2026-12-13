use super::{
    Arrival, Corrupt, Cursor, EndKind, PostedRead, PostedReadKind, Sent, Settlement, Survivor,
    Taken, credit, outcome, put_varint, read_value,
};

fn read_arrival<'a>(c: &mut Cursor<'a>) -> Result<Arrival<'a>, Corrupt> {
    Ok(match c.u8()? {
        0 => Arrival::Item(c.varint()?, c.u32()?, c.varint()?, read_value(c)?),
        1 => Arrival::Close(c.varint()?),
        2 => Arrival::SealAnswer(c.varint()?),
        3 => Arrival::Settlement(
            c.varint()?,
            match c.u8()? {
                0 => Settlement::Accepted(c.varint()?),
                1 => Settlement::Closed(read_value(c)?),
                2 => Settlement::Withdrawn,
                _ => return Err(Corrupt),
            },
        ),
        4 => {
            let ordinal = c.varint()?;
            let kind = EndKind::read(c.u8()?)?;
            let outcome = outcome(c, kind, read_value)?;
            let residual = c.varint()?;
            let run_grants = c.varint()?;
            let survivors = (0..c.varint()?)
                .map(|_| Survivor::read(c))
                .collect::<Result<_, Corrupt>>()?;
            Arrival::HelperEnd(ordinal, outcome, residual, run_grants, survivors)
        }
        5 => Arrival::SharedReady(c.varint()?),
        6 => Arrival::LastRelease(c.u32()?, c.varint()?, c.u64()?, c.u64()?),
        7 => Arrival::SharedRelease(c.u32()?, c.varint()?),
        8 => Arrival::Cancel,
        9 => Arrival::Refund(credit(c)?),
        10 => Arrival::SharedTaken(
            c.varint()?,
            c.varint()?,
            match c.u8()? {
                0 => match c.bytes()? {
                    [] => return Err(Corrupt),
                    bytes => Taken::Bytes(bytes),
                },
                1 => Taken::Ended,
                2 => Taken::Failed(c.u32()?),
                _ => return Err(Corrupt),
            },
        ),
        11 => Arrival::SharedSent(
            c.varint()?,
            c.varint()?,
            match c.u8()? {
                0 => Sent::Committed(c.varint()?),
                1 => Sent::Failed(c.u32()?),
                2 => Sent::Woke(c.varint()?),
                _ => return Err(Corrupt),
            },
        ),
        12 => {
            let reader_ordinal = c.varint()?;
            let home_stream = c.u32()?;
            let home_reg_ord = c.varint()?;
            let kind = PostedReadKind::read(c.u8()?)?;
            let version = c.varint()?;
            if reader_ordinal == 0 || home_reg_ord == 0 || version == 0 {
                return Err(Corrupt);
            }
            let blob_digest = if kind == PostedReadKind::ReadIfNewerNone {
                None
            } else {
                Some(c.fixed()?)
            };
            let repeat_count = c.varint()?;
            if repeat_count == 0 {
                return Err(Corrupt);
            }
            let nested_ordinals = if kind == PostedReadKind::ReadIfNewerNone {
                Vec::new()
            } else {
                let count = usize::try_from(c.varint()?).map_err(|_| Corrupt)?;
                let mut ords = Vec::with_capacity(count.min(1024));
                for _ in 0..count {
                    ords.push(c.varint()?);
                }
                ords
            };
            Arrival::PostedRead(PostedRead {
                reader_ordinal,
                home_stream,
                home_reg_ord,
                kind,
                version,
                blob_digest,
                repeat_count,
                nested_ordinals,
            })
        }
        13 => {
            let home_stream = c.u32()?;
            let home_reg_ord = c.varint()?;
            if home_reg_ord == 0 {
                return Err(Corrupt);
            }
            Arrival::PostedRelease(home_stream, home_reg_ord)
        }
        _ => return Err(Corrupt),
    })
}

pub(super) fn decode<'a, T>(
    bytes: &'a [u8],
    read: impl FnOnce(&mut Cursor<'a>) -> Result<T, Corrupt>,
) -> Result<T, Corrupt> {
    let mut c = Cursor::new(bytes);
    let value = read(&mut c)?;
    if !c.done() {
        return Err(Corrupt);
    }
    Ok(value)
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TakeBody(Vec<u8>);

impl TakeBody {
    pub fn encode(arrival: &Arrival<'_>) -> Self {
        let mut out = Vec::new();
        match arrival {
            Arrival::Item(ordinal, sender_stream, send_seq, value) => {
                out.push(0);
                put_varint(&mut out, *ordinal);
                out.extend_from_slice(&sender_stream.to_le_bytes());
                put_varint(&mut out, *send_seq);
                out.extend_from_slice(value.bytes());
            }
            Arrival::Close(ordinal) | Arrival::SealAnswer(ordinal) => {
                out.push(if matches!(arrival, Arrival::Close(_)) {
                    1
                } else {
                    2
                });
                put_varint(&mut out, *ordinal);
            }
            Arrival::Settlement(position, settlement) => {
                out.push(3);
                put_varint(&mut out, *position);
                match settlement {
                    Settlement::Accepted(send_seq) => {
                        out.push(0);
                        put_varint(&mut out, *send_seq);
                    }
                    Settlement::Closed(value) => {
                        out.push(1);
                        out.extend_from_slice(value.bytes());
                    }
                    Settlement::Withdrawn => out.push(2),
                }
            }
            Arrival::HelperEnd(ordinal, outcome, residual, run_grants, survivors) => {
                out.push(4);
                put_varint(&mut out, *ordinal);
                out.push(outcome.kind().tag());
                outcome.put(&mut out, |v| v.bytes());
                put_varint(&mut out, *residual);
                put_varint(&mut out, *run_grants);
                let mut survivors = survivors.clone();
                survivors.sort_unstable();
                put_varint(&mut out, survivors.len() as u64);
                for survivor in &survivors {
                    survivor.put(&mut out);
                }
            }
            Arrival::LastRelease(stream, ordinal, header, unused) => {
                out.push(6);
                out.extend_from_slice(&stream.to_le_bytes());
                put_varint(&mut out, *ordinal);
                out.extend_from_slice(&header.to_le_bytes());
                out.extend_from_slice(&unused.to_le_bytes());
            }
            Arrival::SharedRelease(stream, ordinal) => {
                out.push(7);
                out.extend_from_slice(&stream.to_le_bytes());
                put_varint(&mut out, *ordinal);
            }
            Arrival::SharedReady(set) => {
                out.push(5);
                put_varint(&mut out, *set);
            }
            Arrival::SharedTaken(set, key, taken) => {
                out.push(10);
                put_varint(&mut out, *set);
                put_varint(&mut out, *key);
                match taken {
                    Taken::Bytes(bytes) => {
                        out.push(0);
                        put_varint(&mut out, bytes.len() as u64);
                        out.extend_from_slice(bytes);
                    }
                    Taken::Ended => out.push(1),
                    Taken::Failed(errno) => {
                        out.push(2);
                        out.extend_from_slice(&errno.to_le_bytes());
                    }
                }
            }
            Arrival::SharedSent(set, key, sent) => {
                out.push(11);
                put_varint(&mut out, *set);
                put_varint(&mut out, *key);
                match sent {
                    Sent::Committed(n) => {
                        out.push(0);
                        put_varint(&mut out, *n);
                    }
                    Sent::Failed(errno) => {
                        out.push(1);
                        out.extend_from_slice(&errno.to_le_bytes());
                    }
                    Sent::Woke(n) => {
                        out.push(2);
                        put_varint(&mut out, *n);
                    }
                }
            }
            Arrival::Cancel => out.push(8),
            Arrival::Refund(credit) => {
                out.push(9);
                out.push(u8::from(credit.counted));
                put_varint(&mut out, credit.limit);
                out.extend_from_slice(&credit.amount.to_le_bytes());
            }
            Arrival::PostedRead(pr) => {
                out.push(12);
                put_varint(&mut out, pr.reader_ordinal);
                out.extend_from_slice(&pr.home_stream.to_le_bytes());
                put_varint(&mut out, pr.home_reg_ord);
                out.push(pr.kind.tag());
                put_varint(&mut out, pr.version);
                if pr.kind != PostedReadKind::ReadIfNewerNone {
                    out.extend_from_slice(&pr.blob_digest.unwrap_or([0; 32]));
                }
                put_varint(&mut out, pr.repeat_count);
                if pr.kind != PostedReadKind::ReadIfNewerNone {
                    put_varint(&mut out, pr.nested_ordinals.len() as u64);
                    for &ord in &pr.nested_ordinals {
                        put_varint(&mut out, ord);
                    }
                }
            }
            Arrival::PostedRelease(stream, ordinal) => {
                out.push(13);
                out.extend_from_slice(&stream.to_le_bytes());
                put_varint(&mut out, *ordinal);
            }
        }
        Self(out)
    }

    pub fn arrival(&self) -> Arrival<'_> {
        decode(&self.0, read_arrival).ok().expect("a checked TAKE")
    }

    pub fn decode(bytes: Vec<u8>) -> Result<Self, Corrupt> {
        decode(&bytes, read_arrival)?;
        Ok(Self(bytes))
    }

    pub(crate) fn settlement(&self) -> Option<u64> {
        let mut c = Cursor::new(&self.0);
        (c.u8().ok()? == 3).then(|| c.varint().expect("a checked settlement"))
    }

    pub fn bytes(&self) -> &[u8] {
        &self.0
    }
}
