"""Offline, synthetic-only Mac trial. Does not load the installed brain or a real vault."""
import json,subprocess,os,tempfile,time,statistics,hashlib
from pathlib import Path
base=Path(__file__).resolve().parent
binary=base/'target/release/brain'
if not __debug__: raise RuntimeError('Run without -O')
assert binary.is_file() and not binary.is_symlink()
print('binary',hashlib.sha256(binary.read_bytes()).hexdigest())
root=Path(tempfile.mkdtemp(prefix='trial-',dir=base/'target'))
notes={'Writing':'校正例 日本語','Glossary':'国际化 示例','Menu':'café opening hours','Language':'naïve examples','Hiring':'résumé format','Pipelines':'ci cd stages','Ledger':'quartz record [[Guide]]','Guide':'amber review'}
for title,line in notes.items(): (root/(title+'.md')).write_text('# '+title+'\n'+line+'\n')
args=[str(binary),'--vault',str(root),'--json']
def cold(*cmd): return json.loads(subprocess.check_output(args+list(cmd),timeout=8))
assert {'source':'Ledger','target':'Guide'} in cold('graph')['edges']
with subprocess.Popen(args+['find-batch'],text=True,stdin=subprocess.PIPE,stdout=subprocess.PIPE) as proc:
 def warm(q):
  proc.stdin.write(q+'\n');proc.stdin.flush();return json.loads(proc.stdout.readline())
 queries=['日本語','国际化','café','naïve','résumé','ci cd','quartz','amber']
 assert len(queries)==len(notes)
 for q,title in zip(queries,notes):
  a=warm(q);assert a==cold('find',q);hit=a['results'][0];assert hit['path']==title+'.md' and hit['line']==2 and q in hit['snippet'],(q,hit)
 assert warm('xylophonematrix')['count']==0
 (root/'Ledger.md').write_text('# Ledger\nUpdated record [[Guide]]\n');assert warm('quartz')['count']==0
 assert warm('Updated')['results'][0]['path']=='Ledger.md'
 proc.stdin.close();assert proc.wait(timeout=8)==0
print('PASS 8 exact cold/warm citations, no answer, graph, stale eviction, refreshed hit')
