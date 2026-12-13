use std::collections::BTreeMap;

use super::{CausalEdge, FramePos, RegisterWitness};
use crate::{Arrival, Frame, PostedRead, StreamState, op};

pub trait RegisterVerifier {
    fn observe_frame(&mut self, stream: u32, frame_pos: u64, frame: &Frame);

    fn collect_edges(
        &mut self,
        stream_names: &BTreeMap<u32, String>,
        stream_states: &BTreeMap<u32, StreamState>,
    ) -> (Vec<CausalEdge>, Vec<RegisterWitness>);

    fn check_linearizability(
        &self,
        stream_names: &BTreeMap<u32, String>,
        happens_before: &dyn Fn(FramePos, FramePos) -> bool,
    ) -> Vec<RegisterWitness>;
}

#[derive(Default)]
pub struct PostedRegisterVerifier {
    publishes: BTreeMap<(u32, u64, u64), (u32, u64, [u8; 32])>,
    publishes_by_reg: BTreeMap<(u32, u64), Vec<(u32, u64, u64)>>,
    reads: Vec<(u32, u64, PostedRead)>,
    early_duplicates: Vec<(u32, u64, u64, u32, u64, u32, u64)>,
}

impl RegisterVerifier for PostedRegisterVerifier {
    fn observe_frame(&mut self, stream: u32, frame_pos: u64, frame: &Frame) {
        match frame {
            Frame::Op {
                op: op::POST_PUBLISH,
                out,
                ..
            } => {
                if let Some(meta) = out.post_publish {
                    let key = (meta.home_stream, meta.home_reg_ord, out.value);
                    if let Some(&(first_stream, first_frame, _)) = self.publishes.get(&key) {
                        self.early_duplicates.push((
                            meta.home_stream,
                            meta.home_reg_ord,
                            out.value,
                            first_stream,
                            first_frame,
                            stream,
                            frame_pos,
                        ));
                    } else {
                        self.publishes
                            .insert(key, (stream, frame_pos, meta.blob_digest));
                    }
                    self.publishes_by_reg
                        .entry((meta.home_stream, meta.home_reg_ord))
                        .or_default()
                        .push((stream, frame_pos, out.value));
                }
            }
            Frame::Take { body, .. } => {
                if let Arrival::PostedRead(pr) = body.arrival() {
                    self.reads.push((stream, frame_pos, pr));
                }
            }
            _ => {}
        }
    }

