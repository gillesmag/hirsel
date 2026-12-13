"""S7 stream recovery. Raw clients retain P1-P3 and one latest answer.

The ordered window below uses the same admission decision. Its client can
allocate and send a suffix while the journal is empty. Only publication adds
a position. A volatile reservation disappears when its open ends.
"""
from collections import deque
from dataclasses import dataclass, replace
import sys

sys.setrecursionlimit(200000)

R, S, CRASHES, REOPENS = 3, 2, 1, 1


def admission(mutant, latest, cursor, retained, worker, p, digest, *, bound=True, room=True):
    """retained maps p to (stored digest, exact reply); worker is (p, digest)."""
    if p <= cursor:
        return ('Rejected', latest) if mutant == 'superseded_below_latest' else ('HistoryUnavailable',)
    if p in retained:
        expected, reply = retained[p]
        if expected == digest or mutant == 'compare_after_duplicate' or (
                expected is None and mutant == 'digest_dropped_on_reply'):
            return ('Duplicate', reply)
        return ('RequestMismatch',)
    if p != (0 if latest is None else latest + 1):
        return ('Rejected', latest) if bound else ('HistoryUnavailable',)
    if worker:
        if digest != worker[1] and mutant != 'unchecked_join':
            return ('RequestMismatch',)
        return ('Joined',)
    return ('Admitted',) if room else ('Full',)


