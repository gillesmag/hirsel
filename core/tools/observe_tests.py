#!/usr/bin/env python3
"""Observer tests use law fixtures adapted in this test's private manifest."""
import argparse
import json
import os
from pathlib import Path
import re
import shutil
import sys
import tempfile

from case_progress import Case
from runner_tests import CALLS, NATIVE_ONLY_CALLS, c_compiler, dir_for, evaluate, manifest
from std_native import ROOT
from store_tests import place_fixture


# OBSERVERS-SPEC §6 requires a client log. R1 also exercises startup,
# reserves and direct head requests outside the traced client session.
UNOBSERVED_CALLS = NATIVE_ONLY_CALLS | {
    'atomic_migration', 'drain_answers_once', 'duplicate_own_reply',
    'ready_after_activation', 'release_digest', 'serve_bounded_and_settled',
}
LIVE_CASES = (*(case for case in CALLS if case not in UNOBSERVED_CALLS), 'observe_early_then_late')
CLAUSES = ('J1', 'J2', 'J3', 'J4', 'J5', 'J6')
GRANT_CALL_COUNTS = {'bind_granted': 4, 'granted_copied': 2}
WIRE_ROOT_BYTES = 64 * 1024 * 1024
# The full Place fixture reserves 1,074,790,400 bytes for its Memory backing,
# plus the configured Place, publisher and session shares.
BIND_ROOT_BYTES = 1280 * 1024 * 1024


def replace(text, old, new):
    """Replace the one occurrence of old's tokens; layout between tokens may differ,
    including the canonical layout's optional trailing comma before a closer."""
    raw = re.findall(r'\w+|\S', old)
    tokens = [x for x, y in zip(raw, raw[1:] + ['']) if not (x == ',' and y and y in ')]}')]
    pattern = re.escape(tokens[0])
    for a, b in zip(tokens, tokens[1:]):
        words = re.match(r'\w', a[-1]) and re.match(r'\w', b[0])
        if b in ')]}' and a not in '([{':
            pattern += r'(?:\s*,)?'
        pattern += r'\s+' if words else r'\s*'
        pattern += re.escape(b)
    found = list(re.finditer(pattern, text))
    if len(found) != 1:
        raise ValueError(f'observe fixture seam changed: {old!r}')
    return text[:found[0].start()] + new + text[found[0].end():]


def without_tests(text):
    while match := re.search(r'@test\s+fn test_[^{]*\{', text):
        end, depth = match.end(), 1
        while depth:
            depth += (text[end] == '{') - (text[end] == '}')
            end += 1
        text = text[:match.start()] + text[end:]
    return text


