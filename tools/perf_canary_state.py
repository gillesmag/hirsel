"""Trusted comparison, run publication and delivery state for the fast canary."""
from contextlib import contextmanager
from datetime import datetime, timezone
from fractions import Fraction
import hashlib
from itertools import combinations
import json
import os
from pathlib import Path
import re
import sqlite3
import tempfile

SCHEMA = 1
SHA = re.compile(r'[0-9a-f]{40}')
RUN_ID = re.compile(r'\d{8}T\d{12}Z-(?:[0-9a-f]{40}|unknown)-[0-9a-f]{12}')
EVENT_ID = re.compile(r'[0-9a-f]{64}')
RECIPIENTS = ('verification', 'store-runner')
RUNGS = (256, 2048, 8192)
PRIMARY = {'instructions-3': 3, 'instructions-5': 5, 'elf': 0, 'rechecked': 0, 'switches': 10}
SECONDARY = {'dev-rss': (10, 4096), 'place-rss': (10, 256), 'dev-time': (25, 100_000_000),
             'throughput': (-20, 0), 'churn-rss': (0, 4096), 'churn-resources': (0, 0)}
RULES = {*PRIMARY, *SECONDARY, 'scaling'}
# DESIGN.md qualification: three complete samples, each inside half the red margin, deterministic
# counts equal. The median becomes the anchor.
QUALIFYING_SAMPLES = 3
ROW_FAILURES = {'timeout', 'pmu-invalid', 'unavailable', 'unbaselined', 'cap-exceeded', 'probe-failure',
                'contract-mismatch'}
# A row outside the installed contract awaits qualification; it never gates or completes a run.
UNGATED = 'unbaselined'
# Outcomes that leave the pinned candidate unmeasured, so it stays pinned.
UNMEASURED = {'host-deferred', 'not-ready'}
COVERAGE_AGE = 7200
READY_AFTER_LANDING = 900
BUILDS_KEPT = 16
PREBUILD_SLOTS = 2
TARGET = '//:fast-perf-canary-inputs'
AREAS = {
    'AWFY': ('awfy',),
    'LangArena': ('langarena-runtime',),
    'Structures': ('structures', 'omap', 'vector'),
    'Compile/Dev': ('langarena-cold', 'langarena-edit', 'dev', 'sdk'),
    'Store/Journal': ('store-insert', 'store-scan-delete', 'r4', 'r5', 'doc'),
    'Runner/Places': ('runner', 'place-density', 'place-churn'),
    'Size': (),
}
MISSING = '—'


def digest(value):
    return hashlib.sha256(json.dumps(value, sort_keys=True, allow_nan=False).encode()).hexdigest()


def utc(now):
    return datetime.fromtimestamp(now, timezone.utc).isoformat(timespec='microseconds')


def atomic_file(path, data):
    path.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.NamedTemporaryFile(dir=path.parent, delete=False) as file:
        temporary = Path(file.name)
        try:
            file.write(data)
            file.flush()
            os.fsync(file.fileno())
            os.replace(temporary, path)
            sync_dir(path.parent)
        finally:
            temporary.unlink(missing_ok=True)


def sync_dir(path):
    fd = os.open(path, os.O_RDONLY | os.O_DIRECTORY)
    try:
        os.fsync(fd)
    finally:
        os.close(fd)


def write_json(path, value):
    atomic_file(path, (json.dumps(value, sort_keys=True, indent=2, allow_nan=False) + '\n').encode())


def read_json(path):
    return json.loads(path.read_text())


def select_candidate(tip, successors, state, trigger, forced=None):
    """successors is None if the old green is outside the fetched first-parent chain."""
    if forced:
        return {'sha': forced, 'distance': None if successors is None else (
            successors.index(forced) + 1 if forced in successors else 0 if forced == tip and not successors else None)}
    if successors is None:
        return {'sha': tip, 'distance': None, 'refuse': 'rewritten-history'}
    return ordinary_candidate(tip, successors, state, trigger)


def ordinary_candidate(tip, successors, state, trigger):
    distance = len(successors)
    current = state.get('current') or {}
    confirmation = state.get('confirmation')
    if current.get('candidate_sha') == tip and (current.get('settled') or current.get('status') == 'warning'):
        if confirmation:
            return {'sha': confirmation['sha'], 'distance': 0, 'kind': 'confirmation'}
        return None
    if trigger == 'pending' and not (distance >= 5 or state.get('pending') or not state.get('green')):
        return None

    builds = state.get('builds') or {}

    def unbuildable(sha):
        return builds.get(build_key(sha, TARGET), {}).get('status') == 'unbuildable'

    pinned = state.get('pinned')
    if pinned in successors and not unbuildable(pinned):
        return {'sha': pinned, 'distance': successors.index(pinned) + 1}
    if tip == current.get('candidate_sha') and current.get('unbuildable') and unbuildable(tip):
        return None
    return {'sha': tip, 'distance': distance}