def explore(store_mut, client, machine=False):
    fails = []
    seen = set()
    hits = {}

    def hit(name):
        hits[name] = hits.get(name, 0) + 1

    def fail(law, msg, trace):
        if not fails:
            fails.append('%s: %s | %s' % (law, msg, ' ; '.join(trace[-12:])))

    def digest(r, deadline):
        return (r, deadline) if store_mut == 'digest_includes_deadline' else (r,)

    def admit(st, p, d):
        latest = st['latest']
        retained = {} if latest is None else {latest: (st['digest'], st['hist'][str(latest)])}
        return admission(store_mut, latest, -1 if latest is None else latest - 1, retained,
                         st['worker'], p, d, bound=latest is not None, room=st.get('room', True))

    def key(st):
        return (st['latest'], st['digest'], st['bound_r'], st['open'], st['net'], st['worker'], st['waiters'],
                tuple(sorted(st['resp'], key=repr)), st['p'], st['i'], st['sends'], st['crashes'], st['done'],
                st['lost'], tuple(sorted(st['hist'].items())))

    def bind_ok(st, st2, trace, why):
        if machine is True and store_mut in ('digest_dropped_on_reply', 'mismatch_mutates'):
            return True  # Extend B's counterexample to its first client-visible consequence.
        if st['latest'] is not None and st2['latest'] == st['latest'] and st2['digest'] != st['digest']:
            fail('B', 'p%d re-bound %s -> %s by %s' % (st['latest'], st['digest'], st2['digest'], why), trace)
            return False
        return True

    def successors(st, trace=()):
        fails.clear()
        succ = []
        if st['i'] < R and st['sends'] < S and st['lost'] is not True:
            next_raw = 0 if st['latest'] is None else st['latest'] + 1
            if st['p'] > next_raw:
                fail('H', 'raw client sends p%d over latest %s' % (st['p'], st['latest']), trace)
                return
            succ.append(('send p%d r%d dl%d' % (st['p'], st['i'], st['sends']),
                         dict(st, net=st['net'] + ((st['p'], st['i'], st['sends']),), sends=st['sends'] + 1)))
        for n, (p, r, dl) in enumerate(st['net']):
            rest = st['net'][:n] + st['net'][n + 1:]
            succ.append(('refuse p%d r%d' % (p, r), dict(st, net=rest, resp=st['resp'] + ((p, r, ('Refused',)),))))
            d = digest(r, dl)
            a = admit(st, p, d)
            if a[0] == 'RequestMismatch' and st['latest'] == p and st['bound_r'] == r:
                fail('M', 'r%d at p%d (deadline %d) mismatched its own binding %s' % (r, p, dl, st['digest']), trace); return
            if a[0] in ('Admitted', 'Joined'):
                hit(a[0])
                worker = st['worker'] or (p, d, r)
                nxt = dict(st, net=rest, worker=worker, waiters=st['waiters'] + (r,))
                succ.append(('reserve p%d r%d %s' % (p, r, a[0]), nxt))
            elif a[0] == 'Duplicate':
                hit('Duplicate')
                succ.append(('dup p%d r%d' % (p, r), dict(st, net=rest, resp=st['resp'] + ((p, r, ('Returned', a[1])),))))
            elif a[0] == 'RequestMismatch':
                hit('RequestMismatch')
                nxt = dict(st, net=rest, resp=st['resp'] + ((p, r, ('RequestMismatch',)),))
                if store_mut == 'mismatch_mutates' and st['latest'] == p:
                    nxt = dict(nxt, digest=d, bound_r=r)
                    if not bind_ok(st, nxt, trace + ['mismatch p%d r%d' % (p, r)], 'mismatch'):
                        return
                succ.append(('mismatch p%d r%d' % (p, r), nxt))
            elif a[0] == 'Full':
                hit('Full')
                succ.append(('full p%d r%d' % (p, r), dict(st, net=rest, resp=st['resp'] + ((p, r, ('Refused',)),))))
            elif a[0] == 'HistoryUnavailable':
                hit('HistoryUnavailable')
                succ.append(('histun p%d r%d' % (p, r), dict(st, net=rest, resp=st['resp'] + ((p, r, ('HistoryUnavailable',)),))))
            else:
                l = a[1]
                ans = ('Superseded', l) if p < l else ('Rejected', l)
                succ.append(('rej p%d r%d' % (p, r), dict(st, net=rest, resp=st['resp'] + ((p, r, ans),))))
        if st['worker']:
            p, d, r = st['worker']
            nd = None if store_mut == 'digest_dropped_on_reply' else d
            responses = tuple((p, waiter, ('Returned', r)) for waiter in st['waiters'])
            nxt = dict(st, latest=p, worker=None, waiters=(), digest=nd, bound_r=r,
                       hist=dict(st['hist'], **{str(p): r}), resp=st['resp'] + responses)
            if nd != d and machine is not True:
                fail('B', f'commit p{p} discarded its request digest', trace)
                return
            hit('reply committed')
            succ.append(('run p%d r%d' % (p, r), nxt))
            succ.append(('release p%d r%d' % (p, r), dict(st, worker=None, waiters=())))
        for n, (p, r, ans) in enumerate(st['resp']):
            rest = st['resp'][:n] + st['resp'][n + 1:]
            base = dict(st, resp=rest)
            if (p, r) != (st['p'], st['i']) or st['lost'] is True:
                succ.append(('stale p%d r%d' % (p, r), base)); continue
            if ans[0] == 'Refused':
                if client == 'advance_on_refusal':
                    nxt = dict(base, p=p + 1, i=r + 1, sends=0)
                elif st['sends'] == 1 or client == 'reuse_while_live':
                    nxt = dict(base, i=r + 1, sends=0)
                else:
                    nxt = base
                succ.append(('recv Refused p%d r%d' % (p, r), nxt)); continue
            if ans[0] in ('RequestMismatch', 'HistoryUnavailable'):
                if client == 'correct':
                    fail('Q', 'correct client got %s for r%d at p%d' % (ans[0], r, p), trace + ['recv']); return
                nxt = dict(base, i=r + 1, sends=0) if ans[0] == 'RequestMismatch' else dict(base, i=R, lost=True)
                succ.append(('recv %s p%d r%d' % (ans[0], p, r), nxt)); continue
            if ans[0] == 'Returned':
                if ans[1] != r:
                    fail('I', 'r%d at p%d accepted the reply of r%d' % (r, p, ans[1]), trace + ['recv']); return
                hit('accept Returned')
                succ.append(('recv Returned p%d r%d' % (p, r), dict(base, p=p + 1, i=r + 1, sends=0, done=st['done'] + (r,))))
                continue
            if ans[0] == 'Superseded':
                ran = st['hist'].get(str(p))
                if ran != r:
                    fail('I', 'r%d at p%d accepted Superseded but p%d ran r%s' % (r, p, p, ran), trace + ['recv']); return
                succ.append(('recv Superseded p%d r%d' % (p, r), dict(base, p=p + 1, i=r + 1, sends=0, done=st['done'] + (r,))))
                continue
            succ.append(('recv Rejected p%d r%d' % (p, r), base))
        for n in range(len(st['resp'])):
            succ.append(('lose', dict(st, resp=st['resp'][:n] + st['resp'][n + 1:])))
        if st['crashes'] < CRASHES and st['i'] < R and not st['lost']:
            c = dict(st, resp=(), crashes=st['crashes'] + 1)
            if client == 'recover_new_bytes':
                c = dict(c, i=st['i'] + 1, sends=0)
            succ.append(('crash', c))
        if not st['lost'] and st['i'] < R and st['done']:
            if client == 'no_directory':
                l = dict(st, resp=(), lost='restart', p=0, i=st['i'] + 1 if st['i'] + 1 < R else st['i'], sends=0)
            else:
                l = dict(st, resp=(), lost=True, i=R)
            succ.append(('lose state', l))
        if st['open'] < REOPENS:
            nxt = dict(st, worker=None, waiters=(), open=st['open'] + 1)
            if store_mut == 'reservation_survives_reopen':
                nxt['worker'] = st['worker']
            if nxt['worker']:
                fail('S7', 'reopen retained a volatile reservation', trace + ['reopen'])
                return
            succ.append(('reopen', nxt))
        return succ

    def step(st, trace):
        k = key(st)
        if k in seen or fails:
            return
        seen.add(k)
        for name, s2 in successors(st, trace) or ():
            step(s2, trace + [name])

    st0 = dict(latest=None, digest=None, bound_r=None, open=0, net=(), worker=None, waiters=(), resp=(),
               p=0, i=0, sends=0, crashes=0, done=(), hist={}, lost=False)
    if machine:
        return dict(init=st0, successors=successors, failures=fails, key=key, admit=admit)
    step(st0, [])
    return len(seen), fails, hits