def traced_calls(files, work):
    """Rewrite the whole runner_calls module, whichever files its manifest lists."""
    text = without_tests('\n'.join(Path(f).read_text() for f in files))
    text = replace(text, 'type Conn =', 'type Transport =')
    text = replace(text, 'Socket(wire_client.Conn, Task[Result[(), std.wsock.Error]], u64)',
                   'Socket(wire_client.Conn, Option[Task[Result[(), std.wsock.Error]]], u64)')
    text = replace(text, 'type Drive: send {', 'type Drive: send { out: Stdout, err: Stderr,')
    text = text.replace('let d = Drive(', 'let d = Drive(out: out, err: err, ')
    text = re.sub(r'(pub fn law_\w+\()', r'\1out: Stdout, err: Stderr, ', text)
    for name in ('served', 'served_on', 'served_on_with_place', 'served_expiring', 'bind_revoked_close'):
        text = replace(text, f'fn {name}(', f'fn {name}(out: Stdout, err: Stderr, ')
        text = re.sub(rf'(?<!fn )\b{name}\(', f'{name}(out, err, ', text)
    text = replace(text, 'let cn = Socket(take wire, take server, d.birth)',
                   'let mut cn = trace_conn(d, Socket(take wire, Some(take server), d.birth))')
    text = replace(text, 'Socket(take cn, take h, d.birth)\n}', 'trace_conn(d, Socket(take cn, Some(take h), d.birth))\n}')
    text = re.sub(r'Held\(runner\.fixture_owner\(d\.post, (\w+\(\w+\))\)\)',
                  r'trace_conn(d, Held(runner.fixture_owner(d.post, \1)))', text)
    text = text.replace('match cn {', 'match cn.link {')
    for name in ('ask', 'ask_slot'):
        text = replace(text, f'fn {name}(cn: Conn,', f'fn {name}(mut cn: Conn,')
        text = re.sub(rf'(?<![\w.]){name}\((\s*)(\w+),', rf'{name}(\1mut \2,', text)
    for name in ('stall', 'wrote'):
        text = replace(text, f'fn {name}(b: Conn,', f'fn {name}(mut b: Conn,')
        text = re.sub(rf'(?<![\w.]){name}\((\s*)b,', rf'{name}(\1mut b,', text)
    # The stall's direct repair replies are traced like down()'s.
    text = replace(text, '    let Socket(wire, _, _) = b else {\n        fail("repair: B needs a wire connection")\n    }',
                   '    let Socket(_, _, _) = b.link else {\n        fail("repair: B needs a wire connection")\n    }')
    text = replace(text, '        check_write(projected(wire_client.repair_write_reply(wire)), i)', '''        let reply = match b.link {
            Socket(wire, _, _) => projected(wire_client.repair_write_reply(wire)),
            _ => fail("repair: B needs a wire connection"),
        }
        trace_replies(b, reply)
        check_write(take reply, i)''')
    text = replace(text, 'fn put_at(w: Conn,', 'fn put_at(mut w: Conn,')
    text = re.sub(r'(?<![\w.])put_at\((\s*)w,', r'put_at(\1mut w,', text)
    text = re.sub(r'let (\w+)(: Conn)? = ((?:conn|conn_at|trace_conn)\()',
                  r'let mut \1\2 = \3', text)
    text = replace(text, '''    let stream: u32 = int.narrow(s)
    let ms: u32 = int.narrow(after / 1000000u64)
    match cn.link {
        Socket(wire, _, birth) => wire_client.send_call(wire, store.StreamId(t: birth, n: int.widen(stream)), p, method.slot, ms, take arg),
        _ => fail("calls: synthetic owner cannot call")
    }''', '''    let stream: u32 = int.narrow(s)
    let ms: u32 = int.narrow(after / 1000000u64)
    let birth = match cn.link {
        Socket(_, _, birth) => birth,
        _ => fail("calls: synthetic owner cannot call"),
    }
    trace_send(mut cn, store.StreamId(t: birth, n: int.widen(stream)), p, method.key, method.slot, take arg, ms, after)''')
    # Record all decoded batches, including malformed-frame probes and try_down.
    text = replace(text, '        Ok(take d) => take d,',
                   '        Ok(take d) => { trace_replies(cn, d); take d },')
    text = replace(text, 'fn try_down(cn: Conn) -> Result[runner.Down, ReceiveError] waits {\n    match cn.link {',
                   'fn try_down(cn: Conn) -> Result[runner.Down, ReceiveError] waits {\n    let got: Result[runner.Down, ReceiveError] = match cn.link {')
    text = replace(text, '        Held(owner) => runner.fixture_try_receive(owner),\n    }',
                   '        Held(owner) => runner.fixture_try_receive(owner),\n    }\n'
                   '    if let Ok(d) = got { trace_replies(cn, d) }\n    take got')
    text = replace(text, '    match take cn {\n        Socket(take wire, take s, _) => { let _ = wire_client.close(take wire); let _ = task.join(take s) },\n        Held(take owner) => runner.fixture_close(take owner),\n    }',
                   '    let _ = finish(take cn, 1000u64)')
    text = replace(text, '''    let Socket(take socket, take s, _) = take cn else {
        fail("session_charge: not a socket session")
    }
    let _ = wire_client.close(take socket)
    let ended = match task.join(take s) {
        Ok(Ok(())) => true,
        _ => false,
    }''', 'let ended = finish(take cn, 1000u64)')
    text = replace(text, '''    let Socket(take wire, take session, _) = take s0 else {
        fail("session_mismatch: expected a wire session")
    }
    want(wire_client.shut_code(wire) == Some(1008u16), "session_mismatch: expected Close 1008")
    let _ = wire_client.close(take wire)
    if let Ok(Ok(())) = task.join(take session) {} else {
        fail("session_mismatch: the session did not end")
    }''', '''    let shut = match s0.link {
        Socket(wire, _, _) => wire_client.shut_code(wire),
        _ => fail("session_mismatch: expected a wire session"),
    }
    want(shut == Some(1008u16), "session_mismatch: expected Close 1008")
    want(finish(take s0, 1008u64), "session_mismatch: the session did not end")''')
    text = replace(text, '''    wire_client.send_call(wire, store.StreamId(t: birth, n: 7u64), 0u64, wire_client.slot(requested, k_write()), 10000u32, u64_arg(5u64))
    let observed = match wire_client.next(wire) {
        Ok(Batch(_, _, _, _, done, _, _, _)) if list.len(done) == 1u64 => if done[0u64].stream == store.StreamId(t: birth, n: 7u64) && done[0u64].p == 0u64 {''', '''
    let mut cn = trace_conn(d, Socket(take wire, Some(take session), birth))
    ask(mut cn, d.clock, 7u64, 0u64, k_write(), u64_arg(5u64), LATER)
    let got = match cn.link {
        Socket(raw_wire, _, _) => wire_client.next(raw_wire),
        _ => fail("anonymous call needs a socket"),
    }
    let observed = match got {
        Ok(Batch(v, _, _, _, done, _, _, _)) if list.len(done) == 1u64 => if done[0u64].stream == store.StreamId(t: birth, n: 7u64) && done[0u64].p == 0u64 {
            trace_event(cn, Got(observe.Reply(conn: cn.id, stream: sid(7u64), p: 0u64,
                version: v, outcome: observe.from_runner(done[0u64].outcome), at: host.mono_ns(cn.clock))))''')
    text = replace(text, '''    let _ = wire_client.close(take wire)
    let _ = task.join(take session)
    (observed, take caller)''', '''    let _ = finish(take cn, 1000u64)
    (observed, take caller)''')
    text = replace(text, '''    // The minted offset is 40. Each call independently returns offset + input.
    for p in 0 .. 2u64 {
        wire_client.send_call(wire, wire.stream, p, 0u32, 10000u32, u64_arg(p + 1u64))
        let returned = match wire_client.next(wire) {
            Ok(Batch(_, _, _, _, done, _, _, _)) if list.len(done) == 1u64 && done[0u64].p == p => match done[0u64].outcome {
                Returned(raw) => match std.codec.decode(std.codec.of_u64(), raw) {
                    Ok(value) => value == 41u64 + p,
                    _ => false,
                },
                _ => false,
            },
            _ => false,
        }
        want(returned, "wire granted: each call receives a minted grant")
    }
    let _ = wire_client.close(take wire)
    let _ = task.join(take session)''', '''    // The minted offset is 40. Each call independently returns offset + input.
    let birth = wire.stream.t
    let mut cn = trace_conn(d, Socket(take wire, Some(take session), birth))
    let key = key_of(code.identity(code.describe(stamp_wire)), std.codec.of_u64(), std.codec.of_u64(), None)
    for p in 0u64 .. 2u64 {
        let returned = match traced_call(mut cn, requested, p, key, u64_arg(p + 1u64), 10000u32) {
            Returned(raw) => match std.codec.decode(std.codec.of_u64(), raw) {
                Ok(value) => value == 41u64 + p,
                _ => false,
            },
            _ => false,
        }
        want(returned, "wire granted: each call receives a minted grant")
    }
    want(finish(take cn, 1000u64), "wire granted: session closes")''')
    text = replace(text, '''let put_entry = fixture.transact_entry(write)
    let arm_entry = fixture.transact_entry(arm_probe)
    let probe_entry = fixture.granted_entry(probed)''', '''let probe_keys = result.unwrap(fixture.entry_keys(probe_place))
    let arm_key = key_of(code.identity(code.describe(arm_probe)), std.codec.of_u64(), reply(), Some(Recovered))
    let probe_codec: std.codec.Codec[ProbeReply] = std.codec.of()
    let probe_key = key_of(code.identity(code.describe(probed)), std.codec.of_u64(), probe_codec, None)''')
    text = replace(text, '''let mut c = result.unwrap(fixture.client(wired, client.worker_cost(SocketWorkers), Some(fixture.token(b"\\x02")), 5000u64))
    let welcome = fixture.bound_caller(c)''', '''let wire = result.unwrap(fixture.connect(wired, client.worker_cost(SocketWorkers), Some(fixture.token(b"\\x02")), 5000u64))
    let welcome: runner.Caller = clone(wire.caller)
    let mut c = trace_fixture(out, err, clock, take wire)''')
    text = replace(text, '''let pure = match result.unwrap(fixture.call(mut c, put_entry, 5u64, 2000u32)).answer {
        Returned(Ok(_)) => quiet(reports),
        _ => false
    }''', '''let pure = match ok_value(traced_call(mut c, probe_keys, 0u64, k_write(), u64_arg(5u64), 2000u32)) {
        Some(_) => quiet(reports),
        None => false,
    }''')
    text = replace(text, '''let armed = match result.unwrap(fixture.call(mut c, arm_entry, 3u64, 2000u32)).answer {
        Returned(Ok(_)) => true,
        _ => false
    }''', '''let armed = match ok_value(traced_call(mut c, probe_keys, 1u64, arm_key, u64_arg(3u64), 2000u32)) {
        Some(_) => true,
        None => false,
    }''')
    text = replace(text, '''let called = match result.unwrap(fixture.call(mut c, probe_entry, 0u64, 2000u32)).answer {
        Returned(r) => r.seed == 7u64 && r.kind == 1u64 && r.serial == 1u64 && r.caller.issuer == 2u8 && r.caller.subject == b"\\x02",
        _ => false,
    }''', '''let called = match traced_call(mut c, probe_keys, 2u64, probe_key, u64_arg(0u64), 2000u32) {
        Returned(raw) => match std.codec.decode(probe_codec, raw) {
            Ok(r) => r.seed == 7u64 && r.kind == 1u64 && r.serial == 1u64 && r.caller.issuer == 2u8 && r.caller.subject == b"\\x02",
            _ => false,
        },
        _ => false,
    }''')
    text = replace(text, '''let probe_keys = result.unwrap(fixture.entry_keys(probe_place))
    let address''', 'let address')
    text = replace(text, 'fixture.close(take c)\n    let stopped = match fixture.end(take wired',
                   'want(finish(take c, 1000u64), "bind granted: wired session closes")\n    let stopped = match fixture.end(take wired')
    text = replace(text, 'let mut d = result.unwrap(fixture.client(bare, client.worker_cost(SocketWorkers), Some(fixture.token(b"\\x02")), 5000u64))',
                   'let mut d = trace_fixture(out, err, clock, result.unwrap(fixture.connect(bare, client.worker_cost(SocketWorkers), Some(fixture.token(b"\\x02")), 5000u64)))')
    text = replace(text, '''let refused = match result.unwrap(fixture.call(mut d, probe_entry, 0u64, 2000u32)).answer {
        Refused(NotAllowed) => quiet(reports),
        _ => false
    }''', '''let refused = match traced_call(mut d, probe_keys, 0u64, probe_key, u64_arg(0u64), 2000u32) {
        Refused(NotAllowed) => quiet(reports),
        _ => false,
    }''')
    text = replace(text, 'fixture.close(take d)\n    let bare_stopped',
                   'want(finish(take d, 1000u64), "bind granted: bare session closes")\n    let bare_stopped')
    text = replace(text, 'hang(Socket(take wire, take session, d.birth))',
                   'hang(trace_conn(d, Socket(take wire, Some(take session), d.birth)))')
    text = replace(text, '''let (out, outs): (Sender[u64], Receiver[u64]) = channel.new(4u64)
    let first = spawn_call(tasks, net, clock, random, address, out)
    let second = spawn_call(tasks, net, clock, random, address, out)''', '''let (answers, outs): (Sender[u64], Receiver[u64]) = channel.new(4u64)
    let first = spawn_call(tasks, net, clock, random, address, answers)
    let second = spawn_call(tasks, net, clock, random, address, answers)''')
    text += '''
type Conn { id: u64, clock: Clock, out: Stdout, err: Stderr, log: Log[observe.Obs], digests: Map[Bytes, Bytes], link: Transport }

fn trace_conn(d: Drive, take link: Transport) -> Conn waits {
    open_trace(d.out, d.err, d.clock, take link)
}

fn open_trace(out: Stdout, err: Stderr, clock: Clock, take link: Transport) -> Conn waits {
    let entries: Log[observe.Obs] = log.new()
    let id = host.mono_ns(clock)
    emit(out, Opened(id))
    Conn(id: id, clock: clock, out: out, err: err,
        log: take entries, digests: map.new(), link: take link)
}

fn trace_replies(cn: Conn, d: runner.Down) -> () waits {
    if let Batched(b) = d {
        if b.version != NEVER {
            for t in b.outcomes {
                trace_event(cn, Got(observe.Reply(conn: cn.id, stream: observe.own(t.stream), p: t.p,
                    version: b.version, outcome: observe.from_runner(t.outcome), at: host.mono_ns(cn.clock))))
            }
        }
    }
}

fn finish(take cn: Conn, code: u64) -> bool waits {
    let Conn(id: id, clock: clock, out: out, err: err, log: take entries, digests: _, link: take link) = take cn
    let ended = match take link {
        Socket(take wire, take session, _) => {
            let closed = wire_client.close(take wire)
            match take session {
                Some(take running) => match task.join(take running) { Ok(Ok(())) => true, _ => false },
                None => closed,
            }
        },
        Held(take owner) => { runner.fixture_close(take owner); true },
    }
    if !ended { return false }
    let at = host.mono_ns(clock)
    emit(out, Closed(observe.Close(conn: id, code: code, at: at)))
    observe.write_wire_verdicts(err, log.finish(take entries), Closed(observe.Close(conn: id, code: code, at: at)))
    true
}

pub fn law_observe_early_then_late(out: Stdout, err: Stderr, c: Clock, tasks: Tasks, n: Net, r: Random) -> bool waits {
    // Keep calls pending while still answering the stream-time read in Hello.
    let (head, from) = calls_inbox()
    let (held, inbox) = calls_inbox()
    let mut holder = task.spawn(tasks, bytes 65536u64, Holding(from: take from, hold: take held, clock: c), holding)
    let mail = result.unwrap(runner.mailbox(64u64, RowsOnly))
    let d = Drive(out: out, err: err, head: take head, post: runner.post(mail), clock: c,
        tasks: tasks, net: n, sockets: HostSockets, random: r,
        token: ingress_fixture.credential(r), accepted: None, birth: host.wall_ms(c))
    let mut cn = conn(d, 1u64)
    ask(mut cn, d.clock, 0u64, 0u64, k_write(), u64_arg(1u64), 2000000u64)
    ask(mut cn, d.clock, 0u64, 0u64, k_write(), u64_arg(1u64), 50000000u64)
    // A request sent after the first deadline supplies an ordered reply marker.
    host.sleep_until(d.clock, host.mono_ns(d.clock) + 10000000u64)
    ask(mut cn, d.clock, 1u64, 0u64, k_write(), u64_arg(2u64), 0u64)
    let _ = frame(cn)
    let _ = frame(cn)
    hang(take cn)
    task.cancel(mut holder)
    let _ = task.join(take holder)
    !empty(inbox)
}

fn emit(out: Stdout, e: observe.Obs) -> () waits {
    let c: std.codec.Codec[observe.Obs] = std.codec.of()
    let mut b: Bytes = list.new()
    result.unwrap(std.codec.encode(c, mut b, e))
    result.unwrap(stdout.write_bytes(out, b))
}

fn trace_event(cn: Conn, take e: observe.Obs) -> () waits {
    emit(cn.out, e)
    log.append(cn.log, take e)
}

// Memoize the pure hash by its complete byte inputs, not the slot or deadline.
fn send_digest(mut cn: Conn, key: Bytes, arg: Bytes) -> Bytes {
    let mut cache_key: Bytes = list.new()
    std.codec.put_u64(mut cache_key, list.len(key))
    list.append(mut cache_key, key)
    std.codec.put_u64(mut cache_key, list.len(arg))
    list.append(mut cache_key, arg)
    if let Some(d) = map.get(cn.digests, cache_key) { return clone(d) }
    let d = observe_fixture.digest(key, arg)
    map.insert(mut cn.digests, take cache_key, clone(d))
    d
}

fn trace_fixture(out: Stdout, err: Stderr, clock: Clock, take wire: wire_client.Conn) -> Conn waits {
    let birth = wire.stream.t
    open_trace(out, err, clock, Socket(take wire, None, birth))
}

fn trace_send(mut cn: Conn, stream: store.StreamId, p: u64, key: Bytes, slot: u32, take arg: Bytes, ms: u32, after: u64) -> () waits {
    let digest = send_digest(mut cn, key, arg)
    let at = host.mono_ns(cn.clock)
    trace_event(cn, Sent(observe.Send(conn: cn.id, stream: sid(stream.n), p: p, digest: take digest, deadline: at + after, at: at)))
    match cn.link {
        Socket(wire, _, _) => wire_client.send_call(wire, stream, p, slot, ms, take arg),
        _ => fail("calls: synthetic owner cannot call"),
    }
}

fn traced_call(mut cn: Conn, offered: List[Bytes], p: u64, key: Bytes, take arg: Bytes, ms: u32) -> runner.Outcome waits {
    let stream: store.StreamId = match cn.link {
        Socket(wire, _, _) => clone(wire.stream),
        _ => fail("calls: synthetic owner cannot call"),
    }
    let widened: u64 = int.widen(ms)
    trace_send(mut cn, stream, p, key, wire_client.slot(offered, key), take arg, ms, widened * 1000000u64)
    let Got(version: _, stream: take got_stream, p: got_p, outcome: take outcome) = frame(cn)
    want(got_p == p && got_stream == sid(stream.n), "calls: answer names its send")
    outcome
}
'''
    path = work / 'runner_calls.hirsel'
    path.write_text(text)
    return path