    fn collect_edges(
        &mut self,
        stream_names: &BTreeMap<u32, String>,
        stream_states: &BTreeMap<u32, StreamState>,
    ) -> (Vec<CausalEdge>, Vec<RegisterWitness>) {
        let name_of = |s: u32| {
            stream_names
                .get(&s)
                .cloned()
                .unwrap_or_else(|| format!("stream.{s}"))
        };
        let has_external_peer = stream_states
            .values()
            .any(|st| matches!(st, StreamState::Opaque { .. } | StreamState::Pruned { .. }));
        let mut edges = Vec::new();
        let mut witnesses = Vec::new();

        for &(hs, hr, ver, s1, f1, s2, f2) in &self.early_duplicates {
            witnesses.push(RegisterWitness::DuplicatePublishVersion {
                home_stream: hs,
                home_reg_ord: hr,
                version: ver,
                first_unit: name_of(s1),
                first_frame: f1,
                second_unit: name_of(s2),
                second_frame: f2,
            });
        }

        let mut last_ver: BTreeMap<(u32, u64, u32, u64), u64> = BTreeMap::new();
        let mut v1_digests: BTreeMap<(u32, u64), [u8; 32]> = BTreeMap::new();

        for (reader_stream, frame_pos, pr) in &self.reads {
            let reader_unit = name_of(*reader_stream);
            if pr.repeat_count == 0 {
                witnesses.push(RegisterWitness::InvalidRepeatCount {
                    reader_unit: reader_unit.clone(),
                    reader_stream: *reader_stream,
                    frame: *frame_pos,
                    repeat_count: pr.repeat_count,
                });
            }
            let mono_key = (
                *reader_stream,
                pr.reader_ordinal,
                pr.home_stream,
                pr.home_reg_ord,
            );
            if let Some(&prev) = last_ver.get(&mono_key)
                && pr.version < prev
            {
                witnesses.push(RegisterWitness::NonMonotonicRead {
                    reader_unit: reader_unit.clone(),
                    reader_stream: *reader_stream,
                    frame: *frame_pos,
                    reader_ordinal: pr.reader_ordinal,
                    home_stream: pr.home_stream,
                    home_reg_ord: pr.home_reg_ord,
                    prev_version: prev,
                    observed_version: pr.version,
                });
            }
            last_ver.insert(mono_key, pr.version);

            if pr.version == 1 {
                if let Some(d) = pr.blob_digest {
                    let reg = (pr.home_stream, pr.home_reg_ord);
                    if let Some(&prev_d) = v1_digests.get(&reg) {
                        if prev_d != d {
                            witnesses.push(RegisterWitness::UnmatchedRead {
                                reader_unit,
                                reader_stream: *reader_stream,
                                frame: *frame_pos,
                                home_stream: pr.home_stream,
                                home_reg_ord: pr.home_reg_ord,
                                version: pr.version,
                                digest: pr.blob_digest,
                            });
                        }
                    } else {
                        v1_digests.insert(reg, d);
                    }
                }
            } else if let Some(&(pub_stream, pub_frame, pub_digest)) =
                self.publishes
                    .get(&(pr.home_stream, pr.home_reg_ord, pr.version))
            {
                if pr.blob_digest.is_some_and(|d| d != pub_digest) {
                    witnesses.push(RegisterWitness::UnmatchedRead {
                        reader_unit,
                        reader_stream: *reader_stream,
                        frame: *frame_pos,
                        home_stream: pr.home_stream,
                        home_reg_ord: pr.home_reg_ord,
                        version: pr.version,
                        digest: pr.blob_digest,
                    });
                } else {
                    edges.push(CausalEdge {
                        from: FramePos {
                            stream: pub_stream,
                            frame: pub_frame,
                        },
                        to: FramePos {
                            stream: *reader_stream,
                            frame: *frame_pos,
                        },
                        kind: "posted_read",
                    });
                }
            } else if !has_external_peer {
                witnesses.push(RegisterWitness::UnmatchedRead {
                    reader_unit,
                    reader_stream: *reader_stream,
                    frame: *frame_pos,
                    home_stream: pr.home_stream,
                    home_reg_ord: pr.home_reg_ord,
                    version: pr.version,
                    digest: pr.blob_digest,
                });
            }
        }

        (edges, witnesses)
    }

    fn check_linearizability(
        &self,
        stream_names: &BTreeMap<u32, String>,
        happens_before: &dyn Fn(FramePos, FramePos) -> bool,
    ) -> Vec<RegisterWitness> {
        let name_of = |s: u32| {
            stream_names
                .get(&s)
                .cloned()
                .unwrap_or_else(|| format!("stream.{s}"))
        };
        let mut witnesses = Vec::new();
        for (reader_stream, read_frame, pr) in &self.reads {
            let Some(pubs) = self
                .publishes_by_reg
                .get(&(pr.home_stream, pr.home_reg_ord))
            else {
                continue;
            };
            let read_pos = FramePos {
                stream: *reader_stream,
                frame: *read_frame,
            };
            for &(pub_stream, pub_frame, pub_ver) in pubs {
                if pub_ver <= pr.version {
                    continue;
                }
                let pub_pos = FramePos {
                    stream: pub_stream,
                    frame: pub_frame,
                };
                if happens_before(pub_pos, read_pos) {
                    witnesses.push(RegisterWitness::StaleReadAfterPublish {
                        publish_unit: name_of(pub_stream),
                        publish_frame: pub_frame,
                        publish_version: pub_ver,
                        reader_unit: name_of(*reader_stream),
                        read_frame: *read_frame,
                        read_version: pr.version,
                        home_stream: pr.home_stream,
                        home_reg_ord: pr.home_reg_ord,
                    });
                }
            }
        }
        witnesses
    }
}
