use super::RtOp;

impl RtOp {
    /// Whether a call of this row can fail, and so returns the failure status
    /// (crate docs, "Native ABI").
    pub fn fails(self) -> bool {
        self.binding_operation().is_some()
            || matches!(
                self,
                RtOp::Join { .. }
                    | RtOp::Spawn { .. }
                    | RtOp::CheckCancel
                    | RtOp::InstalledBindings { .. }
                    | RtOp::AdoptBindings { .. }
                    | RtOp::WriterLast { .. }
                    | RtOp::WriterCompleted { .. }
                    | RtOp::WriterPush { .. }
                    | RtOp::WriterCloseSequence { .. }
                    | RtOp::WriterPlain { .. }
                    | RtOp::BuildStream { .. }
                    | RtOp::WriterAppend { .. }
                    | RtOp::WriterEmitLeaf(_)
                    | RtOp::WriterCloseText
                    | RtOp::WriterScalar
                    | RtOp::LocatorElement { .. }
                    | RtOp::LocatorField { .. }
                    | RtOp::SequenceOffsets { .. }
                    | RtOp::CloneLocator { .. }
                    | RtOp::TextCopyIn { .. }
                    | RtOp::SealBuilder { .. }
                    | RtOp::FreezeSpan { .. }
                    | RtOp::LocatorStep { .. }
                    | RtOp::SeqIndexElement { .. }
                    | RtOp::WriterEmitPlain { .. }
                    | RtOp::WriterCase { .. }
                    | RtOp::WriterField { .. }
                    | RtOp::WriterFieldScalar { .. }
                    | RtOp::WriterFieldValue { .. }
                    | RtOp::WriterFinishRecord { .. }
                    | RtOp::DataDecode { .. }
                    | RtOp::Argon2id
                    | RtOp::WorkSteps
                    | RtOp::ChannelNew { .. }
                    | RtOp::Send { .. }
                    | RtOp::Receive { .. }
                    | RtOp::ReceiveRec { .. }
                    | RtOp::ReceiveUntil { .. }
                    | RtOp::ConnNew { .. }
                    | RtOp::ConnSend { .. }
                    | RtOp::ConnTrySend { .. }
                    | RtOp::ConnReceive { .. }
                    | RtOp::ConnReceiveUntil { .. }
                    | RtOp::SpawnUnit { .. }
                    | RtOp::SpawnUnitOn { .. }
                    | RtOp::FailCauses
                    | RtOp::GuestExit
                    | RtOp::GuestTrap
                    | RtOp::IsolateCatch
                    | RtOp::Flow(_)
            )
            || matches!(self, RtOp::Host(_) | RtOp::Returnable(_))
    }
}