class CallEvaluator:
    """Wire laws run natively; pure observers and model fixtures use the evaluator."""
    def __init__(self, args, root, work):
        self.args, self.root, self.work = args, root, work
        self.binaries = {}
        self.cc = c_compiler(args)

    def __call__(self, inputs_path, definition):
        if not definition.startswith('runner@1/runner_calls/'):
            return evaluate(self.args.evaluator, inputs_path, definition)
        with Case(f'{definition} [{inputs_path.stem}]', 'cranelift') as progress:
            return self.native(inputs_path, definition, progress)

    def native(self, inputs_path, definition, progress):
        law = definition.rsplit('/', 1)[1]
        binding = law == 'law_bind_granted'
        root_limit = BIND_ROOT_BYTES if binding else WIRE_ROOT_BYTES
        cache_key = (inputs_path, root_limit)
        if cache_key not in self.binaries:
            m = json.loads(inputs_path.read_text())
            sources = m['packages'][-1]['sources']
            source = Path(next(s['file'] for s in sources if s['modules'] == ['runner_calls']))
            dispatch = ['pub fn main(out: Stdout, err: Stderr, c: Clock, r: Random, tasks: Tasks, n: Net, d: Dir, t: Telemetry, argv: Args) -> Result[(), Exit] waits {',
                        '    let name = option.unwrap(args.get(argv, 0))', '    let good = false']
            names = dict(Stdout='out', Stderr='err', Clock='c', Random='r', Tasks='tasks', Net='n', Dir='d', Telemetry='t')
            names['runner.WireSockets'] = 'HostSockets'
            selected_cases = {f'law_{case}' for case in (self.args.case or LIVE_CASES)}
            for name, parameters in re.findall(r'pub fn (law_\w+)\(([^)]*)\)', source.read_text()):
                if name not in selected_cases or (name == 'law_bind_granted') != binding:
                    continue
                arguments = ', '.join(names[p.split(':')[1].strip()] for p in parameters.split(',') if p.strip())
                dispatch.append(f'        || (name == "{name}" && runner_calls.{name}({arguments}))')
            dispatch += [ '    if good { Ok(()) } else { Error(Exit(status: 1)) }', '}']
            suffix = '-bind-entry.hirsel' if binding else '-entry.hirsel'
            entry = self.work / (inputs_path.stem + suffix)
            entry.write_text('\n'.join(dispatch) + '\n')
            sources.append(dict(file=str(entry), modules=['observe_entry'], signatures=False))
            pkg_dir = entry.with_suffix('.pkg')
            if pkg_dir.exists():
                shutil.rmtree(pkg_dir)
            package = place_fixture(pkg_dir, m, 'runner@1/observe_entry/main', exports=[])
            binary = entry.with_suffix('')
            store = self.work / 'native-store'
            command = [str(self.args.compiler.resolve()), 'build', *package,
                       '--source-core', '--source-std', '--backend', 'cranelift',
                       '--runtime', str(self.args.runtime.resolve()), '--cc', str(self.cc),
                       '--store', str(store), '--set', f'build.root_limit={root_limit}',
                       '-o', str(binary),
                       '--grant', 'Stdout', '--grant', 'Stderr', '--grant', 'Clock', '--grant', 'Random', '--grant', 'Tasks',
                       '--grant', 'Telemetry',
                       '--grant', 'Net=Listen 127.0.0.0/8 0-65535;Connect 127.0.0.0/8 0-65535',
                       '--dir', str(dir_for(store))]
            built = progress.run(command, capture_output=True, text=True)
            if built.returncode:
                return None, dict(error=built.stderr, command=command)
            self.binaries[cache_key] = binary
        run = progress.run([str(self.binaries[cache_key]), law], capture_output=True)
        return (1 if run.returncode == 0 else 0 if run.returncode == 1 else None,
                dict(outcome=dict(kind='returned' if run.returncode in (0, 1) else 'failed'),
                     stdout=list(run.stdout), stderr=list(run.stderr) if run.returncode in (0, 1) else [],
                     status=run.returncode, diagnostic=run.stderr.hex() if run.returncode not in (0, 1) else ''))