CLIENTS = ('correct', 'reuse_while_live', 'recover_new_bytes', 'no_directory', 'advance_on_refusal')
STORE_MUTANTS = ('compare_after_duplicate', 'unchecked_join', 'digest_includes_deadline',
                 'digest_dropped_on_reply', 'mismatch_mutates', 'reservation_survives_reopen', 'superseded_below_latest')


@dataclass(frozen=True)
class Prefix:
    allocated: int = 0
    sent: int = 0
    worker: tuple | None = None
    journal: tuple = ()
    durable: int = 0
    released: tuple = ()
    settled: tuple = ()
    published: tuple = ()
    staged_trim: int = -1


def identity(p):
    return (b'entry-' + bytes([p]), b'args-' + bytes([p]))


def terminal(p, request):
    disposition = ('ok', 'error', 'gone')[p]
    reply = (disposition, request[1])
    effect = request if disposition == 'ok' else None
    return p, request, reply, effect


SERIAL = (
    (0, (b'entry-\x00', b'args-\x00'), ('ok', b'args-\x00'), (b'entry-\x00', b'args-\x00')),
    (1, (b'entry-\x01', b'args-\x01'), ('error', b'args-\x01'), None),
    (2, (b'entry-\x02', b'args-\x02'), ('gone', b'args-\x02'), None),
)


