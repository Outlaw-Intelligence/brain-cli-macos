"""Run an isolated offline learning trial; --prepare creates an unattempted task for a human/agent."""
import json
from pathlib import Path
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parent


def event(home, op, **fields):
    result = subprocess.check_output([sys.executable, '-IB', str(ROOT/'oi.py'),
        '--home', str(home), '--project', 'trial', op], input=json.dumps(fields), text=True, timeout=20)
    return json.loads(result)


def setup():
    home = Path(tempfile.mkdtemp(prefix='learning-',dir=ROOT/'target'))
    for name, term in [('first','-ledger'), ('second','-tundra'), ('third','-cobalt')]:
        folder = home/name
        folder.mkdir()
        (folder/'Manual.md').write_text(f'# Reference\nLookup {term} here.\n')
    return home


def check(home, task, term, separator):
    args = [str(ROOT/'target/release/brain'), '--vault', str(home/task),'--json','find']
    if separator:
        args.append('--')
    result = subprocess.run(args+[term],capture_output=True,text=True,timeout=10)
    if result.returncode:
        if result.returncode != 2 or not any(e in result.stderr for e in ('unexpected argument','invalid value')):
            raise RuntimeError('unexpected CLI failure')
        return False
    hit = json.loads(result.stdout)['results'][0]
    return hit['path']=='Manual.md' and hit['line']==2 and term in hit['snippet']


def trial(prepare=False):
    if not __debug__:
        raise RuntimeError('Do not use -O')
    home=setup()
    assert not check(home,'first','-ledger',False)
    assert check(home,'first','-ledger',True)
    record = event(home,'record',task='first',topic='arguments',problem='invalid value or unexpected argument for dash prefixed lookup',
        lesson='Separate options from a positional search term beginning with a dash using the standalone -- delimiter before the term.',
        outcome='fixed', evidence='first: exit 2 without delimiter; line 2 with delimiter')
    assert not event(home,'recall',task='second',query='unexpected argument')['matches']
    event(home,'approve',task='first',digest=record['digest'],review='synthetic trial only: both invocations checked')
    if prepare:
        print(home)
        return
    for name, term in [('second','-tundra'), ('third','-cobalt')]:
        assert not check(home,name,term,False)
        recalled=event(home,'diagnose',task=name,query='unexpected argument')['matches'][0]
        assert recalled['digest']==record['digest'] and recalled['task']=='first'
        # Fixed trial action only. Never evaluate text from the store.
        ok=check(home,name,term,'standalone -- delimiter' in recalled['lesson'])
        assert ok
        event(home,'feedback',task=name,source='first',helped=ok,evidence=name+': baseline exit 2 then Manual.md line 2')
    stats=event(home,'progress')
    assert stats['helped']==2 and len(event(home,'skills')['candidates'])==1
    event(home,'retire',task='first',reason='end of synthetic trial')
    assert not event(home,'recall',task='fourth',query='unexpected argument')['matches']
    print(json.dumps(dict(home=str(home),reports_before_retirement=stats,retired=True)))


if __name__=='__main__':
    trial(sys.argv[1:]==['--prepare'])