class Codec:
    """The fixed-width std.codec representation, not a second observer."""
    def __init__(self, data):
        self.data = bytes(data)
        self.at = 0

    def uint(self, size=8):
        end = self.at + size
        if end > len(self.data):
            raise ValueError('truncated observer codec')
        value = int.from_bytes(self.data[self.at:end], 'little')
        self.at = end
        return value

    def blob(self):
        n = self.uint(4)
        return [self.uint(1) for _ in range(n)]

    def string(self):
        return bytes(self.blob()).decode('utf-8')

    def outcome(self):
        tag = self.uint(4)
        name = ('Returned', 'Failed', 'Refused', 'Abandoned', 'InDoubt')[tag]
        payload = []
        if tag == 0:
            payload = self.blob()
        if tag in (1, 2):
            inner = self.uint(4)
            payload = [inner]
            if (tag, inner) in ((1, 0), (2, 1)):
                payload += [self.uint(4)]
                if tag == 2:
                    payload += [self.uint()]
            elif (tag, inner) in ((1, 1), (2, 4)):
                payload += [self.uint(), self.uint()]
            elif (tag, inner) in ((1, 2), (2, 8)):
                payload += [self.uint()]
        return dict(kind=name, payload=payload)

    def events(self):
        events = []
        while self.at < len(self.data):
            tag = self.uint(4)
            e = dict(kind=('Sent', 'Got', 'Closed', 'Ran', 'Pos', 'Task', 'Tx', 'Rx', 'Opened')[tag])
            if tag in (0, 1):
                e.update(conn=self.uint(), stream=self.blob(), p=self.uint())
                if tag == 0:
                    e.update(digest=self.blob(), deadline=self.uint(), at=self.uint())
                else:
                    e.update(version=self.uint(), outcome=self.outcome(), at=self.uint())
            elif tag == 2:
                e.update(conn=self.uint(), code=self.uint(), at=self.uint())
            elif tag == 3:
                e.update(stream=self.blob(), p=self.uint(), digest=self.blob(), version=self.uint())
            elif tag == 4:
                e.update(stream=self.blob(), latest=self.uint(), state=self.uint(4), digest=self.blob())
            elif tag == 5:
                e.update(event=self.uint(4), task=self.uint(), object=self.uint(), value=self.uint())
            elif tag == 8:
                e.update(conn=self.uint())
            else:
                e.update(conn=self.uint(), frame=self.blob())
            events.append(e)
        return events

    def verdicts(self, clauses=CLAUSES):
        results = []
        n = self.uint(4)
        if n != len(clauses):
            raise ValueError(f'expected {len(clauses)} clause verdicts, got {n}')
        for clause in clauses:
            tag = self.uint(4)
            v = dict(clause=clause, status=('Held', 'Vacuous', 'Failed', 'Incomplete', 'Unavailable')[tag])
            if tag == 0:
                v['hits'] = self.uint()
            elif tag == 2:
                name = self.string()
                if name != clause:
                    raise ValueError(f'clause mismatch: {clause}, {name}')
                v.update(key=self.blob(), start=self.uint(), end=self.uint())
            elif tag == 3:
                v['pending'] = self.uint()
            elif tag == 4:
                v['needs'] = self.string()
            results.append(v)
        return results

    def assessments(self):
        results = []
        while self.at < len(self.data):
            conn = self.uint()
            results += [dict(v, conn=conn) for v in self.verdicts()]
        return results


