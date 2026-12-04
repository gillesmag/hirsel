const MAX_TIMEOUT_MS = 0x7fffffff;
const MAX_ENTROPY_BYTES = 65536;

/** Call in the realm that produced the timestamp, using its current clock identity. */
export function clockEpoch(id) {
    if (typeof id !== 'string' || id.length === 0) throw new TypeError('expected a clock identity');
    return {id, timeOriginMs: performance.timeOrigin};
}

/** Translate a fractional monotonic timestamp between two related browser realms. */
export function translateMonotonicMs(timestampMs, source, target) {
    if (typeof source?.id !== 'string' || source.id.length === 0 || source.id !== target?.id ||
        ![timestampMs, source.timeOriginMs, target.timeOriginMs].every(Number.isFinite)) {
        return undefined;
    }
    return timestampMs + (source.timeOriginMs - target.timeOriginMs);
}

function readTime() {
    return {monotonicMs: performance.now(), wallMs: Date.now()};
}

/**
 * Open one generated compute machine and drive its synchronous worker steps.
 * The first wake is due immediately. Each step returns its next absolute
 * monotonic deadline, or undefined to wait for ingress.
 */
export function openComputeWorker({ingressCapacity, maxPacketBytes, entropyBytes, open, step, shutdown}) {
    if (![ingressCapacity, maxPacketBytes, entropyBytes].every(n => Number.isSafeInteger(n) && n > 0) ||
        entropyBytes > MAX_ENTROPY_BYTES) {
        throw new RangeError('invalid compute worker bounds');
    }
    const entropy = crypto.getRandomValues(new Uint8Array(entropyBytes));
    const start = readTime();
    let outcome;
    try {
        outcome = open(start, entropy);
    } finally {
        entropy.fill(0);
    }
    if (outcome.tag !== 'Returned') return outcome;
    const machine = outcome.value;

    let state = 'running';
    let suspendedAt;
    let deadlineMs = start.monotonicMs;
    let timer;
    let pending = [];

    function cancelTimer() {
        clearTimeout(timer);
        timer = undefined;
    }

    function arm() {
        cancelTimer();
        if (state !== 'running') return;
        if (pending.length) timer = setTimeout(wake, 0);
        else if (deadlineMs !== undefined) {
            const delay = Math.min(MAX_TIMEOUT_MS, Math.max(0, Math.ceil(deadlineMs - performance.now())));
            timer = setTimeout(wake, delay);
        }
    }

    function close() {
        if (state === 'closed') return;
        state = 'closed';
        cancelTimer();
        pending = [];
        try {
            if (!machine.retired) shutdown?.(machine);
        } finally {
            machine.close();
        }
    }

    function wake() {
        timer = undefined;
        if (state !== 'running') return;
        const time = readTime();
        const due = deadlineMs !== undefined && deadlineMs <= time.monotonicMs;
        if (due || pending.length) {
            const packets = pending;
            pending = [];
            try {
                const next = step(machine, {
                    ...time,
                    packets,
                    deadlineMs,
                    lateByMs: due ? time.monotonicMs - deadlineMs : undefined,
                });
                if (machine.retired) {
                    close();
                    return;
                }
                if (next !== undefined && !Number.isFinite(next)) {
                    throw new TypeError('expected a finite monotonic deadline or undefined');
                }
                deadlineMs = next;
            } catch (error) {
                try {
                    close();
                } catch (closeError) {
                    throw new AggregateError([error, closeError], 'compute worker step and close failed');
                }
                throw error;
            }
        }
        arm();
    }

    arm();
    return {
        tag: 'Returned',
        value: {
            get state() { return state; },
            receive(packet) {
                if (state !== 'running') return state;
                if (!(packet instanceof Uint8Array)) throw new TypeError('expected a Uint8Array packet');
                if (packet.byteLength > maxPacketBytes) return 'oversize';
                if (pending.length >= ingressCapacity) return 'overrun';
                pending.push(new Uint8Array(packet));
                if (pending.length === 1) arm();
                return 'accepted';
            },
            suspend() {
                if (state !== 'running') return false;
                state = 'suspended';
                suspendedAt = performance.now();
                cancelTimer();
                return true;
            },
            resume() {
                if (state !== 'suspended') return false;
                if (deadlineMs !== undefined) deadlineMs += performance.now() - suspendedAt;
                state = 'running';
                arm();
                return true;
            },
            close,
        },
    };
}
