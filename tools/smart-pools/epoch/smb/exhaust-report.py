"""Cross-check a guarded 3 GiB-per-member exhaustion run with the admission trace."""
import json
from pathlib import Path
import re
import sys

attempt=Path(sys.argv[1])
root=attempt.parent.parent
runs=[json.loads(line) for line in (root/'attempts.jsonl').read_text().splitlines()]
assert [r['final'] for r in runs if r['attempt']==attempt.name]==[0]
assert (root/'guard'/(attempt.name+'.diff')).stat().st_size==0
console=attempt.with_name(attempt.name+'.console.log').read_text()
assert 'PASS exhaustion after last paired quantum' in console
assert 'NT_STATUS_DISK_FULL' in console and 'NT_STATUS_DEVICE_BUSY' not in console
legs=re.findall(r'^LEGS (\[.*?\]) FREE EXTENTS (\[.*?\])$',console,re.M)
(start,available),(end,left)=[(json.loads(size),json.loads(count)) for size,count in legs]
assert len(start)==len(available)==len(end)==len(left)==2
quantum=512<<20
extent=4<<20
for i in range(2):
 assert end[i]-start[i]==(available[i]-left[i])*extent==quantum
 assert quantum<=left[i]*extent<2*quantum
log=(attempt/'data/queuedfailed/out/service.log').read_text()
log=re.sub(r'\x1b\[[0-9;]*m','',log)
assert 'Smart SMB turn failed' not in log
assert [int(n) for n in re.findall(r'Smart writer growth .*?delta=(\d+)',log)]==[quantum]
outcomes=[]
refused=[]
for line in log.splitlines():
 if 'Smart admission sample' not in line:continue
 outcome=line.split('result=')[1].split()[0]
 values={k:int(v) for k,v in re.findall(r'(\w+)=(\d+)\b',line)}
 if outcome=='Ready':
  assert values['available']>=values['data_charge']
  assert values['metadata']>=values['metadata_charge']
 if outcome=='Full':
  refused.append(values)
  assert values['data_charge']==(8<<20)+(256<<10)
  assert values['reserve']+values['data_slack']>values['tail']
  assert values['available']<values['data_charge'] or values['metadata']<values['metadata_charge']
 outcomes.append(outcome)
# One upload can pipeline multiple writes. They must all be denied at
# exactly the same exhausted state, with no intervening admission.
assert refused and all(v==refused[0] for v in refused)
start=outcomes.index('Full')
end=start+len(refused)
assert outcomes[start:end]==['Full']*len(refused)
assert outcomes[end:]==['Ready']*len(outcomes[end:]) and len(outcomes[end:])>=3
print(attempt.name, 'verified', outcomes.count('Ready'), 'ready,', len(refused),
      'refusals at one exhausted state, one paired extension')
if 'NT_STATUS_INVALID_NETWORK_RESPONSE' in console:
 print('Additional client close diagnostic. Clean close is unqualified.')