def shown_key(raw):
    if not raw:
        return '(no key)'
    codec = Codec(raw)
    conn, stream, p = codec.uint(), codec.blob(), codec.uint()
    name = str(int.from_bytes(bytes(stream), 'little')) if len(stream) == 8 else bytes(stream).hex()
    return f'(conn {conn}, s{name}, p{p})'


def trace(report, *, live=False):
    events = Codec(report.get('stdout', [])).events()
    opens = [e['conn'] for e in events if e['kind'] == ('Opened' if live else 'Sent')]
    closes = [e['conn'] for e in events if e['kind'] == 'Closed']
    opened, closed = set(opens), set(closes)
    complete = report.get('outcome', {}).get('kind') == 'returned' and opened <= closed
    if live:
        complete = (complete and bool(opened) and opened == closed
                    and len(opens) == len(closes) == len(opened)
                    and all(e['conn'] in opened for e in events if e['kind'] in ('Sent', 'Got')))
    sends = [e for e in events if e['kind'] == 'Sent']
    return dict(header=dict(has_clock=True,
                            has_digest=bool(sends) and all(len(e['digest']) == 32 for e in sends),
                            has_ran=any(e['kind'] == 'Ran' for e in events),
                            complete=complete), obs=events)


def live_evidence(case, t, verdicts):
    opened = {e['conn'] for e in t['obs'] if e['kind'] == 'Opened'}
    assessed = {v['conn'] for v in verdicts}
    complete = (t['header']['complete'] and opened == assessed
                and len(verdicts) == len(opened) * len(CLAUSES))
    if not complete or any(v['status'] in ('Failed', 'Incomplete') for v in verdicts):
        return False
    if case in GRANT_CALL_COUNTS:
        # J2 counts replies and J3 counts sends. Require every call in the law
        # to reach the oracle, including the refused call in bind_granted.
        return all(sum(v['hits'] for v in verdicts if v['clause'] == c and v['status'] == 'Held')
                   == GRANT_CALL_COUNTS[case] for c in ('J2', 'J3'))
    held = {v['clause'] for v in verdicts if v['status'] == 'Held' and v['hits'] > 0}
    return case != 'calls_two_streams' or {'J2', 'J3'} <= held