def build_key(sha, target):
    return f'{sha} {target}'


def readiness(state, key, now):
    """Prebuild duration and readiness age for one candidate's cached inputs."""
    build = (state.get('builds') or {}).get(key) or {}
    status = build.get('status', 'unsubmitted')
    landed = build.get('landed')
    end = build.get('ready') if status == 'ready' else now
    age = None if landed is None else end - landed
    return {'key': key, 'status': status, 'prebuild_duration_s': build.get('duration_s'),
            'readiness_age_s': age, 'reason': build.get('reason'),
            'stale': age is not None and age > READY_AFTER_LANDING}


def store_scaling(rungs):
    return [{'rule': 'store-scaling', 'a': a, 'b': b, 'left': 4 * rungs[b] * a,
             'right': 5 * rungs[a] * b, 'values': [[rungs[a], a], [rungs[b], b]]}
            for a, b in combinations(sorted(rungs), 2) if 4 * rungs[b] * a > 5 * rungs[a] * b]


def valid_count(value, *, positive=False):
    return type(value) is int and (not positive or value > 0)


def valid_pmu(perf):
    return (isinstance(perf, dict) and perf.get('event') == 'cpu_core/instructions/u'
            and DecimalPercent.fullmatch(str(perf.get('active_percent'))) is not None
            and valid_count(perf.get('value'), positive=True))


DecimalPercent = re.compile(r'100(?:\.0+)?')


def evidence_for(spec, observed):
    group = spec['group']
    area = ('Size' if any(metric['rule'] == 'elf' for metric in spec['metrics']) else
            next(area for area, groups in AREAS.items() if group in groups))
    row = {'row': spec['id'], 'area': area, 'selector': spec['selector'], 'phase_scope': spec.get('scope', group),
           'expected': spec['oracle'], 'units': {metric['name']: metric['units'] for metric in spec['metrics']},
           'argv': [], 'observed': None, 'work': None, 'events': None, 'checksums': None,
           'raw_path': None, 'last_milestone': None, 'elapsed_s': None,
           'metrics': {}, 'comparisons': [], 'findings': [],
           'reported': bool(observed), 'state': 'unavailable', 'reason': 'no result received'}
    if observed:
        for name in ('argv', 'observed', 'work', 'events', 'checksums', 'raw_path', 'state', 'reason',
                     'last_milestone', 'elapsed_s', 'started_at', 'measured_at'):
            if name in observed:
                row[name] = observed[name]
    return row


def accept_row(spec, observed):
    row = evidence_for(spec, observed)
    if not observed or row['state'] in ROW_FAILURES:
        return row
    if row['state'] != 'ok':
        return row | {'state': 'probe-failure', 'reason': 'unknown result state'}
    if digest(row['observed']) != digest(spec['oracle']):
        row['findings'].append({'rule': 'oracle', 'expected': spec['oracle'], 'observed': row['observed']})
        return row | {'state': 'correctness-red', 'reason': 'oracle did not match'}
    if (not valid_count(row['work'], positive=True) or
            ('work' in spec and row['work'] != spec['work'])):
        return row | {'state': 'probe-failure', 'reason': 'missing or invalid completed work'}
    metrics = observed.get('metrics')
    if not isinstance(metrics, dict):
        return row | {'state': 'probe-failure', 'reason': 'no metrics received'}
    for metric in spec['metrics']:
        name, rule = metric['name'], metric['rule']
        raw = metrics.get(name)
        if rule == 'scaling':
            valid = isinstance(raw, dict) and all(
                key in map(str, RUNGS) and valid_pmu(value) for key, value in raw.items())
        elif rule.startswith('instructions-'):
            valid = valid_pmu(raw)
        else:
            valid = valid_count(raw, positive=rule in ('elf', 'throughput'))
        if not valid:
            return row | {'state': 'pmu-invalid' if rule == 'scaling' or rule.startswith('instructions-')
                          else 'probe-failure', 'reason': f'missing or invalid {name}'}
        if rule == 'scaling':
            rungs = {int(key): value['value'] for key, value in raw.items()}
            row['findings'].extend(store_scaling(rungs))
            row['metrics'].update({f'{name}/{n}': [count, n] for n, count in rungs.items()})
            row['events'] = raw
            if len(rungs) != len(RUNGS):
                row.update(state='unavailable', reason='incomplete Store ladder')
        elif rule.startswith('instructions-'):
            row['metrics'][name] = [raw['value'], row['work']]
            row['events'] = raw
        else:
            row['metrics'][name] = [raw, row['work'] if rule in ('throughput', 'switches') else 1]
    if row['state'] == 'ok':
        row['reason'] = None
    return row


