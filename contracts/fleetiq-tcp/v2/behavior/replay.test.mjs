import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import { isDeepStrictEqual as equal } from 'node:util';

const read = file => JSON.parse(readFileSync(new URL(file, import.meta.url), 'utf8'));
const model = read('model.json');
const traces = read('traces.json');
const pins = read('trace.schema.json').properties;
const natural = x => Number.isSafeInteger(x) && x >= 0;

function ordered(previous, step) {
  if (!previous) return true;
  for (const key of ['elapsed_ms', 'order', 'event_id']) {
    if (previous[key] !== step[key]) return previous[key] < step[key];
  }
  return false;
}

// Interpret the published guard and effect vocabulary independently of the Rust oracle.
function replay(trace) {
  if (trace.version !== model.version || !equal(trace.pins, pins.pins.const) ||
      !equal(trace.clock, pins.clock.const) || !natural(trace.seed)) return 'pins';
  const records = trace.packet === 'batch' ? ['t800', 't801'] : ['t800'];
  if (!['batch', 't800'].includes(trace.packet)) return 'packet';
  const wait = trace.clock.receipt_wait_ms;
  const durable = { accepted: [], released: [], next_unreleased: 800 };
  const socket = { outstanding: [...records], eligible: [], uncertain: [], wire: null, deadline_ms: wait };
  const state = { durable, volatile: socket };
  if (!equal(state, trace.initial)) return 'initial';
  if (!trace.steps?.length) return 'steps';
  const seen = new Set();
  let previous;
  for (const step of trace.steps) {
    const { event_id: id, elapsed_ms: now, record: item } = step;
    if (!natural(now) || !natural(step.order) || typeof id !== "string" || !/^[a-zA-Z0-9_-]{1,48}$/.test(id) ||
        seen.has(id) || !ordered(previous, step)) return 'order';
    seen.add(id);
    previous = step;
    if (!Object.hasOwn(model.transitions, step.transition)) return 'transition';
    const rule = model.transitions[step.transition];
    for (const key of ['actor', 'choice', 'assertions']) {
      if (!equal(step[key], rule[key])) return key;
    }
    const before = structuredClone({ ...durable, ...socket });
    const guard = {
      session_open: item === null && socket.deadline_ms !== null,
      closed: socket.deadline_ms === null,
      before_deadline: now < socket.deadline_ms,
      pending: records.includes(item) && !durable.released.includes(item) && natural(now + wait),
      outstanding: socket.outstanding.includes(item),
      eligible: socket.eligible.includes(item),
      in_wire: socket.wire === item && item !== null,
      wire_empty: socket.wire === null,
      stored: durable.accepted.includes(item),
      unseen: !durable.accepted.includes(item) && !socket.uncertain.includes(item),
      unresolved: !socket.eligible.includes(item) && !socket.uncertain.includes(item) && socket.wire !== item,
    };
    if (!rule.guards.every(key => guard[key] === true)) return 'guard';
    for (const [region, changes] of [[durable, rule.durable], [socket, rule.volatile]]) {
      for (const action of changes) {
        const [field, op] = action.split('.');
        if (op === 'add') region[field] = [...region[field], item].sort();
        else if (op === 'remove') region[field] = region[field].filter(x => x !== item);
        else if (action === 'advance_prefix') {
          while (durable.released.includes('t' + durable.next_unreleased)) durable.next_unreleased++;
        } else if (action === 'wire.set') socket.wire = item;
        else if (action === 'wire.clear') socket.wire = null;
        else if (action === 'arm_deadline') socket.deadline_ms = now + wait;
        else if (action === 'clear_deadline_if_idle') {
          if (!socket.outstanding.length) socket.deadline_ms = null;
        } else if (action === 'clear_session') {
          Object.assign(socket, { outstanding: [], eligible: [], uncertain: [], wire: null, deadline_ms: null });
        } else throw new Error(action);
      }
    }
    const after = { ...durable, ...socket };
    for (const key of rule.preserve) {
      if (key === 'remaining_deadline' && !socket.outstanding.length) continue;
      const field = key === 'remaining_deadline' ? 'deadline_ms' : key;
      assert.deepEqual(after[field], before[field]);
    }
    if (rule.reply === 'eligible') assert(socket.eligible.includes(item));
    if (rule.reply === 'emit') assert(before.eligible.includes(item) && durable.accepted.includes(item));
    if (rule.reply === 'withhold') assert(!socket.eligible.includes(item));
    if (!equal(state, step.expected)) return 'state';
  }
  return 'pass';
}

test('every transition is exercised and resolves to a P34 anchor', () => {
  const anchors = read('../requirements.json').anchors.map(a => a.id);
  const used = new Set(Object.values(traces).flatMap(t => t.steps.map(s => s.transition)));
  assert.deepEqual(used, new Set(Object.keys(model.transitions)));
  for (const rule of Object.values(model.transitions)) {
    assert(anchors.includes(rule.requirement));
    assert(rule.assertions.every(id => Object.hasOwn(model.assertions, id)));
  }
});

for (const [name, trace] of Object.entries(traces)) {
  test(name, () => assert.equal(replay(JSON.parse(JSON.stringify(trace))), 'pass'));
}
for (const patch of read('rejections.json')) {
  test(patch.case + patch.path + ' rejects ' + patch.reject, () => {
    const input = structuredClone(traces[patch.case]);
    const path = patch.path.slice(1).split('/');
    const field = path.pop();
    const parent = path.reduce((object, key) => object[key], input);
    assert(Object.hasOwn(parent, field));
    parent[field] = patch.value;
    assert.equal(replay(input), patch.reject);
  });
}