def observed_manifest(root, work):
    path = manifest(root, work, 'observe-inputs')
    m = json.loads(path.read_text())
    sources = m['packages'][-1]['sources']
    calls = [s for s in sources if s['modules'] == ['runner_calls']]
    calls[0]['file'] = str(traced_calls([s['file'] for s in calls if Path(s['file']).name != 'client-corpus.hirsel'], work))
    sources[:] = [s for s in sources if s['modules'] != ['runner_calls'] or s is calls[0]]
    http = next(s for s in sources if Path(s['file']).name == 'runner-http-laws.hirsel')
    traced_http = without_tests(Path(http['file']).read_text())
    traced_http = replace(traced_http, 'pub fn law_j2_binding(',
                          'pub fn law_j2_binding(out: Stdout, err: Stderr, ')
    for name in ('law_granted_copied', 'law_bind_granted'):
        traced_http = replace(traced_http, f'runner_calls.{name}(', f'runner_calls.{name}(out, err, ')
    http_source = work / 'runner-http-laws.hirsel'
    http_source.write_text(traced_http)
    http['file'] = str(http_source)
    path.write_text(json.dumps(m))
    return path


JOIN_CASES = ('CrossSession', 'AfterAbandoned', 'AfterAbandonedSame')


def join_manifest(root, work, name):
    source = work / (name + '-joins.hirsel')
    source.write_text('\n'.join(
        f'pub fn law_{case}(out: Stdout, err: Stderr, clock: Clock, random: Random, tasks: Tasks, net: Net, trace_sink: Telemetry) -> bool waits {{\n'
        f'    observe_drive.run_join(out, err, clock, random, tasks, net, {case}, trace_sink)\n}}\n'
        for case in JOIN_CASES))
    return manifest(root, work, name, extra=[(source, 'observe_joins')])


def identity_cases(root, evaluator, work, artifacts, coverage, unavailable):
    rows, bodies = [], 0
    selected = join_manifest(root, work, 'identity')
    for case in JOIN_CASES:
        value, report = evaluate(evaluator, selected, 'runner@1/observe_joins/law_' + case)
        bodies += bool(report.get('outcome'))
        t = trace(report)
        t['header'].update(has_digest=True, has_ran=True)
        codec = Codec(report.get('stderr', []))
        verdicts = codec.verdicts() if value == 1 else []
        failed = [v for v in verdicts if v['status'] == 'Failed']
        required = ('J1', 'J6') if case == 'CrossSession' else ('J1', 'J4', 'J5') if case == 'AfterAbandoned' else ('J1', 'J5')
        good = (value == 1 and t['header']['complete'] and codec.at == len(codec.data)
                and not failed and all(any(v['clause'] == c and v['status'] == 'Held' for v in verdicts)
                                       for c in required))
        for v in verdicts:
            if v['status'] == 'Held':
                coverage[v['clause']] += v['hits']
            elif v['status'] == 'Unavailable':
                unavailable.add((v['clause'], v['needs']))
        if not good:
            (artifacts / (case + '.obs')).write_text(json.dumps(t, indent=2) + '\n')
            (artifacts / (case + '.log')).write_text(json.dumps(report, indent=2) + '\n')
        print(f'OBSERVE identity={case} events={len(t["obs"])} required={",".join(required)} passed={good}', flush=True)
        rows.append(good)

    return rows, bodies


def deadline_timing(root, evaluator, work, artifacts, coverage):
    source = work / 'deadline-timing.hirsel'
    source.write_text('pub fn law_timing(out: Stdout, err: Stderr, c: Clock, r: Random, tasks: Tasks, net: Net) -> bool waits {\n'
                      '    observe_drive.deadline_join(out, err, c, r, tasks, net)\n}\n')
    selected = manifest(root, work, source.stem, extra=[(source, 'observe_timing')])
    value, report = evaluate(evaluator, selected, 'runner@1/observe_timing/law_timing')
    verdicts = Codec(report.get('stderr', [])).verdicts() if value == 1 else []
    good = value == 1 and any(v['clause'] == 'J5' and v['status'] == 'Held' for v in verdicts)
    for v in verdicts:
        if v['status'] == 'Held':
            coverage[v['clause']] += v['hits']
    if not good:
        (artifacts / (source.stem + '.log')).write_text(json.dumps(report, indent=2) + '\n')
    print(f'OBSERVE J5=virtual-timing expected=Held passed={good}', flush=True)
    return good, bool(report.get('outcome'))


