"""Install a trusted release build into an explicit, operator-owned local prefix."""
import argparse
import os
from pathlib import Path
import shlex
import stat
import subprocess

ROOT = Path(__file__).resolve().parent


def check(condition, message):
    if not condition:
        raise SystemExit(message)


def create(path, data, mode):
    with path.open('xb') as out:
        out.write(data)
        out.flush()
        os.fchmod(out.fileno(), mode)
        os.fsync(out.fileno())
    check(path.read_bytes() == data, 'copy verification failed')


def install(prefix):
    os.umask(0o077)
    check(os.getuid() != 0, 'do not use sudo')
    for path in (prefix, prefix/'bin', prefix/'share'):
        md = path.lstat()
        check(path.is_absolute() and path.resolve(strict=True) == path and
              stat.S_ISDIR(md.st_mode) and md.st_uid == os.getuid() and
              not md.st_mode & 0o022, 'use physical, owned, non-shared directories')
    dest = prefix/'share/brain-maci'
    binary = dest/'target/release/brain'
    links = [(prefix/'bin/brain', binary), (prefix/'bin/brain-oi', dest/'brain-oi')]
    for link, _ in links:
        check(not os.path.lexists(link), f'occupied: {link}')
    for src in (ROOT/'target/release/brain', ROOT/'oi.py'):
        check(src.resolve(strict=True) == src and src.is_file(), 'expected regular build files')
    dest.mkdir(mode=0o700)
    binary.parent.mkdir(parents=True)
    create(binary, (ROOT/'target/release/brain').read_bytes(), 0o700)
    create(dest/'oi.py', (ROOT/'oi.py').read_bytes(), 0o600)
    wrapper = '#!/bin/sh\nexec /usr/bin/python3 -IB ' + shlex.quote(str(dest/'oi.py')) + ' "$@"\n'
    create(dest/'brain-oi', wrapper.encode(), 0o700)
    subprocess.run(['/usr/bin/codesign', '--verify', binary], check=True)
    for exe in (binary, dest/'brain-oi'):
        subprocess.run([exe, '--help'], check=True, stdout=subprocess.DEVNULL)
    for link, target in links:
        link.symlink_to(target)
        check(link.resolve(strict=True) == target, 'unexpected link target')
        print(link, '->', target, flush=True)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('prefix', type=Path)
    install(parser.parse_args().prefix)
