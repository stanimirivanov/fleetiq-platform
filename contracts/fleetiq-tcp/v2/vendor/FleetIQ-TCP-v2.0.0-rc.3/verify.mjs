// FleetIQ TCP v2.0.0-rc.3 fixture checks. Run with Node.js, no packages or network.
import assert from 'node:assert/strict';
import { createHash, verify } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { dirname, join } from 'node:path';

const root = dirname(fileURLToPath(import.meta.url));
const read = file => readFileSync(join(root, file));
const sha = data => createHash('sha256').update(data).digest();
const hex = data => data.toString('hex');
function bytes(s) {
  const clean = s.replace(/\s+/g, '');
  assert.match(clean, /^(?:[0-9a-f]{2})*$/i);
  return Buffer.from(clean, 'hex');
}
function json(file) {
  const doc = JSON.parse(read(file));
  assert.equal(doc.protocol, 'FleetIQ TCP', file);
  assert.equal(doc.version, '2.0.0-rc.3', file);
  return doc;
}
const checksums = read('SHA256SUMS').toString().trimEnd().split('\n');
const covered = new Set();
for (const line of checksums) {
  const [digest, file] = line.split('  ');
  assert.match(file, /^(?:(?:registries|vectors)\/)?[\w-]+\.[\w]+$/);
  assert(!covered.has(file));
  covered.add(file);
  assert.equal(hex(sha(read(file))), digest, file);
}
const index = json('registries/index.json');
const catalog = json('vectors/index.json');
const registry = name => json('registries/' + name + '.json');
const wire = registry('wire');
const ops = registry('operations');
const events = registry('events');
const acq = registry('acquisition');
const diagnostics = registry('diagnostics');
for (const file of Object.keys(index.files)) assert(covered.has('registries/' + file));
for (const file of ['SPECIFICATION.md','SPECIFICATION.html','README.md','verify.mjs',
                    'registries/index.json','vectors/index.json','RELEASE-NOTES.md','JOINT-TESTS.md']) assert(covered.has(file));
const suites = {};
for (const [name, entry] of Object.entries(catalog.suites)) {
  const file = 'vectors/' + entry.file;
  assert(covered.has(file));
  const suite = suites[name] = json(file);
  assert.equal(suite.suite, name);
  for (const [key, count] of Object.entries(entry.collections))
    assert.equal(Object.keys(suite[key]).length, count, name + '.' + key);
}
assert.equal(Object.keys(suites).length, 18);
function unique(values, n) {
  assert.equal(values.length, n);
  assert.equal(new Set(values).size, n);
}
const independent = index.independent_registries;
unique(Object.keys(index.types), 13);
for (const [id, name] of Object.entries(index.types)) assert.equal(wire.packets[id].name, name);
unique(index.optional_tlv.assignments.map(x => x.tag), 6);
unique(diagnostics.entries.map(x => x.id), 51);
for (const d of diagnostics.entries) assert.equal(d.bytes * 8, +d.type.slice(1));
assert.deepEqual(events.events.map(x => x.code), independent.event_codes.assigned);
assert.deepEqual(events.alarms.map(x => x.code), independent.alarm_codes.assigned);
assert.deepEqual(events.alarms, suites.alarm.registry);
assert.deepEqual(ops.result.statuses, independent.result_statuses);
assert.deepEqual(wire.receipt.outcomes, independent.receipt_outcomes);
assert.deepEqual(ops.exact_reference_sources, suites.boundaries.scenarios.at(-1).independent_sources);
unique(ops.operations.map(x => x.opcode), 9);
unique(ops.settings.map(x => x.key), 2);
unique(index.capabilities.bits.map(x => x.bit), 20);
let known = 0;
for (const {bit, mask, name} of index.capabilities.bits) {
  assert.equal(1 << bit, +mask);
  assert.equal(ops.capabilities[mask], name);
  known |= +mask;
}
assert.equal(known, +index.capabilities.known_mask);
for (const op of ops.operations) {
  const masks = op.conditional_masks ?? [op];
  for (const row of masks) {
    const m = Number(row.required_mask);
    assert.equal(m & known, m);
    assert(m & 0x40);
  }
  if (+op.opcode === 3) assert.deepEqual(masks.map(x => +x.required_mask), [0x240,0x260]);
  if ([256,257].includes(+op.opcode)) {
    assert.equal(masks.length, 5);
    for (const r of masks) {
      const expected = +r.format === 1 ? 0x4d0 :
        0x180d0 | (r.every_frame ? 0x20000 : 0) | (r.independent ? 0x40000 : 0);
      assert.equal(+r.required_mask, expected);
    }
  }
}
function layouts(x) {
  if (!x || typeof x !== 'object') return;
  if (x.bytes && x.fields) {
    let pos = 0;
    for (const f of x.fields) {
      assert.equal(f.offset, pos, f.name);
      pos += /^[iu]/.test(f.type) ? Number(f.type.slice(1))/8 : +f.type;
    }
    assert.equal(pos, x.bytes);
  }
  for (const v of Object.values(x)) layouts(v);
}
for (const section of [wire,events,ops,acq]) layouts(section);
assert.deepEqual([wire.record.header.bytes, wire.can.sample_prefix.bytes, wire.gps.bytes,
  wire.metadata.prefix.bytes,wire.status.prefix.bytes,wire.receipt.layout.bytes,
  ops.result.prefix.bytes,acq.native.header.bytes], [24,12,28,17,26,26,11,40]);
assert.deepEqual(events.events.map(e => e.bytes), [10,16,12,12,16,12]);
console.log('PASS  ' + checksums.length + ' checksums, 7 registry files, 18 vector suites');

function crc(buf) {
  let n = 0;
  for (const b of buf) {
    n ^= b;
    for (let i=0; i<8; i++) n = (n >>> 1) ^ ((n & 1) ? 0xa001 : 0);
  }
  return n;
}
assert.equal(crc(Buffer.from('123456789')), 0xbb3d);
const types = Object.keys(index.types).map(Number);
const exceptions = new Map(catalog.envelope_exceptions.map(e =>
  [[e.suite,e.case,e.field].join('/'), e.expect]));
const records = new Set(), receipts = [], frames = new Map();
let streams = 0, envelopes = 0, negative = 0, signatures = 0, invalidSignatures = 0;