def trace_source(t, name, observer):
    """Construct a test entry from live observations, never a .obs artifact."""
    observer_module = {'joins': 'observe', 'wire_joins': 'observe', 'session': 'observe_session'}.get(observer, observer)
    clauses = (CLAUSES if observer in ('joins', 'wire_joins') else ('V',) if observer == 'versions'
               else ('W3', 'W4', 'W5') if observer == 'session' else ('H', 'I', 'M', 'HU', 'AH2'))
    blobs = {}

    def blob(value):
        key = tuple(value)
        if key not in blobs:
            blobs[key] = name + '_b' + str(len(blobs))
        return blobs[key] + '()'

    def outcome(o):
        kind, p = o['kind'], o.get('payload', [])
        if kind == 'Returned':
            return 'ObsReturned(' + blob(p) + ')'
        if kind == 'Failed':
            payload = (f'Raised({p[1]}u32)' if p[0] == 0 else
                       f'OutOfBytes(runner.Room(requested: {p[1]}u64, available: {p[2]}u64))' if p[0] == 1 else
                       f'OutOfTime({p[1]}u64)' if p[0] == 2 else 'Gone')
            return f'ObsFailed({payload})'
        if kind == 'Refused':
            if p[0] == 8:
                return f'ObsRefused(ObsStreamFuture({p[1]}u64))'
            payload = ('NoEntry' if p[0] == 0 else
                       f'Malformed(runner.Bad(kind: {p[1]}u32, at: {p[2]}u64))' if p[0] == 1 else
                       'Overloaded' if p[0] == 2 else 'Deadline' if p[0] == 3 else
                       f'Budget(runner.Room(requested: {p[1]}u64, available: {p[2]}u64))' if p[0] == 4 else 'NotAllowed' if p[0] == 5 else 'RequestMismatch' if p[0] == 6 else 'HistoryUnavailable')
            return f'ObsRefused(Obs{payload})'
        return 'Obs' + kind

    lines = [f'fn {name}(out: Stdout) -> bool waits {{', f'    let mut s = {observer_module}.wire_state()' if observer == 'wire_joins' else f'    let mut s = {observer_module}.state()']
    for e in t['obs']:
        kind = e['kind']
        if kind == 'Sent':
            value = f'Sent(observe.Send(conn: {e["conn"]}u64, stream: {blob(e["stream"])}, p: {e["p"]}u64, digest: {blob(e["digest"])}, deadline: {e["deadline"]}u64, at: {e["at"]}u64))'
        elif kind == 'Got':
            value = f'Got(observe.Reply(conn: {e["conn"]}u64, stream: {blob(e["stream"])}, p: {e["p"]}u64, version: {e["version"]}u64, outcome: {outcome(e["outcome"])}, at: {e["at"]}u64))'
        elif kind == 'Closed':
            value = f'Closed(observe.Close(conn: {e["conn"]}u64, code: {e["code"]}u64, at: {e["at"]}u64))'
        elif kind == 'Ran':
            value = f'Ran(observe.Run(stream: {blob(e["stream"])}, p: {e["p"]}u64, digest: {blob(e["digest"])}, version: {e["version"]}u64))'
        elif kind == 'Pos':
            value = f'Pos(observe.Position(stream: {blob(e["stream"])}, latest: {e["latest"]}u64, state: {e["state"]}u32, digest: {blob(e["digest"])}))'
        elif kind == 'Task':
            value = f'Task(observe.TaskEvent(kind: {e["event"]}u32, task: {e["task"]}u64, object: {e["object"]}u64, value: {e["value"]}u64))'
        elif kind == 'Opened':
            value = f'Opened({e["conn"]}u64)'
        elif kind in ('Tx', 'Rx'):
            value = f'{kind}(observe.Wire(conn: {e["conn"]}u64, frame: {blob(e["frame"])}))'
        else:
            raise ValueError(f'unsupported trace observation {kind}')
        lines.append(f'    {observer_module}.step(mut s, {value})')
    fields = ', '.join(f'{k}: {str(v).lower()}' for k, v in t['header'].items())
    lines += [f'    let h = observe.Header({fields})', f'    let v = {observer_module}.finish(s, h)',
              '    let c: std.codec.Codec[List[observe.Verdict]] = std.codec.of()',
              '    let mut b: Bytes = list.new()', '    result.unwrap(std.codec.encode(c, mut b, v))',
              '    result.unwrap(stdout.write_bytes(out, b))', '    true', '}']
    for data, fn in blobs.items():
        lines += [f'fn {fn}() -> Bytes {{', '    let mut b: Bytes = list.new()']
        lines += [f'    list.push(mut b, {x}u8)' for x in data]
        lines += ['    b', '}']
    return '\n'.join(lines) + '\n', clauses


def check_traces(evaluator, root, work, plans, name):
    sources, selections = [], []
    main = ['pub fn check(out: Stdout) -> bool waits {']
    for index, (observer, t) in enumerate(plans):
        function = 'case_' + str(index)
        text, clauses = trace_source(t, function, observer)
        sources.append(text)
        selections.append(clauses)
        main.append(f'    if !{function}(out) {{ return false }}')
    main += ['    true', '}']
    source = work / (name + '.hirsel')
    source.write_text('\n'.join(sources + main) + '\n')
    m = manifest(root, work, name, extra=[(source, 'observe_input')])
    value, report = evaluate(evaluator, m, 'runner@1/observe_input/check')
    if value != 1:
        (work / (name + '-error.json')).write_text(json.dumps(report, indent=2) + '\n')
        raise ValueError(f'observer evaluation failed; see {work / (name + "-error.json")}: {report.get("error", report.get("outcome"))}')
    codec = Codec(report['stdout'])
    results = [codec.verdicts(clauses) for clauses in selections]
    if codec.at != len(codec.data):
        raise ValueError('trailing verdict bytes')
    return results


