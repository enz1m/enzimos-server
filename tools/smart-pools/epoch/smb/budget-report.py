from pathlib import Path
import math,re,sys,json,datetime
p=Path(sys.argv[1])
raw=re.sub(r'\x1b\[[0-9;]*m','',(p/'data/queuedfailed/out/service.log').read_text())
s=(p.parent/(p.name+'.console.log')).read_text()
def field(x,k):
 return int(re.search(r'\b'+k+r'=(\d+)',x)[1])
d=[];m=[];times=[];g=[];counts={};steps=[]; slack=[]; payloads=0; group_slack=[]
for line in raw.splitlines():
 if "Smart writer growth" in line:
  g.append(field(line,'millis'))
  steps.append(field(line,'delta'))
 if "Smart admission sample" not in line:continue
 status=re.search(r'result=([A-Za-z]+)',line)[1]
 counts[status]=counts.get(status,0)+1
 if status!='Ready':continue
 if field(line,'data_charge')==(8<<20)+(256<<10):payloads+=1
 required=field(line,'metadata_charge')
 allocated=field(line,'allocated_metadata')
 reserve=field(line,'reserve')
 extra=field(line,'data_slack') if 'data_slack=' in line else 0
 if extra:
  group_slack.append(extra)
  assert field(line,'tail')>=reserve+extra+field(line,'data_charge')
 deficit=field(line,'deficit') if 'deficit=' in line else max(0,required-allocated)
 assert deficit>=max(0,required-allocated)
 if deficit:
  chunk=reserve-deficit
  assert (1<<20)<=chunk<=(1<<30) and chunk%65536==0
  assert field(line,'tail')>=reserve+field(line,'data_charge')
  slack.append(chunk)
 else:
  assert reserve==0
 times.append(datetime.datetime.fromisoformat(line.split()[0].replace('Z','+00:00')))
 d.append(field(line,'available')-field(line,'data_charge'))
 m.append(field(line,'metadata')-field(line,'metadata_charge'))
sizes=list(map(int,re.findall(r'^\s*devid +[12] size (\d+) used',s,re.M)))
assert len(sizes)==4 and sizes[0]==sizes[1] and sizes[2]==sizes[3]
assert all(x>0 and x%(512<<20)==0 for x in steps)
assert sizes[2]-sizes[0]==sum(steps)
assert counts.get('Grow',0)==len(steps)+1
if p.name.startswith(('M1-M3FullLoad-', 'M1-M3Load-')):
 expected=300 if p.name.startswith('M1-M3FullLoad-') else 16
 assert payloads==expected and len(re.findall(r'^LOAD [0-3] 0 ',s,re.M))==4
assert d and min(d)>=0 and min(m)>=0 and not counts.get('Full')
assert s.count('CONCURRENT ACK')==4 and 'PASS revoked after restart' in s
print(json.dumps(dict(samples=counts,leg_bytes=sizes,step_bytes=steps,min_chunk_slack=min(slack,default=None),max_data_slack=max(group_slack,default=None),min_data=min(d),min_metadata=min(m),max_gap=max((b-a).total_seconds() for a,b in zip(times,times[1:])),growth_ms=g,observed_p99_ms=(sorted(g)[math.ceil(.99*len(g))-1] if g else None),load=re.findall(r'^LOAD .+$',s,re.M)),indent=2))