// The signed fixtures embed a deterministic eight-key map with scalar values.
function scalar(b, state) {
  const head = b[state.pos++], type = head >> 5, short = head & 31;
  assert([0,2,3].includes(type) && short < 28);
  let n = BigInt(short);
  if (short >= 24) {
    const width = 1 << (short-24);
    n = 0n;
    for (let i=0;i<width;i++) n = n*256n + BigInt(b[state.pos++]);
    assert(n >= [24n,256n,65536n,4294967296n][short-24]);
  }
  if (type === 0) return n;
  assert(n <= BigInt(b.length - state.pos));
  const value = b.subarray(state.pos, state.pos += Number(n));
  return type === 2 ? value : value.toString('ascii');
}
function checkCommand(body, suite, id) {
  if (id === 'command/unsigned/hex') {
    assert.notEqual(body[0],0xd2);
    return;
  }
  assert.equal(hex(body.subarray(0,8)), 'd28446a201280441', id);
  assert.equal(body[9], 0xa0);
  assert.equal(hex(body.subarray(-66,-64)), '5840');
  const st = {pos:10};
  const payload = scalar(body,st);
  assert.equal(st.pos, body.length-66);
  const structure = Buffer.concat([bytes('846a'),Buffer.from('Signature1'),
    body.subarray(2,9),bytes('43'+ops.command.external_aad_hex),body.subarray(10,-66)]);
  const key = (suite.state ?? suite.defaults).verification_key_pem;
  const valid = verify('sha256',structure,{key, dsaEncoding:'ieee-p1363'},body.subarray(-64));
  assert.equal(valid, id !== 'command/invalid_signature/hex', id);
  if (valid) signatures++; else invalidSignatures++;
  const cursor = {pos:1}, map = {};
  assert.equal(payload[0],0xa8);
  for (let k=1; k<=8; k++) {
    assert.equal(payload[cursor.pos++], k);
    map[k] = scalar(payload,cursor);
  }
  assert.equal(cursor.pos,payload.length);
  return map;
}
function inspect(stream,id,suite) {
  const decoded = [];
  while (stream.length) {
    if (stream.length < 8) return 'length or partial';
    assert.equal(stream.readUInt32BE(),0,id);
    const length = stream.readUInt32BE(4);
    if (length < 8 || length > 1268 || stream.length < 12 + length) return 'length or partial';
    const p = stream.subarray(0,12+length);
    stream = stream.subarray(p.length);
    assert.equal(p[8],0xf1);
    if (crc(p.subarray(8,-4)) !== p.readUInt32BE(p.length-4)) return 'CRC';
    const type=p[10], count=p[11], items=[];
    if (!count || count > 16 || p.at(-5) !== count) return 'item/count';
    let pos = 12;
    for (let i=0; i<count; i++) {
      if (pos+2 > p.length-5) return 'item/count';
      const n = p.readUInt16BE(pos);
      pos += 2;
      if (!n || n>1024 || pos+n>p.length-5) return 'item/count';
      items.push(p.subarray(pos,pos+n));
      pos += n;
    }
    if (pos !== p.length-5) return 'item/count';
    if (p[9] !== 2 || !types.includes(type)) return 'version or type';
    envelopes++;
    const frame = {type,items};
    decoded.push(frame);
    for (const r of items) {
      if ([16,17].includes(type) && r.length >= 12) {
        const digest = sha(Buffer.concat([p.subarray(8,11),r])).subarray(0,16);
        records.add(hex(Buffer.concat([r.subarray(0,1),r.subarray(4,12),digest])));
      }
      if (type === 32) {
        assert.equal(r.length,26);
        receipts.push([id,hex(r.subarray(0,9))+hex(r.subarray(10))]);
      }
      if (type === 48) frame.command = checkCommand(r,suite,id);
    }
  }
  assert(!frames.has(id),id);
  frames.set(id, decoded);
}
function visit(x,path,suite) {
  if (!x || typeof x !== 'object') return;
  if (Array.isArray(x)) return x.forEach((v,i)=>visit(v,path+'['+i+']',suite));
  for (const [key,value] of Object.entries(x)) {
    if (!path && catalog.excluded_roots.includes(key)) continue;
    if (catalog.wire_fields.includes(key) && value && typeof value === 'string') {
      const id = [suite.suite,x.name ?? path,key].join('/');
      const b = bytes(value), size=x[key.replace('hex','bytes')] ?? x.octets;
      if (size != null) assert.equal(b.length,size,id);
      const outcome = inspect(b,id,suite);
      assert.equal(outcome,exceptions.get(id),id);
      if (outcome) { negative++; exceptions.delete(id); }
      streams++;
    } else visit(value,path ? path+'.'+key : key,suite);
  }
}
for (const suite of Object.values(suites)) visit(suite,'',suite);
assert.equal(exceptions.size,0);
assert.deepEqual([streams,envelopes,negative], [944,925,20]);
assert.equal(frames.get('base/coalesced/hex').length,2);
assert.equal(receipts.length,286);
assert.deepEqual(receipts.filter(([,k])=>!records.has(k)).map(([id])=>id),['base/bad_digest/hex']);
assert.equal(invalidSignatures,1);
console.log('PASS  '+streams+' packet/stream examples, '+envelopes+' recognized envelopes, '+negative+' framing or version exceptions');
console.log('PASS  '+receipts.length+' receipt entries including the unmatched digest, '+signatures+' valid test signatures and one deliberately invalid signature');