def ordered_steps(st, mutant):
    journal = st.journal
    q = len(journal) - 1
    c = journal[-1][1] if journal else -1
    oracle = SERIAL[:st.allocated]
    rows = tuple(row for row, trim in journal)
    durable_rows = rows[:st.durable]
    assert rows == oracle[:len(rows)], 'commit is not a serial prefix'
    assert st.settled == oracle[:len(st.settled)], 'settlement reordered a Fate'
    assert st.published == st.settled[:len(st.published)], 'first publication skipped settlement'
    assert st.released == durable_rows[:len(st.released)], 'H3 released a nondurable or reordered reply'
    assert len(st.settled) <= len(st.released) <= st.durable <= len(rows) <= st.allocated
    assert c <= len(st.settled) - 1
    assert all(-1 <= trim <= p - 1 for p, (_, trim) in enumerate(journal))
    assert all(a[1] <= b[1] for a, b in zip(journal, journal[1:]))

    retained = {p: (request, reply) for p, request, reply, _ in rows[c + 1:]}
    latest = q if journal else None
    for p in range(q + 2):
        key, args = identity(p)
        for request in ((key, args), (key + b'x', args), (key, args + b'x')):
            decision = admission(mutant, latest, c, retained, st.worker, p, request)
            if p <= c:
                assert decision == ('HistoryUnavailable',), 'trimmed history was served'
            elif p <= q:
                expected = ('Duplicate', oracle[p][2]) if request == identity(p) else ('RequestMismatch',)
                assert decision == expected, f'wrong retained answer at {p} for {request}'
            elif st.worker:
                expected = ('Joined',) if request == st.worker[1] else ('RequestMismatch',)
                assert decision == expected, f'wrong reservation join at {p} for {request}'

    if st.allocated < R:
        yield 'allocate', replace(st, allocated=st.allocated + 1)
    if st.sent < st.allocated:
        yield 'send', replace(st, sent=st.sent + 1)
    for p in range(q + 1, st.sent):
        decision = admission(mutant, latest, c, retained, st.worker, p, identity(p))
        if p > q + 1:
            assert decision == ('Rejected', latest), 'gap did not wait for its predecessor'
        if decision == ('Admitted',):
            yield f'reserve {p}', replace(st, worker=(p, identity(p)))
    if st.worker:
        p, request = st.worker
        yield 'release reservation', replace(st, worker=None)
        ticket = (terminal(p, request), max(c, st.staged_trim))
        yield f'commit {p}', replace(st, journal=journal + (ticket,), worker=None)
    if st.durable < len(journal):
        yield 'sync ticket', replace(st, durable=st.durable + 1)
    issued = len(st.released)
    limit = len(journal) if mutant == 'release_before_sync' else st.durable
    if issued < min(limit, st.sent):
        yield 'H3', replace(st, released=st.released + (rows[issued],))
    if len(st.settled) < issued:
        yield 'settle', replace(st, settled=st.settled + (st.released[len(st.settled)],))
    if len(st.published) < len(st.settled):
        yield 'host handoff', replace(st, published=st.published + (st.settled[len(st.published)],))
    if st.staged_trim < len(st.settled) - 1:
        yield 'cursor', replace(st, staged_trim=len(st.settled) - 1)

    yield 'client crash', replace(st, sent=len(st.settled), released=st.settled)
    surviving = journal[:st.durable]
    trim = surviving[-1][1] if surviving else -1
    reopened = replace(st, journal=surviving, worker=None, staged_trim=trim, released=st.settled)
    yield 'reopen', reopened


