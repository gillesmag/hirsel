---------------------------- MODULE RunnerCredit ----------------------------
(*
 * Bounded model of the Runner's call-credit controller (RUNNER-SPEC §3.1
 * "Call credit"): the four grant bounds, max-min fair shares by Caller and
 * connection, the place-wide FIFO of waiting heads with its one-item grant
 * above share, reclaim for the oldest head and the share restoration after
 * it, the forfeit timer, WindowRefused, the Front's admission Bound and
 * client Credit fencing, and a connection whose socket stops draining.
 *
 * An amount is a pair <<calls, bytes>>. The backing of an amount is
 * rho(n, B) = n * Sig + 2 * B: Sig stands for one call's sigma, so the
 * model keeps the shape of §3.1's formula with one reply maximum for every
 * connection. The place window is <<min(WCalls, SP), WBytes>>, the
 * Caller quota is Su calls, the pool holds Pool bytes and each session's
 * ceiling is Ceil bytes. One session is one connection.
 *
 * The session task is one atomic step per event (Settle): it applies the
 * event, refreshes the FIFO, raises grants in FIFO order and stops at the
 * first head that cannot be covered, then plans reclaim for that head and
 * publishes each connection's latest Credit. A Credit is a latest-value
 * slot: a newer one replaces an undelivered one (§3.1 "Credit on the wire":
 * at most one pending Credit with the latest totals).
 *
 * A client sends its head item as soon as its credit covers it, reports its
 * Want after every change, and forfeits unused credit above its advertised
 * share when its head does not fit. A Rogue client never forfeits. A
 * Stalled connection's rows are never written until its write deadline
 * closes it.
 *
 * Idle floor (§3.1 "Idle floor"): a connection is admitted to a floor
 * F = <<1, f>> on its first Call, up to NFloor, fewest floors per Caller
 * first and then in first-call order. Admitted floors come off the top of the
 * place window before the max-min division, and a holder's share is its
 * division share plus F. The raise keeps a holder's unused credit at F on top
 * of what it has outstanding, and reclaim never takes F. Withdraw is the
 * reclaim delay passing with no call outstanding: the floor leaves the share
 * and the client forfeits it as ordinary excess. A Giver client (the bare
 * connection, which reads only while its application waits on it) instead
 * forfeits all unused credit its head does not need. A Window that forfeits
 * part of a holder's floor releases the floor, and only the connection's next
 * Call queues it again, so a Giver never holds a floor it cannot answer for.
 *)
EXTENDS Naturals, Sequences, FiniteSets, TLC

CONSTANTS
    Caller,     \* connection -> its Caller; connections are numbered in opening order
    Queue,      \* connection -> the item sizes its application queues, in order
    Stalled,    \* connections whose socket stops draining
    Rogue,      \* connections whose client never forfeits
    Givers,     \* connections whose client forfeits all unused credit its head does not need
    WCalls, WBytes, SP, Su, Sig, Pool, Ceil, FrameItem,
    FloorBytes, \* FLOOR_ITEM_BYTES
    Mutant

Conns == DOMAIN Caller
Callers == {Caller[c] : c \in Conns}

Min(a, b) == IF a <= b THEN a ELSE b
Max(a, b) == IF a >= b THEN a ELSE b
Sat(a, b) == IF a >= b THEN a - b ELSE 0

Zero == <<0, 0>>
Add(x, y) == <<x[1] + y[1], x[2] + y[2]>>
Sub(x, y) == <<Sat(x[1], y[1]), Sat(x[2], y[2])>>
Le(x, y) == x[1] <= y[1] /\ x[2] <= y[2]
MinA(x, y) == <<Min(x[1], y[1]), Min(x[2], y[2])>>
Rho(x) == x[1] * Sig + 2 * x[2]
Item(n) == <<1, n>>

PlaceLimit == <<Min(WCalls, SP), WBytes>>
\* §3.1 "max", with no fixed charges and a frame allowance of FrameItem bytes.
MaxItem == Min(Min(FrameItem, WBytes), Sat(Min(Pool, Ceil), Sig) \div 2)
\* §3.1 "Idle floor": f, F and the cap N_floor, whose last term leaves the pool
\* able to back one largest item beside every floor.
FloorAmt == <<1, Min(FloorBytes, MaxItem)>>
NFloor == Min(Min(PlaceLimit[1] \div 2, PlaceLimit[2] \div (2 * FloorAmt[2])),
              Min(Sat(PlaceLimit[2], MaxItem) \div FloorAmt[2],
                  Sat(Pool, Rho(Item(MaxItem))) \div Rho(FloorAmt)))

RECURSIVE SumSeq(_)
SumSeq(s) == IF s = <<>> THEN 0 ELSE Head(s) + SumSeq(Tail(s))
RECURSIVE SumF(_, _)
SumF(S, f) == IF S = {} THEN Zero
              ELSE LET c == CHOOSE c \in S : TRUE IN Add(f[c], SumF(S \ {c}, f))
RECURSIVE SumN(_, _)
SumN(S, f) == IF S = {} THEN 0
              ELSE LET c == CHOOSE c \in S : TRUE IN f[c] + SumN(S \ {c}, f)
RECURSIVE SortedSeq(_)
SortedSeq(S) == IF S = {} THEN <<>>
                ELSE LET m == CHOOSE v \in S : \A w \in S : v <= w IN <<m>> \o SortedSeq(S \ {m})