def comparison(rule, value, reference):
    before = Fraction(*reference)
    after = Fraction(*value)
    delta = after - before
    if rule.startswith('instructions-') or rule == 'store-cost':
        limit = PRIMARY[rule] if rule in PRIMARY else 5
        return 100 * delta > limit * before
    if rule == 'elf':
        return delta > 2048
    if rule == 'rechecked':
        return delta > 0
    if rule == 'switches':
        return delta > 1 and 100 * delta > 10 * before
    percent, absolute = SECONDARY[rule]
    if rule == 'throughput':
        return 100 * after < (100 + percent) * before
    if rule == 'churn-rss':
        return after > 0 and delta > absolute
    if rule == 'churn-resources':
        return after > 0
    return delta > absolute and 100 * delta > percent * before


def metric_keys(spec):
    """The anchor keys a row's metrics produce."""
    for metric in spec['metrics']:
        names = [f'{metric["name"]}/{n}' for n in RUNGS] if metric['rule'] == 'scaling' else [metric['name']]
        yield from (f'{spec["id"]}/{name}' for name in names)


def metrics_for(rows, plan):
    for row, spec in zip(rows, plan, strict=True):
        for metric in spec['metrics']:
            name, rule = metric['name'], metric['rule']
            names = ((f'{name}/{n}', 'store-cost') for n in RUNGS) if rule == 'scaling' else [(name, rule)]
            for key, comparator in names:
                if key in row['metrics']:
                    yield row, f'{row["row"]}/{key}', comparator, row['metrics'][key]


def compare(plan, observations, state, contract, failure=None, *, repeat=None):
    rows = [accept_row(spec, observations.get(spec['id'])) for spec in plan]
    anchor = state.get('anchor')
    green = state.get('green')
    best = state.get('best', {})
    if anchor and contract is not None and anchor['contract'] != contract:
        failure = 'contract-mismatch'
    if anchor and failure != 'contract-mismatch':
        for row, spec in zip(rows, plan, strict=True):
            if row['state'] not in (UNGATED, 'contract-mismatch'):
                row['baseline'] = {key.removeprefix(f'{row["row"]}/'): anchor['values'][key]
                                   for key in metric_keys(spec) if key in anchor['values']}
    values = {}
    rules = {}
    for row, key, rule, value in metrics_for(rows, plan):
        values[key], rules[key] = value, rule
        if failure == 'contract-mismatch':
            continue
        references = [('previous-green', green), ('pinned-anchor', anchor)]
        if rule not in SECONDARY and key in best:
            references.append(('confirmed-best', best[key]))
        for label, reference in references:
            if not reference or key not in reference['values']:
                continue
            old = reference['values'][key]
            delta = Fraction(*value) - Fraction(*old)
            breach = comparison(rule, value, old)
            match = {'rule': rule, 'metric': key, 'reference': label, 'sha': reference['sha'],
                     'value': value, 'reference_value': old, 'delta': [delta.numerator, delta.denominator],
                     'breach': breach}
            row['comparisons'].append(match)
            if breach:
                if rule == 'switches':
                    confirmed = repeat and comparison(rule, repeat.get(key, [0, 1]), old)
                    match['severity'] = 'red' if confirmed else 'warning'
                else:
                    match['severity'] = 'warning' if rule in SECONDARY else 'red'
                row['findings'].append(match)
    gated = [row for row in rows if row['state'] != UNGATED]
    complete = bool(gated) and not failure and all(row['state'] == 'ok' for row in gated)
    red = any(f.get('severity', 'red') == 'red' for row in rows for f in row['findings'])
    warning = any(f.get('severity') == 'warning' for row in rows for f in row['findings'])
    if failure == 'contract-mismatch':
        verdict = 'contract-mismatch'
    elif red:
        verdict = 'red'
    elif failure:
        verdict = failure
    elif not complete:
        verdict = next((status for status in ('contract-mismatch', 'timeout', 'cap-exceeded', 'pmu-invalid',
                                              'probe-failure')
                        if any(row['state'] == status for row in gated)), 'incomplete')
    elif warning:
        verdict = 'warning'
    else:
        verdict = 'green' if anchor else 'unbaselined'
    return dict(status=verdict, complete=complete, rows=rows, values=values, rules=rules,
                infrastructure=failure)


def qualification(contract, source, specs, observations):
    """The candidate contract's samples of the rows outside the gate, recorded in the run report."""
    rows = {}
    for spec in specs:
        row = accept_row(spec, observations.get(spec['id']))
        measured = list(metrics_for([row], [spec]))
        rows[spec['id']] = {'spec': digest(spec), 'state': row['state'], 'reason': row['reason'],
                            'reported': row['reported'],
                            'values': {key: value for _, key, _, value in measured},
                            'rules': {key: rule for _, key, rule, _ in measured}}
    return {'contract': contract, 'source': source, 'rows': rows}