def ordered(mutant='none'):
    first = Prefix()
    parent = {first: None}
    todo = deque([first])
    coverage = set()
    while todo:
        state = todo.popleft()
        if state.sent >= 2 and not state.journal:
            coverage.add('pipelined sends')
        if state.published == SERIAL:
            coverage.add('published full prefix')
        if len(state.journal) == R:
            coverage.add(('crash cut', state.durable))
            if state.journal[-1][1] >= 0:
                coverage.add('folded trim')
        try:
            for label, nxt in ordered_steps(state, mutant):
                if nxt not in parent:
                    parent[nxt] = (state, label)
                    todo.append(nxt)
        except AssertionError as error:
            trace = []
            while parent[state]:
                state, label = parent[state]
                trace.append(label)
            return len(parent), f'{" -> ".join(reversed(trace))}: {error}'
    required = {'pipelined sends', 'published full prefix', 'folded trim'}
    required.update(('crash cut', cut) for cut in range(R + 1))
    if required - coverage:
        raise ValueError(f'unreached ordered states: {required - coverage}')
    return len(parent), None


@dataclass(frozen=True)
class Writer:
    owner: int = 1
    slot: str = 'head'
    issued: int = 1
    send_owner: int = 1
    completed: tuple = ()
    credit: int = 0
    reset: bool = False
    fates: tuple = (0,)


def writer_steps(st, cut):
    if st.slot == 'head':
        yield replace(st, slot='staged')
    if st.owner == 1 and st.slot == cut:
        yield replace(st, owner=2)
    if st.slot == 'staged' and not (cut == 'staged' and st.owner == 1):
        yield replace(st, slot='writer' if st.send_owner == st.owner else 'revoked')
    if st.slot == 'writer' and cut == 'bounced' and st.owner == 1:
        yield replace(st, slot='bounced', reset=True)
    if st.reset and st.owner == 2:
        yield replace(st, slot='staged', reset=False)
    if st.slot in ('writer', 'revoked') and st.owner == 2:
        fates = st.fates + (1,) if st.slot == 'writer' and st.send_owner == st.owner else st.fates
        yield replace(st, slot='idle', completed=st.completed + (st.issued,),
                      credit=st.credit + 1, fates=fates)
    if st.slot == 'idle' and st.issued == 1 and st.credit:
        yield replace(st, slot='head', issued=2, send_owner=st.owner, credit=st.credit - 1)


def check_fence_writer():
    reports = []
    for cut in ('bounced', 'writer', 'staged'):
        todo = deque([Writer()])
        visited = set()
        terminals = set()
        while todo:
            st = todo.popleft()
            if st in visited:
                continue
            visited.add(st)
            assert st.credit == 1 + len(st.completed) - st.issued
            assert st.completed == tuple(range(1, len(st.completed) + 1))
            assert st.fates == ((0, 1) if 2 in st.completed else (0,))
            successors = list(writer_steps(st, cut))
            if not successors:
                terminals.add(st)
            todo.extend(successors)
        assert terminals and all(st.issued == 2 and st.completed == (1, 2)
                                 and st.credit == 1 for st in terminals), (cut, terminals)
        reports.append(f'[fence {cut}] states={len(visited)} passed')
    return reports


@dataclass(frozen=True)
class Mixed:
    stage: str = 'A'
    epoch: int = 1
    marked: bool = False
    body_sends: int = 0
    worker: int = 0
    applied: bool = False
    live_answer: str = ''
    fence_needed: bool = False
    owed: tuple = ()
    receipts: tuple = ()
    observed: tuple = ()
    handed: bool = False
    redelivered: bool = False
    z_saw_effect: bool | None = None