Range(s) == {s[i] : i \in DOMAIN s}
Pos(s, v) == CHOOSE i \in DOMAIN s : s[i] = v
Reverse(s) == [i \in DOMAIN s |-> s[Len(s) + 1 - i]]

NoWant == [k |-> 0, b |-> 0, h |-> 0]
WantOf(s) == [k |-> Len(s), b |-> SumSeq(s), h |-> IF s = <<>> THEN 0 ELSE Head(s)]
Demand(w) == <<w.k, w.b>>
PendAmt(p) == <<Len(p), SumSeq(p)>>

\* §3.1 "Fair share": integer max-min, the common level first and the
\* leftover single units in order to demands above it (credit_shares).
SumMinL(ds, l) == SumSeq(TLCEval([i \in DOMAIN ds |-> Min(ds[i], l)]))
RECURSIVE Give(_, _, _)
Give(ds, l, rem) ==
    IF ds = <<>> THEN <<>>
    ELSE LET base == Min(Head(ds), l)
             plus == IF rem > 0 /\ base < Head(ds) THEN 1 ELSE 0
         IN <<base + plus>> \o Give(Tail(ds), l, rem - plus)
Shares(ds, total) ==
    IF SumSeq(ds) <= total THEN ds
    ELSE LET l == CHOOSE l \in 0..total :
                      SumMinL(ds, l) <= total /\ (l = total \/ SumMinL(ds, l + 1) > total)
         IN Give(ds, l, total - SumMinL(ds, l))