def qualifying_samples(pool, evidence, row_id, sample, report):
    kept = pool['rows'].get(row_id) if pool.get('contract') == evidence['contract'] else None
    samples = (kept['samples'] if kept and kept['spec'] == sample['spec']
               and kept['rules'] == sample['rules'] else [])
    if report['status'] == 'red':
        return samples
    if sample['state'] != 'ok' or not sample['values']:
        return []
    entry = {'id': report['id'], 'sha': report['candidate_sha'], 'values': sample['values']}
    return [*samples, entry][-QUALIFYING_SAMPLES:]


def record_qualification(report, pool):
    evidence = report.get('qualification')
    if not evidence:
        return
    for row in report['rows']:
        row_id = row['row']
        sample = evidence['rows'].get(row_id)
        if sample is None:
            continue
        sample['samples'] = len(qualifying_samples(pool, evidence, row_id, sample, report))
        if row['state'] in (UNGATED, 'contract-mismatch'):
            row['metrics'] = {key.removeprefix(f'{row_id}/'): value for key, value in sample['values'].items()}


def steady(rule, samples):
    """Every sample lies inside half the red margin of the lowest; exact counts are equal."""
    ordered = sorted(Fraction(*value) for value in samples)
    low, high = ordered[0], ordered[-1]
    if rule in ('elf', 'rechecked'):
        return high == low
    if rule.startswith('instructions-') or rule in ('store-cost', 'switches'):
        return 200 * (high - low) <= PRIMARY.get(rule, 5) * low
    return True