// Pair operation parameters with the actual signed bytes and terminal replies.
function pair(prefix, expectedCode) {
  const cmd = frames.get(prefix+'/command_hex')[0].command;
  const reply = frames.get(prefix+'/result_hex')[0];
  assert.equal(reply.type,49,prefix);
  const r = reply.items[0];
  assert.equal(r.readBigUInt64BE(0),cmd[4],prefix);
  assert.equal(BigInt(r.readUInt16BE(8)),cmd[7],prefix);
  assert.equal(r[10],Number(expectedCode),prefix);
  if (r[10]) assert.equal(r.length,11,prefix);
  return {cmd,data:r.subarray(11)};
}
for (const v of suites.operation.cases) {
  const {cmd,data} = pair('operation/'+v.name,v.expected_code);
  assert.equal(cmd[4],BigInt(v.command_id),v.name);
  assert.equal(cmd[7],BigInt(v.operation),v.name);
  assert.deepEqual(cmd[8],bytes(v.arguments),v.name);
  assert.deepEqual(data,bytes(v.success_data ?? ''),v.name);
}
const portable = suites['portable-can'];
const configs = new Map();
for (const c of portable.configurations) {
  const raw = bytes(c.hex);
  assert.equal(raw.length,c.bytes,c.name);
  configs.set(c.name,raw);
}
for (const r of portable.rejections) pair('portable-can/'+r.name,r.result_code);
for (const [i,f] of portable.flows.entries()) {
  const prefix = 'portable-can/flows['+i+'].';
  const stage = pair(prefix+'stage',0);
  const apply = pair(prefix+'apply',0);
  const get = pair(prefix+'readback',0);
  const raw = configs.get(f.config);
  assert.deepEqual([stage.cmd[7],apply.cmd[7],get.cmd[7]], [256n,257n,1n]);
  assert.equal(stage.cmd[8].readUInt16BE(6),2);
  assert.equal(stage.cmd[8].readUInt16BE(8),raw.length);
  assert.equal(stage.data.readUInt16BE(),Math.min(512,raw.length));
  assert.deepEqual(stage.cmd[8].subarray(10),raw.subarray(0,512));
  assert.equal(apply.cmd[8].readBigUInt64BE(),stage.cmd[4]);
  assert.deepEqual(apply.cmd[8].subarray(8),raw.subarray(512));
  assert.deepEqual(apply.data,get.cmd[8]);
  assert.deepEqual(get.data.subarray(0,6),get.cmd[8]);
  assert.equal(get.data.readUInt16BE(6),2);
  assert.deepEqual(get.data.subarray(8),raw);
}
const limits=suites['acquisition-limits'];
const edges = limits.preflight.filter(x=>x.name.startsWith('Ceiling '));
assert.deepEqual(edges.map(e=>bytes(e.config_hex).length),[511,512,513]);
assert.deepEqual(edges.map(e=>e.expected),['eligible','eligible','too_large']);
for (const e of edges) {
  const b = bytes(e.config_hex);
  assert.equal(e.bytes,b.length);
  assert.equal(6+e.periodic_exact*8+e.periodic_range*12+e.change8_exact*11,b.length);
  assert.equal(b[5],e.periodic_exact+e.periodic_range+e.change8_exact);
}
for (const suite of [suites.compatibility,suites.offline]) {
  for (const row of suite.cases ?? suite.scenarios) {
    for (const ref of row.inputs ?? row.fixtures) {
      const [alias,name]=ref.split(':');
      if (alias==='new') assert(suite.new[name],ref);
      else {
        const source=suites[suite.files[alias].replace(/\.json$/,'')];
        assert(source.packets?.[name] || source.cases?.some(x=>x.name===name),ref);
      }
    }
  }
}
const spec=read('SPECIFICATION.md').toString('utf8');
const example=spec.split('### 2.3 ')[1].split('```text\n')[1].split('```')[0];
const names=['hello','welcome','two_buses','two_buses_receipt'];
const parts=example.trim().split(/\n\n/);
assert.equal(parts.length,4);
for (const [i,p] of parts.entries()) {
  const dump=bytes(p.slice(p.indexOf('\n')));
  assert.deepEqual(dump,bytes(suites.base.cases.find(x=>x.name===names[i]).hex));
}
const sample=frames.get('base/two_buses/hex')[0].items[0];
assert.equal(sample[3],2);
let off=wire.record.header.bytes;
for (const bus of [0,1]) {
  assert.equal(sample[off],3);
  const end=off+3+sample.readUInt16BE(off+1);
  assert.equal(sample[off+3],bus);
  assert.equal(sample[off+4],bus+1);
  assert.equal(sample[off+5],1);
  const frame=sample.subarray(off+6,end);
  assert.equal(frame.readUInt32BE(),0x301);
  assert.equal(frame.readUInt32BE(4),bus?5:0);
  assert.equal(frame.readUInt16BE(8),bus?1:500);
  assert.equal(frame[10],bus?0x53:0);
  assert.equal(frame[11],bus?12:8);
  assert.equal(frame.length,12+frame[11]);
  off=end;
}
assert.equal(off,sample.length);
console.log('PASS  '+suites.operation.cases.length+' operations, '+portable.flows.length+' portable round trips, boundary sizes, scenario links and the published two-bus example');

assert(covered.has('vectors/'+catalog.packet_map));
const map = json('vectors/'+catalog.packet_map).entries;
unique(map.map(x => x.file+'#'+x.pointer), streams);
for (const row of map) {
  let obj = suites[row.file.replace(/\.json$/,'')];
  for (const p of row.pointer.slice(1).split('/'))
    obj = obj[p.replace(/~1/g,'/').replace(/~0/g,'~')];
  const b = bytes(obj);
  assert.equal(b.length,row.bytes);
  assert.equal(hex(sha(b)),row.sha256);
}
console.log('PASS  '+streams+' packet map pointers and byte hashes');

