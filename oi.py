"""Offline Brain companion. Trusted local operator, one private home per trust domain."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import sqlite3
import stat
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parent
FIELDS = dict(record='task topic problem lesson evidence outcome',
              approve='task digest review', retire='task reason',
              recall='task query', diagnose='task query',
              feedback='task source helped evidence', progress='', skills='', history='task')


def require(test, reason='invalid input'):
    if not test:
        raise ValueError(reason)


def pairs(items):
    result = dict(items)
    require(len(result) == len(items), 'duplicate field')
    return result


def identifier(value):
    require(isinstance(value, str) and re.fullmatch('[A-Za-z0-9][A-Za-z0-9_-]{0,63}', value), 'invalid id')


def validate(op, data):
    require(isinstance(data, dict) and set(data) == set(FIELDS[op].split()), 'wrong fields')
    for key, value in data.items():
        if key in ('task', 'source', 'topic'):
            identifier(value)
        elif key == 'helped':
            require(type(value) is bool)
        else:
            require(isinstance(value, str) and value.isprintable() and value.strip() and len(value) <= 512)
            require(not re.search(r'(?i)bearer +|-----begin |(?:password|api[_-]?key|token)\s*[:=]|sk-[a-z0-9_-]{14,}', value), 'sensitive input rejected')
    if op == 'record':
        require(data['outcome'] in ('fixed', 'failed', 'observed'))
    if op in ('recall', 'diagnose'):
        require('|' not in data['query'] and any(c.isalnum() for c in data['query']))


def store(home):
    # No shared directory, hostile local writer or network filesystem supported.
    require(home.is_absolute() and home.resolve(strict=True) == home, 'use absolute physical home')
    md = home.lstat()
    require(stat.S_ISDIR(md.st_mode) and md.st_uid == os.getuid() and not md.st_mode & 0o077, 'private home required')
    path = home / 'learning.sqlite'
    for suffix in ('', '-journal', '-wal', '-shm'):
        try:
            st = Path(str(path) + suffix).lstat()
        except FileNotFoundError:
            continue
        require(stat.S_ISREG(st.st_mode) and st.st_uid == os.getuid() and st.st_nlink == 1 and not st.st_mode & 0o077, 'unsafe store')
    db = sqlite3.connect(path, timeout=6)
    db.execute('PRAGMA trusted_schema=OFF')
    db.execute('PRAGMA synchronous=FULL')
    db.execute('CREATE TABLE IF NOT EXISTS events (project TEXT, task TEXT, kind TEXT, target TEXT, body TEXT, created TEXT DEFAULT CURRENT_TIMESTAMP, UNIQUE(project, task, kind, target))')
    return db


def retrieve(home, active, data, op):
    # Only operator-approved summaries enter a private, short-lived search corpus.
    results = []
    docs = {k:v for k,v in active.items() if k != data['task']}
    if docs:
        with tempfile.TemporaryDirectory(dir=home) as temp:
            index = {}
            for i, (task, record) in enumerate(sorted(docs.items())):
                name = 'e%08d.md' % i
                index[name] = task
                lines = [record['topic'], record['problem']]
                if op == 'recall':
                    lines.append(record['lesson'])
                (Path(temp)/name).write_text('\n'.join(lines)+'\n', encoding='utf8')
            argv = [str(ROOT/'target/release/brain'), '--vault', temp, '--json', 'find', '--limit', '5', '--', data['query']]
            reply = subprocess.check_output(argv, stdin=subprocess.DEVNULL, stderr=subprocess.PIPE, timeout=10)
            for hit in json.loads(reply)['results']:
                task = index[hit['path']]
                results.append(dict(docs[task], line=hit.get('line'), reason=hit['reason']))
    return dict(matches=results, advisory_only=True)


def apply(db, project, op, data, home):
    if op in ('record', 'approve', 'retire', 'feedback'):
        db.execute('BEGIN IMMEDIATE')
    rows = db.execute('SELECT kind,body,created FROM events WHERE project=? ORDER BY rowid', (project,))
    events = [(kind, json.loads(body), ts) for kind, body, ts in rows]
    records = {x['task']:x for k,x,_ in events if k == 'record'}
    approved = {x['task'] for k,x,_ in events if k == 'approve'}
    retired = {x['task'] for k,x,_ in events if k == 'retire'}
    active = {k:v for k,v in records.items() if k in approved - retired}
    votes = [x for k,x,_ in events if k == 'feedback']
    task = data.get('task')
    if op in ('recall','diagnose'):
        return retrieve(home, active, data, op)
    if op == 'history':
        return dict(events=[dict(kind=k, data=x, utc=t) for k,x,t in events if task in (x['task'],x.get('source'))])
    if op == 'progress':
        return dict(recorded=len(records), active=len(active), retired=len(retired),
                    reported_uses=len(votes), helped=sum(v['helped'] for v in votes))
    if op == 'skills':
        candidates = []
        for key, rec in active.items():
            uses = [v for v in votes if v['source'] == key]
            if len({v['evidence'] for v in uses}) >= 2 and all(v['helped'] for v in uses):
                candidates.append(dict(rec, reports=len(uses)))
        return dict(candidates=candidates, installed=False)
    if op == 'record':
        digest = hashlib.sha256(json.dumps([project,data],sort_keys=True).encode()).hexdigest()
        data = dict(data, digest=digest)
    if op == 'approve':
        rec = records.get(task)
        require(rec and rec['outcome']=='fixed' and rec['digest']==data['digest'] and task not in retired,'not eligible')
    if op == 'retire':
        require(task in records, 'unknown record')
    if op == 'feedback':
        require(data['source'] in active and task != data['source'], 'invalid source')
    db.execute('INSERT INTO events(project,task,kind,target,body) VALUES (?,?,?,?,?)',
               (project, task, op, data.get('source',''),json.dumps(data)))
    db.commit()
    return dict(event=op, task=task, digest=data.get('digest'))


def main():
    os.umask(0o077)
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('--home', type=Path, required=True)
    p.add_argument('--project', required=True)
    p.add_argument('op', choices=FIELDS)
    args = p.parse_args()
    identifier(args.project)
    raw = sys.stdin.buffer.read(16385)
    require(len(raw) <= 16384)
    data = json.loads(raw.decode('utf8'), object_pairs_hook=pairs)
    validate(args.op, data)
    db = store(args.home)
    try:
        return apply(db,args.project,args.op,data,args.home)
    finally:
        db.close()


if __name__ == '__main__':
    try:
        print(json.dumps(main(), sort_keys=True))
    except (ValueError, KeyError, TypeError, RecursionError, RuntimeError, OSError, sqlite3.Error, subprocess.SubprocessError) as exc:
        print(json.dumps({'error':type(exc).__name__, 'accepted':False}))
        sys.exit(1)
