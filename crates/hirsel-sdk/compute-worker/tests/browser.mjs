import {clockEpoch, openComputeWorker, translateMonotonicMs} from '/worker.mjs';

function check(condition, message) {
    if (!condition) throw new Error(message);
}

function value(outcome) {
    check(outcome.tag === 'Returned', 'unexpected compute outcome ' + outcome.tag);
    return outcome.value;
}

const delay = ms => new Promise(resolve => setTimeout(resolve, ms));
const failure = error => String(error.stack ?? error);

if (typeof document === 'undefined') {
    self.onmessage = ({data: id}) => runWorker(id).catch(error => postMessage({error: failure(error)}));
}

async function runWorker(id) {
    const {load} = await import('/sdk/index.js');
    const binding = await load(await fetch('/sdk/compute.wasm'));
    const limits = {bytes: 4n * 1024n * 1024n, steps: 100000n};
    const epochs = {worker: clockEpoch(id), unrelated: clockEpoch(id + '-other')};
    const entropy = [];
    const random = crypto.getRandomValues.bind(crypto);
    crypto.getRandomValues = bytes => {
        random(bytes);
        entropy.push(bytes.slice());
        return bytes;
    };

    let turns = 0;
    let machine;
    let finish;
    let next;
    let resolveWake;
    let exhaust = false;
    const nextWake = () => new Promise(resolve => { resolveWake = resolve; });
    const open = () => value(openComputeWorker({
        ingressCapacity: 3,
        maxPacketBytes: 4,
        entropyBytes: 16,
        open(time, bytes) {
            check(time.wallMs > 1e12 && time.monotonicMs >= 0, 'open received wall and monotonic time');
            const outcome = binding.open.modules.session.entries.start(bytes, limits);
            machine = value(outcome);
            const seed = value(machine.view.modules.session.entries.seed(limits));
            check(seed.length === 16 && seed.every((byte, i) => byte === entropy.at(-1)[i]),
                'typed open did not receive the exact Web Crypto seed');
            return outcome;
        },
        step(machine, wake) {
            turns++;
            const {packets, monotonicMs, wallMs, deadlineMs, lateByMs} = wake;
            if (exhaust) {
                const outcome = machine.step.modules.session.entries.exhaust(3n * 1024n * 1024n, limits);
                check(outcome.tag === 'Stopped' && outcome.reason === 'HostMemory', 'expected physical memory stop');
                resolveWake({stopped: outcome.reason});
                return monotonicMs;
            }
            const monotonicUs = BigInt(Math.round(monotonicMs * 1000));
            const wall = BigInt(wallMs);
            const args = [monotonicUs, wall, lateByMs !== undefined, packets];
            const held = machine.step.modules.session.entries.advance(...args, {...limits, bytes: 0n});
            check(held.tag === 'Refused' && held.error.kind === 'Held' && held.error.required >= 16n,
                'a held-byte refusal must preserve the open guest');
            const row = value(machine.step.modules.session.entries.advance(...args, limits));
            check(row.monotonic_us === monotonicUs && row.wall_ms === wall, 'the guest received the two clock domains');
            if (lateByMs !== undefined) {
                check(lateByMs >= 0 && monotonicMs - deadlineMs === lateByMs, 'deadline lateness');
            }
            const deadline = next ? next(monotonicMs) : lateByMs === undefined ? deadlineMs : undefined;
            next = undefined;
            resolveWake({monotonicMs, deadlineMs, lateByMs, row});
            return deadline;
        },
        shutdown(machine) {
            check(finish === undefined, 'guest shutdown must run once');
            finish = value(machine.step.modules.session.entries.finish(limits));
        },
    }));

    let waking = nextWake();
    const worker = open();
    check((await waking).row.ticks === 1n, 'guest initial tick');
    const duringRender = new Promise(resolve => addEventListener('message', resolve, {once: true}));
    self.onmessage = null;
    postMessage({ready: true});
    await duringRender;
    waking = nextWake();
    const packet = Uint8Array.of(1, 0, 0, 0);
    check(worker.receive(packet) === 'accepted', 'maximum-size datagram');
    packet[0] = 9;
    check(worker.receive(Uint8Array.of(2)) === 'accepted', 'second datagram');
    check(worker.receive(Uint8Array.of(3)) === 'accepted', 'third datagram');
    check(worker.receive(Uint8Array.of(4)) === 'overrun', 'full packet queue');
    check(worker.receive(new Uint8Array(5)) === 'oversize', 'oversized packet');
    next = now => now + 20;
    const ingress = await waking;
    check(ingress.lateByMs === undefined && ingress.row.ticks === 1n &&
        ingress.row.packets === 3n && ingress.row.order === 123n, 'packet-only wake and admitted packet order');
    const tick = await nextWake();
    check(tick.lateByMs !== undefined && tick.row.ticks === 2n &&
        tick.row.order === 123n, 'deadline-only wake advances one guest tick');

    next = now => now + 60;
    waking = nextWake();
    worker.receive(Uint8Array.of(5));
    const beforePause = await waking;
    worker.receive(Uint8Array.of(6));
    check(worker.suspend() && worker.state === 'suspended', 'suspend the worker');
    const pausedAt = performance.now();
    const pausedTurns = turns;
    check(worker.receive(Uint8Array.of(7)) === 'suspended', 'reject ingress during suspension');
    await delay(120);
    check(turns === pausedTurns, 'suspension disarmed the expired timer and retained the packet');
    waking = nextWake();
    check(worker.resume(), 'resume the worker');
    const pausedFor = performance.now() - pausedAt;
    const resumed = await waking;
    check(resumed.lateByMs === undefined && resumed.row.order === 12356n && resumed.row.ticks === 2n &&
        resumed.deadlineMs >= beforePause.monotonicMs + 60 + pausedFor - 1, 'resume preserves the pending tick');
    const afterPause = await nextWake();
    check(afterPause.deadlineMs === resumed.deadlineMs && afterPause.row.ticks === 3n,
        'the original tick fires once at its shifted deadline');

    next = now => now + 40;
    waking = nextWake();
    worker.receive(Uint8Array.of(8));
    await waking;
    const closedTurns = turns;
    worker.receive(Uint8Array.of(9));
    worker.close();
    worker.close();
    check(finish === 123568n && machine.held === 0n && worker.receive(packet) === 'closed',
        'close drops pending ingress and releases the guest after shutdown');
    await delay(80);
    check(turns === closedTurns, 'pending packet and deadline stayed cancelled');

    exhaust = true;
    waking = nextWake();
    const retiring = open();
    check((await waking).stopped === 'HostMemory' && machine.retired && retiring.state === 'closed',
        'fixed-memory exhaustion retires the guest and shell');
    const retiredTurns = turns;
    check(retiring.receive(packet) === 'closed', 'retired worker refuses new packets');
    await delay(25);
    check(turns === retiredTurns && finish === 123568n, 'retirement cancels further wakes');
    check(entropy.length === 2, 'one Web Crypto draw per open and none on step');
    postMessage({epochs, ingressMs: ingress.monotonicMs, tickMs: tick.monotonicMs, pausedFor, turns});
}