def mixed_steps(st):
    if st.stage == 'A':
        yield replace(st, stage='wait U', owed=(('A', 'ok'),))
    if st.stage == 'wait U' and st.receipts == (('A', 'ok'),):
        yield replace(st, stage='U', marked=True)
    if st.stage == 'U':
        if not st.body_sends and not st.fence_needed:
            yield replace(st, body_sends=1, worker=st.epoch)
            yield replace(st, body_sends=1, live_answer='deadline')
        if st.worker == st.epoch:
            yield replace(st, applied=True, worker=0, live_answer='ok')
        if st.live_answer and not st.fence_needed:
            yield replace(st, stage='wait Z', owed=(('U', st.live_answer),))
        if not st.fence_needed:
            yield replace(st, fence_needed=True, live_answer='')
        else:
            yield replace(st, epoch=st.epoch+1, worker=0, stage='wait Z', owed=(('U', 'unknown'),))
    if st.owed:
        fate = st.owed[0]
        if not st.handed:
            if len(st.observed) == len(st.receipts):
                yield replace(st, observed=st.observed+(fate,), handed=True)
            else:
                assert st.observed[-1] == fate
                yield replace(st, handed=True, redelivered=True)
        else:
            yield replace(st, handed=False)  # process cut before the receipt write
            yield replace(st, handed=False, owed=st.owed[1:], receipts=st.receipts+(fate,))
    if st.stage == 'wait Z' and len(st.receipts) == 2:
        yield replace(st, stage='Z', owed=(('Z', 'ok'),), z_saw_effect=st.applied)


def check_mixed():
    todo = deque([Mixed()])
    seen, terminal = set(), set()
    while todo:
        st = todo.popleft()
        if st in seen:
            continue
        seen.add(st)
        assert st.body_sends <= int(st.marked)
        assert st.receipts == st.observed[:len(st.receipts)]
        assert tuple(i for i, _ in st.observed) == ('A', 'U', 'Z')[:len(st.observed)]
        if st.stage == 'Z':
            assert not st.worker and st.z_saw_effect == st.applied
            u = st.receipts[1][1]
            if u == 'unknown':
                assert st.epoch > 1
            else:
                assert (u == 'ok') == st.applied
        following = list(mixed_steps(st))
        if not following:
            assert len(st.receipts) == 3
            terminal.add((st.receipts[1][1], st.z_saw_effect))
        todo.extend(following)
    assert terminal == {('deadline', False), ('ok', True), ('unknown', False), ('unknown', True)}
    assert any(st.redelivered and len(st.receipts) == 3 for st in seen)
    return f'[mixed queue] states={len(seen)} terminal cuts={len(terminal)} passed'


def check_ordered():
    reports = []
    for mutant in ('none', 'compare_after_duplicate', 'unchecked_join', 'release_before_sync'):
        count, counterexample = ordered(mutant)
        if (counterexample is None) != (mutant == 'none'):
            raise ValueError(f'ordered {mutant}: {counterexample or "no counterexample"}')
        reports.append(f'[ordered {mutant}] states={count} {counterexample or "passed"}')
    return reports


def main():
    rows, ok = [], True
    for c in CLIENTS:
        n, fails, hits = explore('none', c)
        want_fail = c == 'advance_on_refusal'
        laws = sorted({f.split(':')[0] for f in fails})
        good = (bool(fails) and laws == ['H']) if want_fail else not fails
        ok &= good
        rows.append('[S7 raw client %s] states=%d failures=%d %s%s' % (
            c, n, len(fails), 'laws=' + ','.join(laws) if fails else '', '' if good else '  UNEXPECTED'))
        rows.extend('    ' + f[:400] for f in fails[:1])
        rows.append('    answers reached: ' + ', '.join('%s %d' % kv for kv in sorted(hits.items())))
    for m in STORE_MUTANTS:
        caught = []
        for c in CLIENTS[:4]:
            n, fails, _ = explore(m, c)
            if fails:
                caught.append((c, fails[0]))
        ok &= bool(caught)
        rows.append('[%s] %s' % (m, ('CAUGHT under %s' % ', '.join(c for c, _ in caught)) if caught else 'NOT CAUGHT'))
        if caught:
            rows.append('    ' + caught[0][1][:400])
    rows.extend(check_ordered())
    rows.extend(check_fence_writer())
    rows.append(check_mixed())
    print('\n'.join(rows))
    return 0 if ok else 1


if __name__ == '__main__':
    sys.exit(main())


def export_obs(path):
    """Export counterexamples and 200 seeded maximal histories in the shared Obs vocabulary."""
    from export import export_store
    print('\n'.join(check_ordered()))
    return export_store(path)
