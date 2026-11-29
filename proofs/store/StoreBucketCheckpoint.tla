----------------------- MODULE StoreBucketCheckpoint -----------------------
CONSTANT Mutant
VARIABLES authority, seen

Id(pos, epoch, digest) == [pos |-> pos, epoch |-> epoch, digest |-> digest]
\* Also used by the composed StoreRetention cut. The caller supplies the
\* MARK selected for this candidate, including any bound archive receipts.
Head(c, earlier) == [tip |-> c, mark |-> earlier]
Retained(h) == {h.tip} \cup h.mark
CAS(expected, c, earlier) ==
    /\ expected = authority
    /\ authority' = Head(c, earlier)
Observe == seen' = authority
Live(h, c) == c \in Retained(h)
ColdResult(live, hit) ==
    IF live \/ (Mutant = "warm_after_expiry" /\ hit) THEN "Value" ELSE "Reclaimed"

=============================================================================