def check_trace(evaluator, root, work, t, name, observer='joins'):
    return check_traces(evaluator, root, work, [(observer, t)], name)[0]


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('--root', type=Path, default=ROOT)
    p.add_argument('--evaluator', type=Path, required=True)
    p.add_argument('--compiler', type=Path, required=True)
    p.add_argument('--runtime', type=Path, default=os.environ.get('HIRSEL_CORE_RT_ARCHIVE'))
    p.add_argument('--cc', type=Path)
    p.add_argument('--case', action='append', choices=LIVE_CASES)
    p.add_argument('--identity-only', action='store_true', help='run the identity fixtures')
    p.add_argument('--artifacts', type=Path, default=Path('buck-out/observe'))
    p.add_argument('--test-threads', type=int, choices=[1], default=1)
    args = p.parse_args()
    root, evaluator = args.root.resolve(), args.evaluator.resolve()
    sys.path.insert(0, str(root / 'core/programs/runner/observe/models'))
    import handoffs
    args.artifacts.mkdir(parents=True, exist_ok=True)
    rows = []
    bodies = 0
    coverage = dict.fromkeys(CLAUSES, 0)
    unavailable = set()
    inventories = {}
    with tempfile.TemporaryDirectory(prefix='hirsel-observe-') as tmp:
        work = Path(tmp)
        calls = CallEvaluator(args, root, work)
        m = observed_manifest(root, work) if not args.identity_only else manifest(root, work, 'identity-inputs')
        cases = () if args.identity_only else (args.case or LIVE_CASES)
        for case in cases:
            value, report = calls(m, 'runner@1/runner_calls/law_' + case)
            bodies += bool(report.get('outcome'))
            try:
                t = trace(report, live=True)
                verdicts = Codec(report.get('stderr', [])).assessments()
            except (ValueError, IndexError) as error:
                report['decode_error'] = str(error)
                (args.artifacts / (case + '.log')).write_text(json.dumps(report, indent=2) + '\n')
                print(f'OBSERVE case={case} passed=False decode={error}', flush=True)
                rows.append(False)
                continue
            handoffs.record_visible(t, inventories)
            failures = [v for v in verdicts if v['status'] == 'Failed']
            for v in verdicts:
                if v['status'] == 'Held':
                    coverage[v['clause']] += v['hits']
                elif v['status'] == 'Unavailable':
                    unavailable.add((v['clause'], v['needs']))
                elif v['status'] == 'Incomplete':
                    print(f'OBSERVER joins INCOMPLETE pending={v["clause"]}[{v["pending"]}] case={case}', flush=True)
            good = value == 1 and live_evidence(case, t, verdicts)
            for v in failures:
                indices = [i for i, e in enumerate(t['obs']) if e.get('conn') == v['conn']] if 'conn' in v else []
                start, end = (indices[v[k]] if v[k] < len(indices) else v[k] for k in ('start', 'end'))
                print(f'OBSERVER joins FAILED clause={v["clause"]} key={shown_key(v["key"])} obs #{start}..#{end} case={case} trace={args.artifacts / (case + ".obs")}', flush=True)
            if not good:
                (args.artifacts / (case + '.obs')).write_text(json.dumps(t, indent=2) + '\n')
                (args.artifacts / (case + '.log')).write_text(json.dumps(report, indent=2) + '\n')
            print(f'OBSERVE case={case} trace={len(t["obs"])} complete={t["header"]["complete"]} passed={good}', flush=True)
            rows.append(good)
        if not args.identity_only and not args.case:
            timing_good, timing_bodies = deadline_timing(root, evaluator, work, args.artifacts, coverage)
            rows.append(timing_good)
            bodies += timing_bodies
        fixtures = () if args.identity_only or args.case else ('observe/law_prefix', 'observe/law_second_reply', 'observe/law_complete_missing',
                     'observe/law_closed', 'observe/law_deadline_order', 'observe/law_refusal_order',
                     'observe/law_missing_clock', 'observe_fixture/law_record')
        for case in fixtures:
            value, report = evaluate(evaluator, m, 'runner@1/' + case)
            bodies += bool(report.get('outcome'))
            good = value == 1
            if case == 'observe_fixture/law_record':
                good &= any(e['kind'] == 'Ran' for e in Codec(report.get('stdout', [])).events())
            print(f'OBSERVE case={case} passed={good}', flush=True)
            if not good:
                (args.artifacts / (case.split('/')[1] + '.log')).write_text(json.dumps(report, indent=2) + '\n')
            rows.append(good)
        if not args.case:
            identity_rows, identity_bodies = identity_cases(root, evaluator, work, args.artifacts, coverage, unavailable)
            rows += identity_rows
            bodies += identity_bodies
    rows.append(handoffs.compare(inventories, ('join', 'wake', 'cancel')))
    if not args.case:
        exercised = all(coverage[c] for c in ('J2', 'J3', 'J5'))
        rows.append(exercised)
        if not exercised:
            print('OBSERVER joins coverage gap: ' + ', '.join(c for c in ('J2', 'J3', 'J5') if not coverage[c]))
    for clause, needs in sorted(unavailable):
        print(f'OBSERVER joins UNAVAILABLE clause={clause} needs={needs}')
    print('VACUOUS: ' + ', '.join(c for c in CLAUSES if not coverage[c] and not any(u[0] == c for u in unavailable)))
    print('HELD: ' + ', '.join(f'{c}({n})' for c, n in coverage.items() if n))
    print(f'OBSERVE bodies={bodies} checks={len(rows)} passed={sum(rows)} failed={len(rows) - sum(rows)}')
    return int(not all(rows))


if __name__ == '__main__':
    raise SystemExit(main())