// The v2 checks below deliberately distinguish an item error from loss of identity.
const recovery=registry('recovery');
assert.equal(index.wire.major,'0x02');
assert.equal(ops.command.external_aad_hex,'F10230');
assert.equal(recovery.control.request.bytes,10);
assert.equal(recovery.control.ack.bytes,11);
assert.equal(recovery.custody.identity_prefix_bytes,12);
assert.equal(recovery.control.request.type,'0x05');
assert.equal(recovery.control.ack.type,'0x06');
layouts(recovery.control);
function get(id) {
  const x=frames.get(id);
  assert(x && x.length===1,id);
  return x[0];
}
function pk(s,k,field='hex') {return get(s+'/packets.'+k+'/'+field);}
function recordKey(x) {return hex(x.subarray(0,1))+hex(x.subarray(4,12));}
function rd(t,x) {return sha(Buffer.concat([Buffer.from([241,2,t]),x])).subarray(0,16);}
function safeIds(t,rows) {
  const keys=new Set();
  for(const r of rows) {
    if(r.length<12 || r[0]!==Number(t===16) || r.readUInt32BE(4)===0) return false;
    const k=recordKey(r);
    if(keys.has(k))return false;
    keys.add(k);
  }
  return true;
}
let checkedReceipts=0, mixed=0, changed=0;
for(const [s,d] of Object.entries(suites)){
  const entries = Array.isArray(d.packets) ? d.packets.map(x=>[x.name,x]) :
    Object.entries(d.packets??{}).map(([k,x])=>['packets.'+k,x]);
  for(const c of d.cases??[])entries.push([c.name,c]);
  if(s==='compatibility')entries.push(['new.can_flag',d.new.can_flag]);
  for(const [name,c] of entries) {
    if(!c.hex && !c.packet_hex)continue;
    const path=s+'/'+name+'/';
    const id=path+(c.hex?'hex':'packet_hex');
    const f=frames.get(id)?.[0];
    if(!f || ![16,17].includes(f.type)) continue;
    const ok=safeIds(f.type,f.items);
    if(!ok){assert.match(c.expected,/^close/,id); assert(!c.receipt_hex);continue;}
    assert(!/^close/.test(c.expected),id);
    if(!c.receipt_hex)continue;
    const answer=get(path+'receipt_hex');
    assert.equal(answer.type,32);
    assert.equal(answer.items.length,f.items.length,id);
    unique(answer.items.map(x=>hex(x.subarray(0,9))),f.items.length);
    for(const [i,r] of f.items.entries()){
      const a=answer.items.find(x=>hex(x.subarray(0,9))===recordKey(r));
      assert(a,id);
      const digest=rd(f.type,r);
      assert.deepEqual(a.subarray(10),digest,id);
      const stated=(c.expected_events??c.events??c.records)?.[i];
      const shown=stated?.digest_hex??stated?.digest;
      if(shown)assert.deepEqual(bytes(shown),digest,id);
      const disposition=c.item_outcomes?.[i]??(c.expected==='quarantined'||name==='new.can_flag'?'QUARANTINED':'ACCEPTED');
      assert.equal(a[9],disposition==='QUARANTINED'?1:0,id);
      if(r.length<24) assert.equal(a[9],1);
      checkedReceipts++;
    }
    if(c.expected==='mixed')mixed++;
    if(c.item_outcomes && ['base','event','alarm','diagnostic','acquisition','backpressure'].includes(s))changed++;
  }
}
assert.equal(changed,82);
assert.equal(mixed,6);
assert.equal(pk('delivery','identity_only').items[0].length,12);
assert.equal(pk('delivery','short_identity').items[1].length,11);
assert.deepEqual(pk('delivery','mixed_three','receipt_hex').items.map(x=>x[9]),[0,1,0]);
assert.deepEqual(get('acquisition/bad_second/receipt_hex').items.map(x=>x[9]),[0,1]);
assert.equal(get('compatibility/new.old_receipt/hex').items[0][9],0);
assert.equal(get('acquisition/wrong_slot/receipt_hex').items[0][9],1);
assert.deepEqual(get('compatibility/new.old_receipt/hex').items[0].subarray(10),
  get('acquisition/wrong_slot/receipt_hex').items[0].subarray(10));
