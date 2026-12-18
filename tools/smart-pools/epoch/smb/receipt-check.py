from pathlib import Path
import re,json,sys
m=Path(sys.argv[1])/'smart-pools/m0a/results'
for att in sys.argv[2:]:
 stats=[r for r in map(json.loads,(m/'attempts.jsonl').read_text().splitlines()) if r['attempt']==att]
 assert len(stats)==1 and stats[0]['final']==0 and (m/'guard'/(att+'.diff')).stat().st_size==0
 p=m/'attempts'/att/'data'
 s=(m/'attempts'/(att+'.console.log')).read_text()
 def hashes(event):
  rows=re.findall(r'^'+event+r' ([0-3]) ([a-f0-9]{64})$',s,re.M)
  assert len(rows)==len(dict(rows))==4
  return dict(rows)
 assert hashes('CONCURRENT ACK')==hashes('COLD HASH')
 assert len(set((p/('failed.'+suffix)).read_text().strip() for suffix in ['boot','restart','revboot']))==3
 assert 'PASS revoked after restart with positive control' in s
 assert 'PASS recovery blocked writes during verification' in s
 print('verified',att)
