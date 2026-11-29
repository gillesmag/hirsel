
function makeEventGroup(valueRoot, valueDefs, payloadRoot, payloadDefs) {
  const readValue = compileReader(valueRoot, valueDefs, false);
  const readPayload = compileReader(payloadRoot, payloadDefs, false);
  return (bytes, raw = false) => {
    const r = new Reader(bytes);
    const tag = r.count();
    if (tag > 1) throw new Malformed('invalid event value tag');
    const start = r.at;
    if (tag === 1) readValue(r);
    const value = tag === 1 ? bytes.subarray(start, r.at) : undefined;
    const count = r.count();
    if (count > 64) throw new Malformed('invalid event count');
    const events = [];
    let previous = -1;
    for (let i = 0; i < count; i++) {
      const order = r.count();
      if (order <= previous || order >= 64) throw new Malformed('invalid event order');
      previous = order;
      const start = r.at;
      const decoded = readPayload(r);
      events.push({order, payload: raw ? bytes.slice(start, r.at) : decoded});
    }
    r.done();
    return {value, events};
  };
}