// Chrome refuses a synchronous instance of a module over 8 MB on the main
// thread, so the binding must make its instances asynchronously.
async function runLarge() {
    const {load} = await import('/large/index.js');
    const binding = await load(await fetch('/large/compute.wasm'));
    const limits = {bytes: 4n * 1024n * 1024n, steps: 100000n};
    const start = () => binding.open.modules.session.entries.start(crypto.getRandomValues(new Uint8Array(16)), limits);
    const machine = value(start());
    check(value(machine.view.modules.session.entries.seed(limits)).length === 16, 'the first open of a large module');
    let refused;
    try { start(); } catch (error) { refused = error; }
    check(refused?.message.includes('not ready') && refused.cause instanceof RangeError,
        'an open that outruns the background instance is refused with the engine error as its cause');
    let tries = 1;
    for (; tries < 200; tries++) {
        await delay(5);
        try { value(start()); break; } catch (error) {
            if (!error.message.includes('not ready')) throw error;
        }
    }
    check(tries < 200, 'the refused open succeeds once the background instance is ready');
    return {largeModuleBytes: (await (await fetch('/large/compute.wasm')).arrayBuffer()).byteLength, largeRetries: tries};
}

export async function runPage() {
    const large = await runLarge();
    const worker = new Worker(import.meta.url, {type: 'module'});
    const id = crypto.randomUUID();
    const pageEpoch = clockEpoch(id);
    let start, end;
    try {
        const result = await new Promise((resolve, reject) => {
            worker.onerror = event => reject(new Error(event.message));
            worker.onmessage = ({data}) => {
                if (data.error) reject(new Error(data.error));
                else if (data.ready) requestAnimationFrame(() => {
                    start = performance.now();
                    worker.postMessage('render is blocked');
                    do {
                        end = performance.now();
                    } while (end - start < 150);
                });
                else resolve(data);
            };
            worker.postMessage(id);
        });
        const {epochs, ingressMs, tickMs, pausedFor, turns} = result;
        check(translateMonotonicMs(start, pageEpoch, epochs.unrelated) === undefined &&
            translateMonotonicMs(start, undefined, epochs.worker) === undefined, 'unrelated epoch comparison');
        const from = ms => translateMonotonicMs(ms, epochs.worker, pageEpoch);
        check(from(0.125) - from(0) === 0.125, 'fractional monotonic precision survives translation');
        check(start < from(ingressMs) && from(ingressMs) < from(tickMs) && from(tickMs) < end,
            'packet and deadline steps must execute inside the page render stall');
        return {...large, renderStallMs: end - start, packetDuringStallMs: from(ingressMs) - start,
            deadlineDuringStallMs: from(tickMs) - start, pausedFor, turns};
    } finally {
        worker.terminate();
    }
}