for(const [name,title] of [['replace','QUEUE_RESET'],['replace_ack','QUEUE_RESET_ACK']]){
  const dump=spec.split(title+'   ')[1].split(' bytes\n')[1].split(/\n\n|\n```/)[0];
  assert.deepEqual(bytes(dump),bytes(suites.reset.packets[name].hex));
}
const resets=suites.reset;
for(const [name,example] of Object.entries(resets.packets)) {
  const {type,items}=pk('reset',name);
  if(![5,6].includes(type)) continue;
  const r=items[0];
  const valid=items.length===1 && r.length===(type===5?10:11) &&
    r[0]<=1 && r[1]<=5 && r.readUInt32BE(2)>0 && r.readUInt32BE(6)===0 &&
    (type===5 || r[10]<=2);
  assert.equal(valid,example.expected!=='close_no_effect',name);
  if(!valid)continue;
  if(type===6) {
    assert.deepEqual(r.subarray(0,10),pk('reset',example.echo_of).items[0]);
    assert.equal(r[10],example.status);
    assert.equal(example.expected,['confirmed','superseded','conflict'][r[10]]);
  } else {
    assert.deepEqual([r[0],r[1],r.readUInt32BE(2),r.readUInt32BE(6)],
      [example.queue,example.reason,example.reset_boot,example.first_sequence]);
  }
}
// Execute each reset trace against a small reference model, one scope per queue.
for (const flow of resets.scenarios) {
  const history={...flow.prior_boot}, epoch={...flow.mqtt_boundary}, declarations={};
  const held={},sent={},committed=new Set();
  let active=1,updates=0;
  for(const step of flow.steps){
    const [act,k,a]=step.split(' ');
    if(act==='lose'){for(const q of Object.keys(sent))delete sent[q]; continue;}
    if(act==='restart'){active++;for(const q of Object.keys(sent))delete sent[q];continue;}
    const f=pk('reset',k), r=f.items[0], q=r[0];
    if(act==='data'){
      assert(!held[q],flow.name);
      const b=r.readUInt32BE(4);
      if(b<(epoch[q]??0))assert(committed.has(hex(r)));
      committed.add(hex(r));history[q]=Math.max(b,history[q]??0);
      continue;
    }
    const b=r.readUInt32BE(2);
    if(act==='hold'){
      assert.equal(f.type,5);
      if(held[q])assert(b>held[q].readUInt32BE(2));
      held[q]=r;delete sent[q];continue;
    }
    if(['ack','ignore','retired'].includes(act)){
      assert.equal(f.type,6);
      const socket=act==='retired'?active-1:active;
      const matches=sent[q]===socket && held[q]?.equals(r.subarray(0,10)) && r[10]===0;
      assert.equal(Boolean(matches),act==='ack',step);
      if(matches){delete held[q];delete sent[q];}
      else assert(held[q]);
      continue;
    }
    assert(['send','no_commit','conflict','stale'].includes(act),step);
    assert.equal(f.type,5);
    if(act==='no_commit'){assert.deepEqual(held[q],r);continue;}
    let status=0;
    if(b<(epoch[q]??0))status=1;
    else if(b===epoch[q]){
      if(declarations[q] && !declarations[q].equals(r))status=2;
    }else if(b<=(history[q]??0))status=2;
    else{epoch[q]=b;updates++;}
    if(status===0)declarations[q]=r;
    const resp=pk('reset',a??resets.packets[k].ack).items[0];
    assert.deepEqual(resp.subarray(0,10),r);
    assert.equal(status,resp[10],step);
    if(act==='send'){assert.deepEqual(held[q],r);sent[q]=active;}
    else assert.equal(status,act==='stale'?1:2);
  }
  assert.equal(Object.keys(held).length,0,flow.name);
  const expectedUpdates=['mqtt_first','overlap_with_history'].includes(flow.name)?0:
    ['both_queues','newer_supersedes'].includes(flow.name)?2:1;
  assert.equal(updates,expectedUpdates,flow.name);
}
const profiles=suites.delivery.scenarios;
const timers=recovery.timers;
assert.deepEqual([timers.receipt_wait_s,timers.assembly_s,timers.idle_ping_s,timers.reconnect_cap_s],[30,30,120,900]);
for (const s of profiles) {
  if(s.trials){
    const qualified=new Set();
    for(const t of s.trials){
      const isolated=pk('delivery',t.isolated), other=pk('delivery',t.other);
      assert.equal(isolated.items.length,1);
      assert.notEqual(recordKey(isolated.items[0]),recordKey(other.items[0]));
      assert(t.proof_connection>t.failed_connection);
      if(t.matching_terminal)qualified.add(t.failed_connection);
    }
    assert.equal(qualified.size,s.name==='all_receipts_off'?0:recovery.stuck.recommended_qualifying_connections);
    if(qualified.size)assert.equal(s.retry_after_s,recovery.stuck.recommended_retry_interval_s);
  }
  if(s.name==='receipt_timer')assert.equal(s.expires_s,s.complete_send_s+timers.receipt_wait_s);
  if(s.name==='assembly_timer')assert.equal(s.expires_s,s.first_byte_s+timers.assembly_s);
  if(s.name==='idle_probe')assert.equal(s.probe_s,s.last_traffic_s+timers.idle_ping_s);
  if(s.name==='backoff_cap')assert.equal(Math.min(s.proposed_delay_s,timers.reconnect_cap_s),s.maximum_delay_s);
  if(s.name==='restart_behind_stuck'){
    const done=new Set(s.terminal_before_restart.map(k=>hex(pk('delivery',k).items[0])));
    assert.deepEqual(s.after_restart.filter(k=>!done.has(hex(pk('delivery',k).items[0]))),[s.pending]);
  }
}
assert.equal(pk('delivery','urgent').items[0][1],2);
for(const [n,g] of [['stuck_gauge',1],['all_clear',0]]){
  const r=pk('delivery',n).items[0];
  assert.equal(r.readUInt16BE(27),0xd603);assert.equal(r.readUInt32BE(31),g);
}
function report(name) {
  const r=pk('switching',name).items[0];
  assert.equal(r[24],4);assert.equal(r.readUInt16BE(25),16);
  assert.equal(r.readUInt16BE(27),0x102);
  return [r[29],r[30],r.readUInt32BE(31),r.readUInt32BE(35),r.readUInt32BE(39)];
}
const sw=suites.switching.scenarios;
const forced=sw.find(x=>x.name==='forced_switch');
const discarded=forced.stored.filter(n=>!forced.known_terminal.includes(n) && n<forced.boundary);
assert.deepEqual(discarded,forced.local_discard);
assert.deepEqual(report('forced_t'),[1,4,discarded[0],discarded.at(-1),discarded.length]);
assert.deepEqual(discarded.filter(n=>!forced.fleet_terminal.includes(n)),forced.missing_candidates);
assert.deepEqual(report('forced_e'),[0,4,690,691,2]);
assert.deepEqual(report('overwrite_unknown'),[1,1,5100,5110,0]);
const qReply=pk('switching','quarantined_report').items[0];
const accepted=pk('switching','forced_t','receipt_hex').items[0];
assert.equal(qReply[9],1);assert.equal(accepted[9],0);
assert.deepEqual(qReply.subarray(0,9),accepted.subarray(0,9));
assert.deepEqual(qReply.subarray(10),accepted.subarray(10));
for(const c of sw.filter(x=>x.mqtt_terminal)){
  const spans=[...c.mqtt_terminal,...c.tcp_terminal],missing=[];
  for(let n=1;n<=9001;n++)if(!spans.some(([a,b])=>n>=a && n<=b))missing.push(n);
  assert.deepEqual(missing,c.missing_candidates,c.name);
}
for (const probe of suites.operation.size_probes) {
  const body=bytes(probe.body_hex);
  assert.equal(body.length,probe.item_bytes);
  assert.equal(body.length<=1024,probe.within_bound);
  checkCommand(body,suites.operation,probe.name);
}
console.log('PASS  '+checkedReceipts+' directly paired outcomes, '+mixed+' mixed packets, '+resets.scenarios.length+' reset traces, timer and switch checks, 3 signed size probes');


// Pin order, JSON pointers and decoded octets to the reviewed rc.2 corpus.
const inherited = catalog.inheritance;
assert.equal(inherited.baseline, '2.0.0-rc.2');
assert.equal(inherited.zip_sha256, 'c94ce2c50e75bc914f976a908ce1485a5c8ad42f675a8b72748c05190377d7e7');
assert.equal(inherited.unchanged_fields, 944);
assert.equal(map.length, inherited.unchanged_fields);
const lines = map.map(r => r.file + '#' + r.pointer + ' ' + r.sha256 + '\n');
assert.equal(hex(sha(lines.join(''))), inherited.ordered_pointer_digest_sha256);
assert.equal(inherited.ordered_pointer_digest_sha256, '734cff6914af9e95241deaafb457d37dc83102b7f48c498e5c6c53f546ab2baf');
assert.equal(hex(sha(lines.slice(0,933).join(''))), '0457f6586baf5466521c8bc0e366cfbd3966ba641848296411078c867a5266f8');
assert(map.slice(933).every(r => r.file === 'continuity.json'));
for (const tab of Object.values(catalog.suites))
  assert.equal(map.filter(r => r.file === tab.file).length, tab.packet_or_stream_fields);
assert.equal(inherited.continuity_scenarios,44);
const baselineCases = suites.continuity.scenarios.slice(0,44)
  .map(({name,kind,input,expected}) => ({name,kind,input,expected}));
assert.equal(hex(sha(JSON.stringify(baselineCases))),inherited.continuity_inputs_and_outcomes_sha256);
assert.equal(inherited.continuity_inputs_and_outcomes_sha256,'e345560be1b39f44886627f8710eeaa0c3648bd398cdde1b5a58f1eaaba66196');
console.log('PASS  All 944 rc.2 packet and stream fields and 44 continuity inputs and outcomes preserved');

const continuity = suites.continuity;
const policy = recovery.stuck;
assert.deepEqual([policy.scope,policy.selection,policy.failed_retry_limit,policy.rolling_window_s,
  policy.initial_eligibility_after_mark_s,policy.success_wait_s,policy.uncertain_elapsed_wait_from_recovery_s],
  ['device','round_robin_eligible',1,3600,3600,0,3600]);
assert.deepEqual(recovery.reconnect.outcomes,['ACCEPTED','QUARANTINED']);
assert.equal(recovery.switch.max_unresolved_forced_per_queue,1);
assert.equal(recovery.switch.forced_switch_requires_separate_authorization,true);
assert.equal(recovery.gaps.observations_required,2);
assert.equal(recovery.service.boot_max,0xffffffff);
assert.equal(recovery.service.replacement_reason_code,'0x00');
assert.equal(recovery.service.automatic_retirement,false);
assert.equal(recovery.control.reasons[recovery.service.replacement_reason_code],recovery.service.replacement_reason);

function fixture(ref) {
  const keys=ref.split('.');
  assert([2,3].includes(keys.length),ref);
  return pk(...keys);
}
function one(ref, type) {
  const f=fixture(ref);
  assert.equal(f.type,type,ref);
  assert.equal(f.items.length,1,ref);
  return f.items[0];
}
function matchesCopy(f, r, a) {
  return recordKey(r)===hex(a.subarray(0,9)) && rd(f.type,r).equals(a.subarray(10));
}
function ackStatus(req, ack) {
  const r=one(req,5), a=one(ack,6);
  assert.equal(r.length,10);
  assert.equal(a.length,11);
  assert.deepEqual(a.subarray(0,10),r);
  assert.equal(r.readUInt32BE(6),0);
  assert(r.readUInt32BE(2)>0 && r[0]<=1);
  return recovery.control.ack.status[byteCode(a[10])];
}
function byteCode(n){return '0x'+n.toString(16).padStart(2,'0').toUpperCase();}
function statusValue(ref) {
  const r=one(ref,19);
  const x=continuity.packets[ref.split('.')[1]];
  assert.deepEqual([r.readUInt32BE(),r.readUInt32BE(4),r.readUInt32BE(8)],[x.boot,x.connection,x.revision]);
  assert.equal(r[21],0);
  assert.equal(r.readUInt32BE(22),0xffffffff);
  if(r[26]===0x85){
    assert.deepEqual([...r.subarray(26)],[0x85,0,3,255,24,24]);
    assert.equal(x.oldest,null);
    return {incomplete:true,boot:r.readUInt32BE()};
  }
  assert.equal(r.length,39);
  assert.deepEqual([...r.subarray(26,31)],[33,0,10,1,255]);
  const oldest=r.readUInt32BE(31), next=r.readUInt32BE(35);
  assert.deepEqual([oldest,next],[x.oldest,x.next]);
  assert(oldest<=next);
  return {oldest,next,boot:x.boot,connection:x.connection,revision:x.revision};
}
for(const label of ['resumed','received']){
  const x=continuity.packets[label], r=one('continuity.'+label,16);
  assert.deepEqual([r[0],r.readUInt32BE(4),r.readUInt32BE(8)],[x.queue,x.boot,x.sequence]);
  assert.deepEqual(r.subarray(24,-1),one('delivery.t800',16).subarray(24,-1));
  assert.equal(r.at(-1),x.boot);
  assert.equal(r.readBigUInt64BE(12),BigInt(1700000000000+x.boot*1000000+x.sequence));
}
function cutover(i) {
  let route=i.old, up=i.working, requested=false, work=i.old_work;
  let event=i.next_event, fixed=null, alarm=null;
  assert.equal(one('delivery.urgent',17).readUInt32BE(8),event);
  assert.equal(one('delivery.t800',16).readUInt32BE(8)+1,i.next_telemetry);
  return i.actions.map(action=>{
    switch(action) {
      case 'request': requested=true; break;
      case 'alarm':
        assert.equal(alarm,null);
        alarm=fixed ? i.new : i.old;
        event++;
        if(alarm===i.old)work=true;
        break;
      case 'lose_route': up=false;break;
      case 'restore_route': up=true;break;
      case 'drain_both': assert(up);work=false;break;
      case 'restart': fixed=structuredClone(fixed);break;
      default: assert.fail(action);
    }
    if(requested && !fixed && (!up || !work || !i.defer_until_drained))fixed=[event,i.next_telemetry];
    if(fixed && !work)route=i.new;
    const available=alarm===i.old ? up : alarm===i.new && route===i.new;
    return [fixed,alarm,available,route];
  });
}
function forcedGate(i) {
  assert(i.after_restart);
  const f=fixture(i.report), r=one(i.report,17);
  assert.equal(r[30],recovery.switch.forced_switch_reason);
  const a=i.receipt ? one(i.receipt,32) : null;
  const match=!!a && matchesCopy(f,r,a), accepted=match && a[9]===0;
  return {evidence_pending:!accepted,second_allowed:accepted,service_required:match && a[9]===1};
}
function rotation(i) {
  let q=i.initial_turns.slice(), blocked=null, running=null, began, previous=-Infinity;
  unique(q,q.length);
  for(const ref of q) assert.equal(fixture(ref).items.length,1);
  return i.steps.map(({at_s:t,action})=>{
    assert(t>=previous);previous=t;
    if(blocked!==null && t>=blocked)blocked=null;
    const ready=blocked===null && t>=i.marked_s+policy.initial_eligibility_after_mark_s && q.length>0;
    let turn=null;
    if(action==='start'){
      assert(ready && !running);
      turn=running=q[0];began=t;
    }else if(['timeout','interrupted_write','match'].includes(action)){
      assert(running && running===q[0]);
      turn=q.shift();running=null;
      if(action==='match'){
        assert(t-began<timers.receipt_wait_s);
        const f=fixture(turn),a=one(turn+'.receipt_hex',32);
        assert(matchesCopy(f,f.items[0],a) && a[9]<=1);
      }else{
        if(action==='timeout')assert.equal(t-began,timers.receipt_wait_s);
        q.push(turn);blocked=t+policy.rolling_window_s;
      }
    }else{
      assert(!running);
      switch(action){
        case 'restart_uncertain':blocked=t+policy.uncertain_elapsed_wait_from_recovery_s;break;
        case 'restart':q=structuredClone(q);break;
        case 'probe':assert(!ready);break;
        case 'ordinary_progress':assert.equal(policy.ordinary_traffic_blocked,false);break;
        case 'idle_disconnect':break;
        default:assert.fail(action);
      }
    }
    return {turn,blocked_until_s:blocked,remaining:q.length};
  });
}
function loadTest(i){
  let t=i.send_s, failures=0;
  while(t+timers.receipt_wait_s<i.duration_s){
    t+=timers.receipt_wait_s+policy.rolling_window_s;failures++;
  }
  return {failed_attempts:failures,ordinary_eligible:!policy.ordinary_traffic_blocked &&
    i.ordinary_ready_s>=i.send_s+timers.receipt_wait_s && i.ordinary_ready_s<t,
    next_stuck_s:t,remaining:i.eligible_per_queue.reduce((a,b)=>a+b,0)};
}
function backoff(i){
  const submitted=fixture(i.submitted), resp=fixture(i.reply);
  const expires=i.complete_send_s+timers.receipt_wait_s;
  assert(i.arrival_s<expires);
  const matched=submitted.items.filter(r=>i.current_socket && resp.type===32 &&
    resp.items.some(a=>a[9]<=1 && matchesCopy(submitted,r,a))).length;
  const remaining=submitted.items.length-matched;
  return {failures:matched?0:i.failures,remaining,receipt_deadline_s:remaining?expires:null,
          stuck_block_until_s:i.stuck_block_until_s};
}

function upgrade(i) {
  const decision=recovery.onboarding[i.condition];
  if(['continue_without_reset','preserve_next'].includes(decision))
    return {action:'continue',request:null,next:i.next};
  if(['reconcile','hold_and_reconcile'].includes(decision))
    return {action:'reconcile',request:null,next:i.next};
  if(decision==='declare_original_boot'){
    const original=one('reset.replace',5);
    assert(original.readUInt32BE(2)<i.boot);
    return {action:'declare_original',request:'reset.replace',next:i.next};
  }
  const request=({ERASED:'reset.changed_reason',INITIALIZE:'reset.first'})[decision];
  const r=one(request,5);
  assert.equal(recovery.control.reasons[byteCode(r[1])],decision);
  assert.equal(r.readUInt32BE(2),i.boot);
  return {action:'new_period',request,next:r.readUInt32BE(6)};
}
function gaps(i){
  let mode=recovery.gaps.baseline_by_history[i.history];
  if(i.history==='commissioned_late' && !i.explicit_commissioning)mode='suspend_and_recover';
  assert(['zero','first_valid_oldest','suspend_and_recover'].includes(mode));
  const suspended=mode==='suspend_and_recover';
  let baseline=mode==='zero'?0:null, last=0;
  const r=one(i.after_first_status,16);
  assert.equal(r[0],i.queue);
  assert(r.readUInt32BE(4)>=i.period_boot);
  const known=new Set(), observations=new Map(), candidates=new Set();
  for(const [a,b] of i.existing_terminal_inclusive){
    assert(a<=b && b<=200003);
    for(let n=a;n<=b;n++)known.add(n);
  }
  const series=i.observations.map((ref,index)=>{
    const x=statusValue(ref);
    assert.equal(x.boot,r.readUInt32BE(4));assert.equal(x.connection,1);
    if(!suspended && x.revision>last){
      last=x.revision;
      if(baseline===null)baseline=x.oldest;
      assert(x.oldest<=200003);
      for(const n of observations.keys())if(n>=x.oldest)observations.delete(n);
      for(let n=baseline;n<x.oldest;n++)if(!known.has(n)){
        const times=(observations.get(n)||0)+1;
        observations.set(n,times);
        if(times>=recovery.gaps.observations_required)candidates.add(n);
      }
    }
    if(!index)known.add(r.readUInt32BE(8));
    return [...candidates];
  });
  candidates.delete(i.late_terminal);
  return {baseline,unknown_prefix:baseline>0?[0,baseline-1]:null,suspended,candidates_by_step:series,after_late:[...candidates]};
}
function service(i) {
  const refusal=ackStatus(i.request,i.negative);
  assert(recovery.service.after.includes(refusal));
  const held=one(i.held,16), original=one(i.request,5);
  assert.equal(held[0],original[0]);
  assert.equal(held.readUInt32BE(4),original.readUInt32BE(2));
  const actual=[i.local_high,i.fleetiq_high].every(h=>Number.isSafeInteger(h) && h>=0 && h<i.proposed_boot)
    && Number.isSafeInteger(i.proposed_boot) && i.proposed_boot<=recovery.service.boot_max;
  const authorized=i.active_exact_refusal && i.reconciliation_exhausted && i.local_operator && i.trusted_identity && actual;
  let state=i.active_exact_refusal?'hold':'ignore', declaration=null, heldStatus=null, sendNew=null;
  let saved=null,sent=false,confirmed=false,retired=false,incomplete=false;
  for(const step of continuity.service_flows[i.sequence]){
    assert(authorized && state!=='held_again');
    switch(step){
      case 'persist':{
        assert(!saved);
        declaration='continuity.service';
        const req=one(declaration,5);
        assert.equal(req[0],original[0]);
        assert.equal(byteCode(req[1]),recovery.service.replacement_reason_code);
        assert.equal(req.readUInt32BE(2),i.proposed_boot);
        assert.equal(req.readUInt32BE(6),recovery.service.first_sequence);
        saved=Buffer.from(req);
        retired=true;state='await_confirmation';
        heldStatus='continuity.held_status';
        const x=statusValue(heldStatus);
        assert.equal(x.boot,i.proposed_boot);
        incomplete=x.incomplete;
        break;
      }
      case 'send':assert(saved && !sent);assert.deepEqual(saved,one(declaration,5));sent=true;break;
      case 'lost_reply':assert(sent);sent=false;break;
      case 'restart':assert(saved);sent=false;confirmed=false;break;
      case 'commit':{
        assert(confirmed);
        state='replaced';sendNew='continuity.resumed';
        const record=one(sendNew,16);
        assert.equal(record[0],held[0]);
        assert.equal(record.readUInt32BE(4),i.proposed_boot);
        assert.equal(record.readUInt32BE(8),0);
        assert.notEqual(recordKey(record),recordKey(held));
        assert.notDeepEqual(record.subarray(24),held.subarray(24));
        break;
      }
      default:{
        const a=one(step,6);
        assert(sent);
        if(!a.subarray(0,10).equals(saved))break;
        confirmed=ackStatus(declaration,step)==='CONFIRMED';
        if(!confirmed)state='held_again';
      }
    }
  }
  assert.equal(authorized,retired);
  return {state,declaration,held_period_retired:retired,preserve_evidence:true,send_retired:false,
    loss_report_incomplete:incomplete,held_status:heldStatus,other_queue_reset:false,send_new:sendNew};
}

// The five rc.3 scenarios use existing packet references and simulated service state.
function restartProof(i) {
  assert(!i.elapsed_known && !i.marks_survive && i.recovery_s>i.failed_s);
  const [suiteName,caseName]=i.proof_case.split('.');
  const {trials}=suites[suiteName].scenarios.find(c=>c.name===caseName);
  assert.equal(trials.length,i.proof_receipts_s.length);
  const replay=i.pending_from_release;
  const original=one(replay,16);
  const qualified=new Set();
  let marked=null, last=i.recovery_s;
  const counts=trials.map((trial,n)=>{
    const t=i.proof_receipts_s[n];
    assert(t>last);last=t;
    assert.deepEqual(one(suiteName+'.'+trial.isolated,16),original);
    const ref=suiteName+'.'+trial.other, other=fixture(ref), receipt=one(ref+'.receipt_hex',32);
    assert.notEqual(recordKey(other.items[0]),recordKey(original));
    assert(matchesCopy(other,other.items[0],receipt) && receipt[9]<=1);
    assert(trial.matching_terminal && trial.proof_connection>trial.failed_connection);
    qualified.add(trial.failed_connection);
    if(qualified.size===policy.recommended_qualifying_connections && marked===null)marked=t;
    return qualified.size;
  });
  assert(marked!==null);
  const shared=i.recovery_s+policy.uncertain_elapsed_wait_from_recovery_s;
  const own=marked+policy.initial_eligibility_after_mark_s, earliest=Math.max(shared,own);
  assert.deepEqual(one(i.saved_next_turn,16),original);
  return {replay,initial_stuck_count:0,qualifying_after_each:counts,
    shared_deadline_s:shared,marked_s:marked,record_deadline_s:own,earliest_retry_s:earliest,
    stuck_retry_eligible:i.probe_s.map(t=>t>=earliest),turn:i.saved_next_turn};
}
function outage(i) {
  assert.equal(i.default_s,900);
  return i.runs.map(({route,steps})=>{
    const accepted={TCP:'welcome_accepted',MQTT:'broker_accepted'}[route];
    assert(accepted);
    let loss=null, fixed=null, previous=-1;
    const trace=steps.map(([t,action])=>{
      assert(t>=previous);previous=t;
      if(loss!==null && t-loss>=i.default_s)fixed??=loss+i.default_s;
      if(action==='lost'){assert.equal(loss,null);loss=t;}
      else if(action===accepted){assert(loss!==null);loss=null;}
      else if(action==='operator_fix')fixed??=t;
      else assert.equal(action,'check');
      return fixed!==null;
    });
    return {fixed_at_s:fixed,fixed_after_step:trace,discard:false};
  });
}
function identityRecovery(i) {
  return i.runs.map(r=>{
    const local=r.planned?Math.max(...r.local_before_erase):null;
    const safe=[local,r.verified_fleet_limit].every(h=>Number.isSafeInteger(h) && h>=0 && h<r.proposed_boot)
      && Number.isSafeInteger(r.proposed_boot) && r.proposed_boot<=recovery.service.boot_max;
    const fresh=!safe && !!r.new_id && r.new_id!==i.old_id && (!i.production || r.new_certificate);
    return {saved_before_erase:local,state:safe?'verified_existing_id':fresh?'reprovisioned':'hold',
      active_id:safe?i.old_id:fresh?r.new_id:null,old_id_retired:fresh,old_history_id:i.old_id};
  });
}
function retirement(i) {
  const prior=continuity.scenarios.find(c=>c.name===i.service_case);
  assert.equal(service(prior.input).state,'replaced');
  const req=prior.expected.declaration;
  return i.runs.map(actions=>{
    let offered=false, verified=false, erased=false, sent=false, confirmed=false, durable=false;
    let saved=0, erases=0, decision=null;
    const trace=actions.map(action=>{
      switch(action) {
        case 'offer_usb':offered=true;break;
        case 'persist':
          assert(offered && !decision);
          saved++;
          decision={refusal:prior.input.negative,held:prior.input.held,declaration:req};
          break;
        case 'verification_failed':assert(decision);verified=false;break;
        case 'verify':assert(decision);verified=true;break;
        case 'try_erase':if(verified && !erased){erases++;erased=true;}break;
        case 'restart':
          assert(verified && erased);
          decision=structuredClone(decision);
          sent=false;confirmed=false;break;
        case 'resume':
          assert.equal(decision.declaration,req);
          assert.equal(decision.held,prior.input.held);
          assert.equal(saved,1);break;
        case 'send_declaration':assert(verified && erased);sent=true;break;
        case 'commit':assert(confirmed);durable=true;break;
        default:assert(sent);confirmed=ackStatus(decision.declaration,action)==='CONFIRMED';
      }
      return durable;
    });
    return {erase_count:erases,decisions_saved:saved,send_allowed_after_step:trace};
  });
}
function lookup(i) {
  return i.runs.map(r=>{
    let highest=null;
    for(const [route,queue,kind,boot] of r.verified){
      assert(['MQTT','TCP'].includes(route) && ['E','T'].includes(queue));
      assert(['record','reset'].includes(kind));
      assert(Number.isSafeInteger(boot) && boot>0 && boot<=recovery.service.boot_max);
      highest=Math.max(highest??0,boot);
    }
    return {highest_verified_boot:highest,incomplete:!r.history_complete};
  });
}

const rules={cutover,forced_gate:forcedGate,rotation,load:loadTest,backoff,upgrade,gaps,service,
  restart_proof:restartProof,outage,identity_recovery:identityRecovery,retirement,lookup};
const totals={};
unique(continuity.scenarios.map(s=>s.name),49);
for(const c of continuity.scenarios){
  assert(Object.hasOwn(rules,c.kind),c.kind);
  assert.deepEqual(rules[c.kind](c.input),c.expected,c.name);
  totals[c.kind]=(totals[c.kind]??0)+1;
}
assert.deepEqual(totals,{cutover:4,forced_gate:4,rotation:4,load:1,backoff:5,upgrade:7,gaps:6,service:13,
  restart_proof:1,outage:1,identity_recovery:1,retirement:1,lookup:1});
console.log('PASS  49 continuity scenarios, including all five rc.3 clarifications');