def median(samples):
    return sorted(samples, key=lambda value: Fraction(*value))[len(samples) // 2]


def reference(report):
    return {'sha': report['candidate_sha'], 'contract': report['contract'], 'values': report['values'],
            'ids': [report['id']], 'finished': report['finished']}


def show_number(value):
    return f'{value.numerator:,}' if value.denominator == 1 else f'{float(value):,.2f}'


def render_row(row, report, sample):
    current = {key: Fraction(*value) for key, value in row['metrics'].items()}
    baseline = {key: Fraction(*value) for key, value in row.get('baseline', {}).items()}
    keys = current.keys() | baseline.keys()
    ordered = [key for name in row['units'] for key in (name, *(f'{name}/{n}' for n in RUNGS))
               if key in keys]

    def cell(values, *, unit=True):
        def format_value(key):
            value = values.get(key)
            if value is None:
                return MISSING
            if not unit:
                return f'{float(value):+.2f}%'
            name, _, rung = key.partition('/')
            label = f'N={rung}: ' if rung else f'{name}: ' if len(ordered) > 1 else ''
            return f'{label}{show_number(value)} {row["units"][name]}'

        return '<br>'.join(map(format_value, ordered)) if values else MISSING

    deltas = {key: 100 * (current[key] - before) / abs(before) for key, before in baseline.items()
              if before and key in current}
    if row['findings']:
        status = ('failed correctness-red' if row['state'] == 'correctness-red' else 'regressed')
    elif sample and row['state'] in (UNGATED, 'contract-mismatch'):
        if sample['state'] == 'ok':
            status = f'qualifying {sample["samples"]}/{QUALIFYING_SAMPLES}'
        else:
            status = f'failed {sample["state"]}' if sample['reported'] else 'not run'
    elif row['state'] == 'ok':
        changed = [(current[key] - before)
                   * (-1 if report['rules'].get(f'{row["row"]}/{key}') == 'throughput' else 1)
                   for key, before in baseline.items() if key in current]
        if not baseline:
            status = f'qualifying 0/{QUALIFYING_SAMPLES}'
        else:
            improved = any(value < 0 for value in changed) and all(value <= 0 for value in changed)
            status = 'improved' if improved else 'ok'
    elif not row.get('reported') or row['state'] == UNGATED:
        status = 'not run'
    else:
        status = f'failed {row["state"]}'
    return f'| {row["row"]} | {cell(current)} | {cell(baseline)} | {cell(deltas, unit=False)} | {status} |'


def render(report):
    samples = (report.get('qualification') or {}).get('rows', {})
    lines = ['| Row | Current | Baseline | Δ% | Status |', '| --- | --- | --- | --- | --- |']
    for area in AREAS:
        rows = [row for row in report.get('rows', []) if row.get('area') == area]
        if rows:
            lines.append(f'| **{area}** | | | | |')
            lines.extend(render_row(row, report, samples.get(row['row'])) for row in rows)
    measured = report.get('candidate_sha') or 'unavailable'
    lag = report.get('tip_lag')
    lines.extend(['', f'Canary **{report["status"]}**. Measured SHA `{measured}`. '
                  f'Tip lag {lag if lag is not None else "unknown"}.',
                  f'Prebuild {seconds(report.get("prebuild_duration_s"))}, '
                  f'readiness age {seconds(report.get("readiness_age_s"))}.',
                  f'[Run JSON](fast-perf-canary/runs/{report["id"]}/canary.json)', ''])
    if report.get('reason'):
        lines.extend([report['reason'], ''])
    return '\n'.join(lines) + '\n'


def seconds(value):
    return 'unknown' if value is None else f'{value:.3f} s'


class Store:
    """SQLite owns baseline pointers and delivery. Immutable JSON precedes the commit."""

    def __init__(self, root):
        self.root = Path(root)
        self.root.mkdir(mode=0o700, parents=True, exist_ok=True)
        self.db = self.root / 'state.sqlite3'
        with self.transaction() as db:
            db.execute('CREATE TABLE IF NOT EXISTS state (id INTEGER PRIMARY KEY, payload TEXT NOT NULL)')
            db.execute('INSERT OR IGNORE INTO state VALUES (1, ?)', (json.dumps({'epoch': 1, 'best': {}}),))
            db.execute('CREATE TABLE IF NOT EXISTS attempts (id TEXT PRIMARY KEY)')
            db.execute('CREATE TABLE IF NOT EXISTS outbox (id TEXT PRIMARY KEY, payload TEXT NOT NULL, '
                       'since TEXT NOT NULL, delivered TEXT)')

    @contextmanager
    def transaction(self):
        db = sqlite3.connect(self.db, timeout=2, isolation_level=None)
        try:
            db.execute('BEGIN IMMEDIATE')
            yield db
            db.execute('COMMIT')
        finally:
            db.close()

    def state(self, db=None):
        if db is None:
            with self.transaction() as db:
                return self.state(db)
        return json.loads(db.execute('SELECT payload FROM state WHERE id = 1').fetchone()[0])

    def save(self, db, state):
        db.execute('UPDATE state SET payload = ? WHERE id = 1', (json.dumps(state, allow_nan=False),))

    def pending(self, candidate, now):
        with self.transaction() as db:
            state = self.state(db)
            since = (state.get('pending') or {}).get('since', now)
            state['pending'] = None if not candidate else {'sha': candidate, 'since': since}
            self.save(db, state)

    def pin(self, candidate):
        with self.transaction() as db:
            state = self.state(db)
            state['pinned'] = candidate
            self.save(db, state)

    def prebuild(self, key, **fields):
        """Keep unbuildable decisions as well as recent and pinned readiness records."""
        with self.transaction() as db:
            state = self.state(db)
            builds = state.setdefault('builds', {})
            builds[key] = (builds.get(key) or {}) | fields
            retryable = (item for item, value in builds.items() if value['status'] != 'unbuildable')
            keep = sorted(retryable, key=lambda item: builds[item].get('submitted') or 0)[-BUILDS_KEPT:]
            pinned = state.get('pinned')
            state['builds'] = {item: value for item, value in builds.items()
                               if value['status'] == 'unbuildable' or item == key or item in keep
                               or item.split(' ', 1)[0] == pinned}
            self.save(db, state)
            return state['builds'][key]

    def enqueue(self, db, item, since):
        db.execute('INSERT OR IGNORE INTO outbox (id, payload, since) VALUES (?, ?, ?)',
                   (item['id'], json.dumps(item, allow_nan=False), since))

    def oldest(self):
        with self.transaction() as db:
            return db.execute('SELECT min(since) FROM outbox WHERE delivered IS NULL').fetchone()[0]

    def deliveries(self):
        with self.transaction() as db:
            return [json.loads(payload) for (payload,) in db.execute(
                'SELECT payload FROM outbox WHERE delivered IS NULL ORDER BY since, rowid')]

    def delivered(self, event, now):
        with self.transaction() as db:
            db.execute('UPDATE outbox SET delivered = ? WHERE id = ? AND delivered IS NULL', (now, event))

    def event(self, db, report, key, category, recipients, **detail):
        event_id = digest([report['epoch'], category, *key])
        event = {'type': 'alert', 'id': event_id, 'category': category, 'recipients': list(recipients),
                 'epoch': report['epoch'], 'receipt': report['id'], 'sha': report.get('candidate_sha'),
                 'range': [report.get('previous_green_sha'), report.get('candidate_sha')], **detail}
        local = self.root / 'alerts' / f'{event_id}.json'
        if local.exists():
            event = read_json(local)
        else:
            write_json(local, event)
        self.enqueue(db, event, report['finished'])
        return event_id

    def incidents(self, db, state, report):
        sha, status = report['candidate_sha'], report['status']
        incident = state.get('incident')
        if status == 'red':
            first = incident or {'sha': sha, 'green': report.get('previous_green_sha'), 'events': [],
                                 'receipt': report['id']}
            for row in report['rows']:
                for finding in row['findings']:
                    if finding.get('severity', 'red') != 'red':
                        continue
                    key = [first['sha'], row['row'], finding['rule']]
                    event_id = digest([report['epoch'], 'product-red', *key])
                    if event_id in first['events']:
                        continue
                    first['events'].append(self.event(db, report, key, 'product-red', RECIPIENTS,
                                                      row=row['row'], finding=finding))
                    if not state.get('bisect') and not incident:
                        commits = report.get('range_shas', [])
                        if len(commits) > 1:
                            frozen = (dict(sha=finding['sha'], values={
                                finding['metric']: finding['reference_value']}) if 'reference' in finding else None)
                            state['bisect'] = {'sha': commits[(len(commits) - 1) // 2],
                                               'green': first['green'], 'red': first['sha'],
                                               'row': row['row'], 'reference': frozen,
                                               'contract': report['contract'], 'finding': finding}
            state['incident'] = first
        elif incident and status == 'green' and report['complete']:
            self.event(db, report, [incident['receipt']], 'recovery', RECIPIENTS, incident=incident)
            state['incident'] = None
        infra = {'timeout', 'pmu-invalid', 'cap-exceeded', 'build-failure', 'probe-failure',
                 'contract-mismatch', 'rewritten-history', 'dirty-checkout'}
        stage = report.get('failed_stage')
        category = report.get('infrastructure') or status
        if category in infra or (category == 'unbaselined' and stage is not None):
            self.event(db, report, [sha, category, stage], 'infrastructure', RECIPIENTS[:1],
                       status=category, stage=stage)
        if stage is None:
            for row in report['rows']:
                if row['state'] in ROW_FAILURES - {'unavailable', UNGATED} and row['state'] != category:
                    self.event(db, report, [sha, row['state'], row['row']], 'infrastructure', RECIPIENTS[:1],
                               status=row['state'], stage='measure', row=row['row'])
        if report.get('readiness_stale'):
            self.event(db, report, [sha, 'readiness'], 'coverage', RECIPIENTS[:1],
                       readiness_age_s=report.get('readiness_age_s'), limit_s=READY_AFTER_LANDING)
        if report.get('coverage_alert'):
            pending = state.get('pending') or {}
            self.event(db, report, [pending.get('since'), sha if not pending else None],
                       'coverage', RECIPIENTS[:1], tip=report.get('tip'))

    def stage_warnings(self, state, report):
        if report['kind'] != 'main' or not report['complete']:
            return
        if report['status'] == 'green':
            state.pop('warnings', None)
            return
        if report['status'] != 'warning':
            return
        jobs = {key: job for key, job in (state.get('warnings') or {}).items()
                if job['sha'] == report['candidate_sha']}
        state['warnings'] = jobs
        for row in report['rows']:
            for finding in row['findings']:
                if finding.get('severity') != 'warning':
                    continue
                key = digest([report['candidate_sha'], finding['metric'], finding['reference']])
                if key in jobs:
                    continue
                arms = ([report['candidate_sha']] if finding['rule'] == 'switches' else
                        [finding['sha'], report['candidate_sha']] * 2)
                jobs[key] = {'row': row['row'], 'sha': report['candidate_sha'],
                             'origin': report['id'], 'contract': report['contract'], 'finding': finding,
                             'arms': arms, 'evidence': []}

    def resolve_warning(self, db, state, report):
        key = report['warning_check']
        job = (state.get('warnings') or {}).get(key)
        if not job or not job['arms'] or job['arms'][0] != report['candidate_sha']:
            return
        finding = job['finding']
        value = report['values'].get(finding['metric'])
        job['arms'].pop(0)
        job['evidence'].append({'id': report['id'], 'sha': report['candidate_sha'], 'value': value})
        if not report['complete'] or value is None:
            job['arms'] = []
            return
        if job['arms']:
            return
        evidence = job['evidence']
        if finding['rule'] == 'switches':
            if comparison('switches', value, finding['reference_value']):
                incident = state.get('incident')
                origin = read_json(self.root / 'runs' / job['origin'] / 'canary.json')
                detail = finding | {'severity': 'red', 'confirmation': evidence[0]}
                origin['rows'] = [{'row': job['row'], 'findings': [detail]}]
                origin.update(status='red', infrastructure=None)
                self.incidents(db, state, origin)
                if not incident and state.get('incident'):
                    state['incident']['confirmation'] = report['id']
        elif all(comparison(finding['rule'], candidate['value'], previous['value'])
                 for previous, candidate in zip(evidence[::2], evidence[1::2], strict=True)):
            origin = read_json(self.root / 'runs' / job['origin'] / 'canary.json')
            self.event(db, origin, [job['sha'], job['row'], finding['metric']], 'confirmed-warning',
                       RECIPIENTS, row=job['row'], finding=finding, evidence=evidence)

    def promote(self, state, report):
        anchor = state.get('anchor')
        if not anchor or not report['complete'] or report['status'] != 'green':
            return
        new = reference(report)
        pending = state.get('confirmation') or {}
        confirming = pending.get('sha') == new['sha'] and pending.get('receipt') != report['id']
        next_confirmation = {}
        for key, value in new['values'].items():
            rule = report['rules'][key]
            if rule in SECONDARY:
                continue
            old = state['best'][key]
            threshold = Fraction(*old['values'][key])
            candidate = Fraction(*value)
            if rule in ('elf', 'rechecked') and candidate < threshold:
                state['best'][key] = new | {'values': {key: value}}
            elif candidate * 100 <= threshold * 99 and candidate < threshold:
                first = pending.get('values', {}).get(key) if confirming else None
                if first:
                    worst = max([first, value], key=lambda item: Fraction(*item))
                    state['best'][key] = new | {'values': {key: worst},
                                               'ids': [pending['receipt'], report['id']]}
                elif rule not in ('elf', 'rechecked'):
                    next_confirmation[key] = value
        state['confirmation'] = (dict(sha=new['sha'], receipt=report['id'], values=next_confirmation)
                                 if next_confirmation else None)
        if report['kind'] != 'confirmation' or (state.get('green') or {}).get('sha') == new['sha']:
            state['green'] = new

    def publish(self, report, *, after_json=None):
        run = self.root / 'runs' / report['id']
        if not RUN_ID.fullmatch(report['id']):
            raise ValueError('invalid run id')
        if (run / 'canary.json').exists():
            report = read_json(run / 'canary.json')
        else:
            record_qualification(report, self.state().get('qualifying') or {})
            write_json(run / 'canary.json', report)
        if after_json:
            after_json()
        atomic_file(run / 'CURRENT-CANARY.md', render(report).encode())
        with self.transaction() as db:
            state = self.state(db)
            new = db.execute('INSERT OR IGNORE INTO attempts VALUES (?)', (report['id'],)).rowcount
            if new:
                current = state.get('current') or {}
                if report['kind'] in ('main', 'confirmation') and report['id'] > current.get('id', ''):
                    if report['kind'] == 'main':
                        if (state.get('pinned') == report['candidate_sha'] and
                                report['status'] not in UNMEASURED):
                            state['pinned'] = None
                        state['current'] = {'id': report['id'], 'candidate_sha': report['candidate_sha'],
                                            'status': report['status'], 'complete': report['complete'],
                                            'unbuildable': report.get('readiness_status') == 'unbuildable',
                                            'settled': (report['status'] in ('red', 'green') and report['complete'])}
                        if report.get('tip'):
                            since = (state.get('pending') or {}).get('since', report['started_epoch'])
                            state['pending'] = (dict(sha=report['pending_sha'], since=since)
                                                if report.get('pending_sha') else None)
                    if report['epoch'] == state['epoch']:
                        if report.get('warning_check'):
                            self.resolve_warning(db, state, report)
                        else:
                            self.incidents(db, state, report)
                            self.promote(state, report)
                            self.stage_warnings(state, report)
                            if report['kind'] == 'main':
                                self.qualify(db, state, report)
                if report['kind'] == 'bisect' and (state.get('bisect') or {}).get('sha') == report['candidate_sha']:
                    state.pop('bisect', None)
                self.enqueue(db, {'type': 'run', 'id': f'run:{report["id"]}', 'run': report['id']},
                             report['finished'])
                self.save(db, state)
            current = (state.get('current') or {}).get('id')
        if current:
            self.pointer(current)
        return report

    def qualify(self, db, state, report):
        """Accumulate the candidate contract's samples; promote qualified rows into the next epoch."""
        evidence = report.get('qualification')
        if not evidence or report['status'] == 'red':
            # A red gate run is no evidence that the candidate's counts are steady.
            return
        pool = state.get('qualifying') or {}
        if pool.get('contract') != evidence['contract']:
            pool = {'contract': evidence['contract'], 'rows': {}}
        rows = {}
        for row_id, sample in evidence['rows'].items():
            rows[row_id] = {'spec': sample['spec'], 'rules': sample['rules'],
                            'samples': qualifying_samples(pool, evidence, row_id, sample, report)}
        state['qualifying'] = pool | {'rows': rows, 'source': evidence['source']}
        anchor = state.get('anchor')
        if anchor:
            self.next_epoch(db, state, report, anchor)

    def next_epoch(self, db, state, report, anchor):
        pool = state['qualifying']
        ready = {row_id: row for row_id, row in pool['rows'].items()
                 if len(row['samples']) == QUALIFYING_SAMPLES and all(
                     steady(rule, [sample['values'][key] for sample in row['samples']])
                     for key, rule in row['rules'].items())}
        anchored = {row_id for row_id, row in pool['rows'].items() if row['rules'].keys() & anchor['values'].keys()}
        best = state.get('best', {})
        # Anchored metrics keep their values. Each must be measured in this run under the anchor's
        # contract, or be re-measured steadily by the candidate contract inside every reference.
        covered = {key for row_id in anchored & ready.keys() for key in ready[row_id]['rules']}
        if pool['contract'] == anchor['contract']:
            covered |= report['values'].keys()
        if anchored - ready.keys() or not anchor['values'].keys() <= covered:
            return
        for row_id in anchored & ready.keys():
            row = ready[row_id]
            for key, rule in row['rules'].items():
                if key not in anchor['values'] or rule in SECONDARY:
                    continue
                references = [anchor['values'][key]] + ([best[key]['values'][key]] if key in best else [])
                if any(comparison(rule, sample['values'][key], old)
                       for sample in row['samples'] for old in references):
                    return
        promoted = sorted(ready.keys() - anchored)
        if not promoted and pool['contract'] == anchor['contract']:
            return
        values = dict(anchor['values'])
        rules = {}
        for row in ready.values():
            for key, rule in row['rules'].items():
                rules[key] = rule
                if key not in anchor['values'] or rule in SECONDARY:
                    values[key] = median([sample['values'][key] for sample in row['samples']])
        ids = sorted({sample['id'] for row in ready.values() for sample in row['samples']})
        pinned = {'sha': report['candidate_sha'], 'contract': pool['contract'], 'source': pool['source'],
                  'values': values, 'ids': ids, 'finished': report['finished'], 'carried_from': anchor['sha'],
                  'note': f'qualified {", ".join(promoted) or "contract"} over {QUALIFYING_SAMPLES} samples'}
        state.setdefault('prior_epochs', []).append({'epoch': state['epoch'], 'anchor': anchor})
        state.update(epoch=state['epoch'] + 1, anchor=pinned, green=pinned, best=best | {
            key: pinned | {'values': {key: values[key]}} for key, rule in rules.items()
            if key not in anchor['values'] and rule not in SECONDARY})
        pool['rows'] = {row_id: row for row_id, row in pool['rows'].items() if row_id not in ready}
        self.event(db, report, [state['epoch']], 'epoch', RECIPIENTS[:1], epoch=state['epoch'],
                   promoted=promoted, contract=pool['contract'])

    def pointer(self, current):
        # A lock on the calling run keeps generation changes in order.
        destination = self.root / 'current'
        if destination.is_symlink() and os.readlink(destination) == f'runs/{current}':
            return
        temporary = self.root / f'.current-{current}'
        temporary.unlink(missing_ok=True)
        temporary.symlink_to(f'runs/{current}')
        os.replace(temporary, destination)
        sync_dir(self.root)

    def seed(self, reports, *, new_epoch=False, note):
        if len(reports) != 3 or len({report['id'] for report in reports}) != 3:
            raise ValueError('qualification requires three independent receipts')
        first = reports[0]
        if any(not r['complete'] or r['contract'] != first['contract'] or
               r['candidate_sha'] != first['candidate_sha'] or r['status'] not in ('unbaselined', 'green')
               or r['values'].keys() != first['values'].keys() for r in reports):
            raise ValueError('qualification requires complete same-SHA, same-contract receipts')
        pinned = reference(first)
        pinned.update(ids=[r['id'] for r in reports], note=note, values={})
        for key, rule in first['rules'].items():
            samples = [r['values'][key] for r in reports]
            if not steady(rule, samples):
                raise ValueError(f'{key} exceeded half the primary margin or did not agree exactly')
            pinned['values'][key] = median(samples)
        with self.transaction() as db:
            state = self.state(db)
            if bool(state.get('anchor')) != new_epoch:
                raise ValueError('explicit epoch change required for an existing anchor')
            if new_epoch:
                state.setdefault('prior_epochs', []).append({'epoch': state['epoch'], 'anchor': state['anchor']})
                state = {'epoch': state['epoch'] + 1, 'prior_epochs': state['prior_epochs']}
            state.update(anchor=pinned, green=pinned, best={
                key: pinned | {'values': {key: value}} for key, value in pinned['values'].items()
                if first['rules'][key] not in SECONDARY})
            self.save(db, state)
