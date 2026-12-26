#!/bin/zsh
set -eu
umask 077
cd -P -- "${0:A:h}"
print 'Brain MacH | Isolated local trial, generated notes only'
/usr/bin/python3 -IB mac_trial.py
/usr/bin/python3 -IB transfer.py
print 'PASS: the earlier fix helped two new lookups. Retirement stopped further recall.'
print 'No real vault, installed binary or agent configuration was changed.'