LiveOf(lv, u) == {d \in Conns : lv[d] /\ Caller[d] = u}
Floors(fl) == Cardinality({d \in Conns : fl[d]})
CallerFloors(fl, u) == Cardinality({d \in Conns : fl[d] /\ Caller[d] = u})
\* The window the max-min division shares out: W less every admitted floor.
Divided(fl) == Sub(PlaceLimit, <<Floors(fl) * FloorAmt[1], Floors(fl) * FloorAmt[2]>>)
ShareR(lv, w, fl, c, r) ==
    LET us == TLCEval(SortedSeq({u \in Callers : LiveOf(lv, u) # {}}))
        ud == TLCEval([i \in DOMAIN us |-> SumN(LiveOf(lv, us[i]), [d \in Conns |-> Demand(w[d])[r]])])
        cs == TLCEval(SortedSeq(LiveOf(lv, Caller[c])))
        cd == TLCEval([i \in DOMAIN cs |-> Demand(w[cs[i]])[r]])
    IN Shares(cd, Shares(ud, Divided(fl)[r])[Pos(us, Caller[c])])[Pos(cs, c)]
\* The division share alone, the ordinary raise's limit.
WShareOf(lv, w, fl, c) == IF lv[c] THEN <<ShareR(lv, w, fl, c, 1), ShareR(lv, w, fl, c, 2)>> ELSE Zero
FloorOf(fl, c) == IF fl[c] THEN FloorAmt ELSE Zero
\* The advertised share: a holder's floor sits inside it.
ShareOf(lv, w, fl, c) ==
    Add(WShareOf(lv, w, fl, c), IF Mutant = "share_floor" THEN Zero ELSE FloorOf(fl, c))

VARIABLES
    \* client
    live,       \* the connection is open
    q,          \* the client's queued items
    lastWant,   \* the Want it last reported
    S,          \* its spent pair S_c
    seen,       \* the cumulative grant of the last Credit it accepted
    adv,        \* the share that Credit advertised
    refused,    \* a WindowRefused is on its way to the client
    inb,        \* Calls and Windows in transit to the session task, in order
    \* Front
    bound,      \* the installed Bound
    \* session task
    msg,        \* the pending Credit: <<>> or <<[g, k]>>
    G, A, R,    \* §3.1 counters
    wantK,      \* the Want the session task holds
    pend,       \* arrived items whose credit has not returned, in writer order
    fifo,       \* the place-wide FIFO of heads waiting after the last step, oldest first
    ages,       \* connections by most recent FIFO entry, or opening if never queued
    keepSent,   \* the share in the last Credit published
    cut,        \* connections whose published share is a reclaim reduction
    reclaimHead,\* the head the reductions are for (0: none)
    timer,      \* the forfeit timer runs
    floor,      \* the connection holds an idle floor
    fq,         \* connections queued for a floor, in first-call order
    bypass,     \* ghost: the last step raised a younger connection past the oldest waiting head
    withdrew    \* ghost: how floors left live connections ("delay", "giveback")

VARIABLE writer
creditVars == <<live, q, lastWant, S, seen, adv, refused, inb, bound, msg, G, A, R, wantK, pend, fifo,
          ages, keepSent, cut, reclaimHead, timer, floor, fq, bypass, withdrew>>
vars == <<creditVars, writer>>
floors == <<floor, fq, withdrew>>
client == <<q, lastWant, S, seen, adv, inb>>

\* The session task's decision, over the state x after the event.

Unused(x, g, c) == Sub(g[c], x.A[c])
Owed(x, g, c) == Sub(g[c], x.R[c])
HeadNeed(x, g, c) ==
    IF x.want[c].h = 0 THEN Zero ELSE Sub(Item(x.want[c].h), Unused(x, g, c))
Needs(x, g, c) == x.live[c] /\ HeadNeed(x, g, c) # Zero
Held(x, g) == TLCEval(SumF(Conns, [c \in Conns |-> Owed(x, g, c)]))
CallerHeld(x, g, u) == SumF({d \in Conns : Caller[d] = u}, [c \in Conns |-> Owed(x, g, c)])[1]
Backed(x, g) == TLCEval(SumN(Conns, [c \in Conns |-> Rho(Owed(x, g, c))]))
Target(x, c) == MinA(Demand(x.want[c]), x.wshare[c])
\* What a holder lacks of an unused floor.
FloorGap(x, g, c) == IF Mutant = "no_refill" THEN Zero ELSE Sub(FloorOf(x.fl, c), Unused(x, g, c))
\* Unused credit reclaim may take: never a holder's floor.
Spare(x, g, c) == IF Mutant = "reclaim_floor" THEN Unused(x, g, c) ELSE Sub(Unused(x, g, c), FloorOf(x.fl, c))
MaxA(x, y) == <<Max(x[1], y[1]), Max(x[2], y[2])>>
\* No reduction advertises a holder less than its floor.
Kept(x, c) == IF Mutant = "reclaim_floor" THEN Zero ELSE FloorOf(x.fl, c)

\* Bounds 2 and 3: the place window, S_P and the Caller's S_u.
Avail(x, g, c) ==
    <<Min(Sat(PlaceLimit[1], Held(x, g)[1]), Sat(Su, CallerHeld(x, g, Caller[c]))),
      Sat(PlaceLimit[2], Held(x, g)[2])>>
\* Bound 4: the pool and the session ceiling.
Room(x, g, c) == Min(Sat(Pool, Backed(x, g)), Sat(Ceil, Rho(Owed(x, g, c))))
SessionBlocks(x, g, c) == Rho(HeadNeed(x, g, c)) > Sat(Ceil, Rho(Owed(x, g, c)))

Blocked(x, g, c) ==
    ~Le(HeadNeed(x, g, c), Avail(x, g, c)) \/ Rho(HeadNeed(x, g, c)) > Room(x, g, c)
\* The head in full first, then the target or the floor: bytes first, then whole calls.
Raise(x, g, c) ==
    LET need == HeadNeed(x, g, c)
        ord == MinA(MaxA(Sub(Target(x, c), Add(Owed(x, g, c), need)), Sub(FloorGap(x, g, c), need)),
                    Sub(Avail(x, g, c), need))
        left == Room(x, g, c) - Rho(need)
        bytes == Min(ord[2], left \div 2)
        calls == Min(ord[1], (left - 2 * bytes) \div Sig)
    IN Add(need, <<calls, bytes>>)

RECURSIVE Raises(_, _, _)
Raises(x, order, g) ==
    IF order = <<>> THEN g
    ELSE LET c == Head(order)
         IN IF Blocked(x, g, c) THEN g
            ELSE Raises(x, Tail(order), [g EXCEPT ![c] = Add(@, Raise(x, g, c))])

\* Reclaim for the FIFO head h.
Short(x, g, h) ==
    LET need == HeadNeed(x, g, h)
    IN [p |-> Sub(need, Sub(PlaceLimit, Held(x, g))),
        u |-> Sat(need[1], Sat(Su, CallerHeld(x, g, Caller[h]))),
        m |-> Sat(Rho(need), Sat(Pool, Backed(x, g)))]
NoShort(sh) == sh.p = Zero /\ sh.u = 0 /\ sh.m = 0
Reduce(sh, same, r) ==
    [p |-> Sub(sh.p, r), u |-> IF same THEN Sat(sh.u, r[1]) ELSE sh.u, m |-> Sat(sh.m, Rho(r))]
\* Unused calls and bytes up to the shortfalls this holder can relieve, then
\* backing: additional bytes first, then whole calls.
Request(av, same, sh) ==
    LET calls == Min(av[1], Max(sh.p[1], IF same THEN sh.u ELSE 0))
        bytes == Min(av[2], sh.p[2])
        missing == Sat(sh.m, Rho(<<calls, bytes>>))
        btop == Min(av[2] - bytes, (missing + 1) \div 2)
        after == Sat(missing, 2 * btop)
        ctop == Min(av[1] - calls, (after + Sig - 1) \div Sig)
    IN <<calls + ctop, bytes + btop>>

\* Descending spare backing, ties youngest FIFO age first.
RECURSIVE Holders(_, _, _, _)
Holders(x, g, a, H) ==
    IF H = {} THEN <<>>
    ELSE LET r(c) == Rho(Spare(x, g, c))
             f == CHOOSE c \in H : \A d \in H \ {c} :
                      r(c) > r(d) \/ (r(c) = r(d) /\ Pos(a, c) > Pos(a, d))
         IN <<f>> \o Holders(x, g, a, H \ {f})

RECURSIVE Reclaim(_, _, _, _, _, _)
Reclaim(x, g, h, hs, sh, plan) ==
    IF hs = <<>> \/ NoShort(sh) THEN plan
    ELSE LET d == Head(hs)
             keep == IF plan[d] = <<>> THEN Unused(x, g, d) ELSE MinA(plan[d][1], Unused(x, g, d))
             same == Caller[d] = Caller[h]
             req == Request(MinA(keep, Spare(x, g, d)), same, sh)
             kept == MinA(x.share[d], Sub(keep, req))
         IN IF req = Zero THEN Reclaim(x, g, h, Tail(hs), sh, plan)
            ELSE Reclaim(x, g, h, Tail(hs), Reduce(sh, same, Sub(keep, kept)),
                         [plan EXCEPT ![d] = <<kept>>])

NoPlan == [d \in Conns |-> <<>>]

\* Credit already requested back for this head counts once.
RECURSIVE Prior(_, _, _, _, _)
Prior(x, g, h, D, sh) ==
    IF D = {} THEN sh
    ELSE LET d == CHOOSE d \in D : TRUE
         IN Prior(x, g, h, D \ {d},
                  Reduce(sh, Caller[d] = Caller[h], Sub(Unused(x, g, d), MinA(keepSent[d], x.share[d]))))

\* The reclaim plan for head h: per connection, <<>> or <<the share it may keep>>.
Plan(x, g, h, ages1) ==
    LET prior(d) == reclaimHead = h /\ d \in cut /\ x.live[d] /\ d # h
        sh0 == Short(x, g, h)
    IN IF h = 0 \/ Mutant = "skip_reclaim" \/ SessionBlocks(x, g, h) \/ NoShort(sh0)
       THEN NoPlan
       ELSE Reclaim(x, g, h,
                    Holders(x, g, ages1, {d \in Conns : x.live[d] /\ d # h /\ Spare(x, g, d) # Zero}),
                    Prior(x, g, h, {d \in Conns : prior(d)}, sh0),
                    [d \in Conns |-> IF prior(d) THEN <<MinA(keepSent[d], x.share[d])>> ELSE <<>>])

\* The session task publishes each connection's latest Credit.
Publish1(x, ages1, g, fifo2, h, byp, keep) ==
    LET changed(d) == g[d] # G[d] \/ keep[d] # keepSent[d]
    IN /\ live' = x.live /\ wantK' = x.want /\ A' = x.A /\ R' = x.R /\ pend' = x.pend
       /\ floor' = x.fl /\ fq' = x.fq
       /\ G' = g
       /\ fifo' = fifo2
       /\ ages' = ages1
       /\ reclaimHead' = h
       /\ keepSent' = keep
       /\ cut' = {d \in Conns : x.live[d] /\ keep[d] # x.share[d]}
       /\ msg' = [d \in Conns |-> IF ~x.live[d] THEN <<>>
                                  ELSE IF changed(d) THEN <<[g |-> g[d], k |-> keep[d]]>>
                                  ELSE msg[d]]
       \* Started by a Credit showing excess against observed spend, cleared
       \* once both components fit, never restarted while running.
       /\ timer' = [d \in Conns |-> x.live[d] /\ ~Le(Unused(x, g, d), keep[d])
                                    /\ (timer[d] \/ changed(d))]
       /\ bypass' = byp
Publish(x, ages1, g, fifo2, h, plan, byp) ==
    Publish1(x, ages1, g, fifo2, h, byp,
             TLCEval([d \in Conns |-> IF ~x.live[d] THEN Zero
                                     ELSE IF plan[d] # <<>> THEN MinA(x.share[d], MaxA(Kept(x, d), plan[d][1]))
                                     ELSE IF Mutant = "no_restore" /\ d \in cut THEN keepSent[d]
                                     ELSE x.share[d]]))

Settle5(x, fifo1, ages1, g, fifo2) ==
    LET h == IF fifo2 = <<>> THEN 0 ELSE Head(fifo2)
    IN Publish(x, ages1, g, fifo2, h, TLCEval(Plan(x, g, h, ages1)),
               h # 0 /\ \E d \in Conns : g[d] # G[d]
                                       /\ ~(d \in Range(fifo1) /\ Pos(fifo1, d) < Pos(fifo1, h)))
Settle4(x, fifo1, ages1, g) ==
    Settle5(x, fifo1, ages1, g, TLCEval(SelectSeq(fifo1, LAMBDA c : Needs(x, g, c))))
\* Raises in FIFO order, then ordinary raises, stopping at the first blocked head.
Settle3(x, fifo1, ages1) ==
    LET ordinary == SortedSeq({c \in Conns : x.live[c] /\ ~Needs(x, G, c)
                                             /\ (~Le(Target(x, c), Owed(x, G, c))
                                                 \/ FloorGap(x, G, c) # Zero)})
        order == (IF Mutant = "youngest_first" THEN Reverse(fifo1) ELSE fifo1) \o ordinary
    IN Settle4(x, fifo1, ages1, TLCEval(Raises(x, order, G)))

Settle2(x, joined) ==
    Settle3(x, TLCEval(SelectSeq(fifo, LAMBDA c : Needs(x, G, c)) \o joined),
            TLCEval(SelectSeq(ages, LAMBDA c : c \notin Range(joined)) \o joined))
\* The FIFO keeps its waiters in order and appends new ones.
Settle1(x) ==
    Settle2(x, TLCEval(SortedSeq({c \in Conns : Needs(x, G, c) /\ c \notin Range(fifo)})))

\* Floor admission: while a floor is free, the queued connection whose Caller
\* holds the fewest floors, the earliest first call among those.
RECURSIVE Admit(_, _)
Admit(fl, wq) ==
    IF wq = <<>> \/ Floors(fl) >= NFloor THEN <<fl, wq>>
    ELSE LET least == CHOOSE k \in {CallerFloors(fl, Caller[d]) : d \in Range(wq)} :
                          \A d \in Range(wq) : k <= CallerFloors(fl, Caller[d])
             i == CHOOSE i \in DOMAIN wq : CallerFloors(fl, Caller[wq[i]]) = least
                                           /\ \A j \in 1..(i - 1) : CallerFloors(fl, Caller[wq[j]]) > least
         IN Admit([fl EXCEPT ![wq[i]] = TRUE], SelectSeq(wq, LAMBDA d : d # wq[i]))

\* One session-task step after an event that left (lv, w, a, r, p) and the
\* floors (fl, wq) before admission. It sets every session-task variable. The
\* stages pass each value as an operator argument, which TLC evaluates once.
Settle(lv, w, a, r, p, fl0, wq0) ==
    LET adm == TLCEval(Admit(fl0, wq0))
        fl == adm[1]
    IN Settle1(TLCEval([live |-> lv, want |-> w, A |-> a, R |-> r, pend |-> p, fl |-> fl, fq |-> adm[2],
                        wshare |-> [d \in Conns |-> WShareOf(lv, w, fl, d)],
                        share |-> [d \in Conns |-> ShareOf(lv, w, fl, d)]]))


CreditInit ==
    /\ live = [c \in Conns |-> TRUE]
    /\ q = Queue
    /\ lastWant = [c \in Conns |-> NoWant]
    /\ S = [c \in Conns |-> Zero] /\ seen = [c \in Conns |-> Zero] /\ adv = [c \in Conns |-> Zero]
    /\ refused = [c \in Conns |-> FALSE]
    /\ inb = [c \in Conns |-> <<>>]
    /\ bound = [c \in Conns |-> Zero]
    /\ msg = [c \in Conns |-> <<>>]
    /\ G = [c \in Conns |-> Zero] /\ A = [c \in Conns |-> Zero] /\ R = [c \in Conns |-> Zero]
    /\ wantK = [c \in Conns |-> NoWant]
    /\ pend = [c \in Conns |-> <<>>]
    /\ fifo = <<>>
    /\ ages = SortedSeq(Conns)
    /\ keepSent = [c \in Conns |-> Zero]
    /\ cut = {}
    /\ reclaimHead = 0
    /\ timer = [c \in Conns |-> FALSE]
    /\ floor = [c \in Conns |-> FALSE]
    /\ fq = <<>>
    /\ bypass = FALSE
    /\ withdrew = {}

Init == CreditInit /\ writer = "aggregate"

Fits(c) == q[c] # <<>> /\ Le(Item(Head(q[c])), Sub(seen[c], S[c]))

\* The SDK sends a covered head at once (L73).
SendItem(c) ==
    /\ live[c] /\ Fits(c)
    /\ S' = [S EXCEPT ![c] = Add(@, Item(Head(q[c])))]
    /\ inb' = [inb EXCEPT ![c] = Append(@, [t |-> "call", n |-> Head(q[c])])]
    /\ q' = [q EXCEPT ![c] = Tail(@)]
    /\ UNCHANGED <<live, lastWant, seen, adv, refused, bound, msg, G, A, R, wantK, pend, fifo,
                   ages, keepSent, cut, reclaimHead, timer, floors, bypass>>

\* A Window reports the current Want and, unless the head fits, forfeits the
\* unused credit above the advertised share.
Forfeit(c) == IF c \in Rogue \/ Fits(c) THEN Zero
              ELSE IF c \in Givers THEN Sub(Sub(seen[c], S[c]), IF q[c] = <<>> THEN Zero ELSE Item(Head(q[c])))
              ELSE Sub(Sub(seen[c], S[c]), adv[c])
SendWindow(c) ==
    /\ live[c]
    /\ WantOf(q[c]) # lastWant[c] \/ Forfeit(c) # Zero
    /\ S' = [S EXCEPT ![c] = Add(@, Forfeit(c))]
    /\ inb' = [inb EXCEPT ![c] = Append(@, [t |-> "win", s |-> Add(S[c], Forfeit(c)),
                                            w |-> WantOf(q[c])])]
    /\ lastWant' = [lastWant EXCEPT ![c] = WantOf(q[c])]
    /\ UNCHANGED <<live, q, seen, adv, refused, bound, msg, G, A, R, wantK, pend, fifo, ages,
                   keepSent, cut, reclaimHead, timer, floors, bypass>>

\* The application drops its queue: the demand ends.
Abandon(c) ==
    /\ live[c] /\ q[c] # <<>>
    /\ q' = [q EXCEPT ![c] = <<>>]
    /\ UNCHANGED <<live, lastWant, S, seen, adv, refused, inb, bound, msg, G, A, R, wantK, pend,
                   fifo, ages, keepSent, cut, reclaimHead, timer, floors, bypass>>

\* The application gets the refusal for its head, if still queued, and drops it.
TakeRefusal(c) ==
    /\ live[c] /\ refused[c]
    /\ q' = [q EXCEPT ![c] = IF @ # <<>> /\ Head(@) > MaxItem THEN Tail(@) ELSE @]
    /\ refused' = [refused EXCEPT ![c] = FALSE]
    /\ UNCHANGED <<live, lastWant, S, seen, adv, inb, bound, msg, G, A, R, wantK, pend, fifo,
                   ages, keepSent, cut, reclaimHead, timer, floors, bypass>>

\* The Front installs the Bound before the Credit it precedes.
InstallBound(c) ==
    /\ live[c] /\ bound[c] # G[c]
    /\ bound' = [bound EXCEPT ![c] = G[c]]
    /\ UNCHANGED <<live, q, lastWant, S, seen, adv, refused, inb, msg, G, A, R, wantK, pend, fifo,
                   ages, keepSent, cut, reclaimHead, timer, floors, bypass>>

\* The client accepts a Credit only when neither count decreases (fencing).
Deliver(c) ==
    /\ live[c] /\ msg[c] # <<>> /\ Le(msg[c][1].g, bound[c])
    /\ seen' = [seen EXCEPT ![c] = <<Max(@[1], msg[c][1].g[1]), Max(@[2], msg[c][1].g[2])>>]
    /\ adv' = [adv EXCEPT ![c] = msg[c][1].k]
    /\ msg' = [msg EXCEPT ![c] = <<>>]
    /\ UNCHANGED <<live, q, lastWant, S, refused, inb, bound, G, A, R, wantK, pend, fifo, ages,
                   keepSent, cut, reclaimHead, timer, floors, bypass>>

\* The session task takes the next Call or Window in stream order.
Arrive(c) ==
    /\ live[c] /\ inb[c] # <<>>
    /\ LET m == Head(inb[c])
       IN IF m.t = "call"
          \* A Call from a connection without a floor queues it for one.
          THEN /\ Settle(live, wantK, [A EXCEPT ![c] = Add(@, Item(m.n))], R,
                         [pend EXCEPT ![c] = Append(@, m.n)], floor,
                         IF NFloor = 0 \/ floor[c] \/ c \in Range(fq) THEN fq ELSE Append(fq, c))
               /\ UNCHANGED <<refused, withdrew>>
          ELSE LET over == m.w.h > MaxItem
                   \* The Window forfeits part of the holder's floor.
                   release == floor[c] /\ Sub(m.s, A[c]) # Zero /\ ~Le(FloorAmt, Sub(G[c], m.s))
               IN /\ Settle(live, [wantK EXCEPT ![c] = IF over THEN NoWant ELSE m.w],
                            [A EXCEPT ![c] = m.s], [R EXCEPT ![c] = Add(@, Sub(m.s, A[c]))], pend,
                            [floor EXCEPT ![c] = @ /\ ~release], fq)
                  /\ refused' = [refused EXCEPT ![c] = over]
                  /\ withdrew' = IF release THEN withdrew \cup {"giveback"} ELSE withdrew
    /\ inb' = [inb EXCEPT ![c] = Tail(@)]
    /\ UNCHANGED <<q, lastWant, S, seen, adv, bound>>

\* An item's credit returns when its row is Sent and the head has answered.
\* A stalled socket writes nothing until the session ends.
Return(c) ==
    /\ pend[c] # <<>> /\ (c \notin Stalled \/ ~live[c])
    /\ Settle(live, wantK, A, [R EXCEPT ![c] = Add(@, Item(Head(pend[c])))],
              [pend EXCEPT ![c] = Tail(@)], floor, fq)
    /\ UNCHANGED <<client, refused, bound, withdrew>>

\* The reclaim delay passes with no call outstanding: the floor is withdrawn and
\* the next queued connection may take it.
Withdraw(c) ==
    /\ live[c] /\ floor[c] /\ pend[c] = <<>>
    /\ Settle(live, wantK, A, R, pend, [floor EXCEPT ![c] = FALSE], fq)
    /\ withdrew' = withdrew \cup {"delay"}
    /\ UNCHANGED <<client, refused, bound>>

\* The session ends: unused grants return at once, sent items still return.
End(c) ==
    /\ Settle([live EXCEPT ![c] = FALSE], [wantK EXCEPT ![c] = NoWant], A,
              [R EXCEPT ![c] = Add(@, Sub(G[c], A[c]))], pend,
              [floor EXCEPT ![c] = FALSE], SelectSeq(fq, LAMBDA d : d # c))
    /\ UNCHANGED withdrew
    /\ q' = [q EXCEPT ![c] = <<>>] /\ lastWant' = [lastWant EXCEPT ![c] = NoWant]
    /\ S' = [S EXCEPT ![c] = Zero] /\ seen' = [seen EXCEPT ![c] = Zero]
    /\ adv' = [adv EXCEPT ![c] = Zero] /\ inb' = [inb EXCEPT ![c] = <<>>]
    /\ refused' = [refused EXCEPT ![c] = FALSE] /\ bound' = [bound EXCEPT ![c] = Zero]

\* The client closes; Closed follows every preceding message.
Close(c) == live[c] /\ inb[c] = <<>> /\ End(c)
\* 1013: excess persisted through the reclaim delay.
Expire(c) == live[c] /\ timer[c] /\ End(c)
\* The write deadline of a blocked socket.
WriteDeadline(c) == live[c] /\ c \in Stalled /\ pend[c] # <<>> /\ End(c)

CreditNext ==
    \E c \in Conns :
        \/ SendItem(c) \/ SendWindow(c) \/ Abandon(c) \/ TakeRefusal(c) \/ Close(c)
        \/ InstallBound(c) \/ Deliver(c) \/ Arrive(c) \/ Return(c) \/ Expire(c)
        \/ WriteDeadline(c) \/ Withdraw(c)

Next == CreditNext /\ UNCHANGED writer

Fairness ==
    \A c \in Conns :
        /\ WF_vars(SendItem(c)) /\ WF_vars(SendWindow(c)) /\ WF_vars(TakeRefusal(c))
        /\ WF_vars(InstallBound(c)) /\ WF_vars(Deliver(c)) /\ WF_vars(Arrive(c))
        /\ WF_vars(Return(c)) /\ WF_vars(Expire(c)) /\ WF_vars(WriteDeadline(c))

Spec == Init /\ [][Next]_vars /\ Fairness

\* One connection, one grant, three spends. Send 1 is the first p0,
\* send 2 its late retry (or U), send 3 the successor. Each step uses the
\* same cumulative grant, Bound, arrival and Return actions as the allocator.
FenceCaller == <<1>>
FenceQueue == <<<<1, 1, 1>>>>
FenceInit ==
    /\ CreditInit
    /\ writer \in {[cut |-> boundary, epoch |-> 1, phase |-> "idle", id |-> 0,
                    owner |-> 0, reset |-> FALSE, revoked |-> FALSE,
                    forfeited |-> Zero, sent |-> <<>>, fates |-> <<>>] : boundary \in {"bounce", "handed", "unsent U"}}

FenceFlow ==
    \/ /\ SendItem(1) \/ SendWindow(1) \/ InstallBound(1) \/ Deliver(1)
       /\ UNCHANGED writer
    \/ /\ inb[1] # <<>> /\ Head(inb[1]).t = "win" /\ Arrive(1)
       /\ writer' = [writer EXCEPT !.forfeited = Add(@, Sub(Head(inb[1]).s, A[1]))]

FenceArrive ==
    /\ writer.phase = "idle" /\ inb[1] # <<>> /\ Head(inb[1]).t = "call"
    /\ Arrive(1)
    /\ writer' = [writer EXCEPT !.phase = "head", !.id = @ + 1,
                                 !.owner = writer.epoch, !.revoked = FALSE]

FenceRetireHead ==
    /\ writer.phase = "head"
    /\ writer' = [writer EXCEPT !.phase = "staged"]
    /\ UNCHANGED creditVars

FenceRotate ==
    /\ writer.id = 2 /\ writer.epoch = 1
    /\ CASE writer.cut = "bounce" -> writer.reset
         [] writer.cut = "handed" -> writer.phase = "writing"
         [] OTHER -> writer.phase = "staged"
    /\ writer' = [writer EXCEPT !.epoch = 2]
    /\ UNCHANGED creditVars

FenceHandOff ==
    /\ writer.phase = "staged" /\ ~writer.reset
    /\ ~(writer.id = 2 /\ writer.cut = "unsent U" /\ writer.epoch = 1)
    /\ writer' = [writer EXCEPT !.phase = "writing", !.revoked = writer.owner # writer.epoch]
    /\ UNCHANGED creditVars

FenceBounce ==
    /\ writer.id = 2 /\ writer.cut = "bounce" /\ writer.epoch = 1 /\ writer.phase = "writing"
    /\ writer' = [writer EXCEPT !.phase = "staged", !.reset = TRUE]
    /\ UNCHANGED creditVars

FenceReset ==
    /\ writer.reset /\ writer.epoch = 2
    /\ writer' = [writer EXCEPT !.reset = FALSE]
    /\ UNCHANGED creditVars

FenceSent ==
    /\ writer.phase = "writing" /\ (writer.id # 2 \/ writer.epoch = 2)
    /\ Return(1)
    /\ writer' = [writer EXCEPT !.phase = "idle", !.sent = Append(@, writer.id),
         !.fates = IF writer.revoked \/ writer.owner # writer.epoch THEN @ ELSE Append(@, writer.id)]

FenceNext == FenceFlow \/ FenceArrive \/ FenceRetireHead \/ FenceRotate \/ FenceHandOff
             \/ FenceBounce \/ FenceReset \/ FenceSent
FenceSpec == FenceInit /\ [][FenceNext]_vars /\ WF_vars(FenceNext)

FenceAccounting ==
    /\ writer.sent = SubSeq(<<1, 2, 3>>, 1, Len(writer.sent))
    /\ R[1] = Add(writer.forfeited, <<Len(writer.sent), Len(writer.sent)>>)
    /\ A[1] = Add(writer.forfeited, <<writer.id, writer.id>>)
    /\ writer.id = Len(writer.sent) + (IF writer.phase = "idle" THEN 0 ELSE 1)
    /\ writer.fates = SelectSeq(writer.sent, LAMBDA id : id # 2)
    /\ (writer.id = 2 /\ writer.epoch = 2 /\ writer.phase = "writing"
        /\ writer.cut # "handed") => writer.revoked

FenceProgress == <>(writer.sent = <<1, 2, 3>> /\ writer.fates = <<1, 3>>)

\* Bounds (check_proofs.py substitutes these for Caller and Queue). Two
\* connections of Caller 1 and one of Caller 2. The third connection's item
\* is above MaxItem. In Items the first connection holds credit for its
\* second item after sending its first, so a younger waiter can hold credit
\* the oldest head needs; OneItem is the smaller bound for OldestServed.

TwoCallers == <<1, 1, 2>>
Items == <<<<1, 3>>, <<3>>, <<4>>>>
OneItem == <<<<2>>, <<3>>, <<4>>>>
\* The floor bounds (Pool 10, so NFloor = 1): one connection per Caller. The
\* first connection's second item rides its refilled floor; the second's head
\* above f takes its credit from a window the first connection's floor shares.
OneEach == <<1, 2>>
FloorItems == <<<<1, 1>>, <<3>>>>

\* Properties

Oldest == IF fifo = <<>> THEN 0 ELSE Head(fifo)

\* The oldest waiting head is eventually covered in full, or its demand ends
\* (sent, abandoned, refused or closed): it stops being the oldest waiter.
OldestServed == \A c \in Conns : (Oldest = c) ~> (Oldest # c)

\* The state graph has no cycle: every step shrinks a queue, raises a
\* monotone count (S, A, R, G, the Bound, the accepted grant), takes a message
\* or ends a session, and each Credit or refusal follows a session-task step
\* that took one. Every fair behaviour therefore ends in a state where no
\* fair action is enabled, and OldestServed holds iff no head waits there.
\* Settled is that state predicate; TLC checks it at safety speed.
FairEnabled ==
    \E c \in Conns :
        ENABLED (SendItem(c) \/ SendWindow(c) \/ TakeRefusal(c) \/ InstallBound(c) \/ Deliver(c)
                 \/ Arrive(c) \/ Return(c) \/ Expire(c) \/ WriteDeadline(c))
Settled == FairEnabled \/ fifo = <<>>

\* No step raises a connection younger than the oldest head it leaves waiting.
NoBypass == ~bypass

\* Once no head waits, every delivered share is the fair share again (:459).
ShareRestored ==
    \A c \in Conns : live[c] /\ fifo = <<>> /\ msg[c] = <<>> => adv[c] = ShareOf(live, wantK, floor, c)

RECURSIVE Spend(_, _)
Spend(a, ms) == IF ms = <<>> THEN a
                ELSE Spend(IF Head(ms).t = "call" THEN Add(a, Item(Head(ms).n)) ELSE Head(ms).s,
                           Tail(ms))
Owing(c) == Sub(G[c], R[c])

\* Counters, the Front's Bound and Credit fencing.
Accounting ==
    \A c \in Conns :
        /\ Le(A[c], G[c]) /\ Le(R[c], G[c])
        /\ Add(R[c], PendAmt(pend[c])) = IF live[c] THEN A[c] ELSE G[c]
        /\ live[c] => /\ Le(S[c], bound[c]) /\ Le(bound[c], G[c])
                      /\ Le(seen[c], G[c]) /\ Le(S[c], seen[c])
                      /\ Spend(A[c], inb[c]) = S[c]

\* Bounds 2 to 4 and the peak charge of §3.1 "Peak charged bytes with a
\* stalled reader": sum rho(O_c) <= rho(W) and rho(O_c) within the ceiling.
Bounds ==
    /\ Le(SumF(Conns, [c \in Conns |-> Owing(c)]), PlaceLimit)
    /\ \A u \in Callers : SumF({c \in Conns : Caller[c] = u}, [c \in Conns |-> Owing(c)])[1] <= Su
    /\ SumN(Conns, [c \in Conns |-> Rho(Owing(c))]) <= Min(Pool, Rho(<<WCalls, WBytes>>))
    /\ \A c \in Conns : Rho(Owing(c)) <= Ceil

\* §3.1 "Idle floor". At most NFloor floors, each held by a live connection,
\* and no holder queued for another.
FloorAccounting ==
    /\ Floors(floor) <= NFloor
    /\ \A c \in Conns : floor[c] => live[c] /\ c \notin Range(fq)
    /\ \A c \in Range(fq) : live[c]

\* An idle holder never forfeits F: every share published to a holder, reclaim
\* reductions included, keeps F, and so does the share it last accepted.
FloorKept ==
    \A c \in Conns : live[c] /\ floor[c] =>
        /\ Le(FloorAmt, keepSent[c])
        /\ (msg[c] = <<>> => Le(FloorAmt, adv[c]))

\* Once every fair action has run, each holder can send an item of f bytes at
\* once: its floor was refilled and it kept it.
FloorFunded ==
    FairEnabled \/ \A c \in Conns : live[c] /\ floor[c] => Le(FloorAmt, Sub(seen[c], S[c]))

\* Reachability witnesses: each must be violated.
NoReclaim == cut = {}
NoGrantAboveShare == \A c \in Conns : live[c] => Le(Sub(G[c], A[c]), ShareOf(live, wantK, floor, c))
NoRefusal == \A c \in Conns : ~refused[c]
NoTimer == \A c \in Conns : ~timer[c]
NoParkedBlock ==
    \A h \in Conns : Oldest = h =>
        ~\E d \in Conns : d # h /\ live[d] /\ Sub(G[d], A[d]) # Zero /\ ~Le(Sub(G[d], A[d]), keepSent[d])
NoFloor == \A c \in Conns : ~floor[c]
NoFloorQueue == fq = <<>>
\* A holder's floor is refilled while the call that spent it is still outstanding.
NoFloorRefill == \A c \in Conns : ~(floor[c] /\ pend[c] # <<>> /\ Le(FloorAmt, Sub(G[c], A[c])))
NoWithdraw == "delay" \notin withdrew
NoGiveBack == "giveback" \notin withdrew
=============================================================================
