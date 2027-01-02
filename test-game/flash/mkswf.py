#!/usr/bin/env python3
"""Writes as2.swf: a small ActionScript 2 program with known values, for testing Ferret's Flash
reader (helper/src/flash.rs). Every frame `ticks` goes up by one, `frames` by 0.25 and `money2`
becomes money * 2, so a write to `money` that the program sees shows in `money2`.
Usage: mkswf.py <out.swf> [<n>: n more variables in front | small: only a few]"""
import struct, sys

def act(code, body=b''): return bytes([code]) + (struct.pack('<H', len(body)) + body if code >= 0x80 else b'')
def push(*vals):
    b = b''
    for v in vals:
        if v is None: b += b'\x02'
        elif isinstance(v, bool): b += b'\x05' + bytes([v])
        elif isinstance(v, str): b += b'\0' + v.encode() + b'\0'
        elif isinstance(v, int) and abs(v) < 1 << 31: b += b'\x07' + struct.pack('<i', v)
        # (A double's two halves are swapped in the file.)
        else: d = struct.pack('<d', v); b += b'\x06' + d[4:] + d[:4]
    return act(0x96, b)
GET, SET, MEMBER, SETMEMBER, ADD, MUL, NEWOBJ, INITARR, INITOBJ = (act(c) for c in (0x1c, 0x1d, 0x4e, 0x4f, 0x47, 0x0c, 0x40, 0x42, 0x43))
def var(name, v): return push(name) + value(v) + SET
def value(v):
    if isinstance(v, dict): return b''.join(push(k) + value(x) for k, x in v.items()) + push(len(v)) + INITOBJ
    if isinstance(v, list): return b''.join(value(x) for x in reversed(v)) + push(len(v)) + INITARR
    return push(v)
def get(path):
    a, *rest = path.split('.')
    return push(a) + GET + b''.join(push(r) + MEMBER for r in rest)

VALUES = {
    **{f'extra{i}': i for i in range(int(next((a for a in sys.argv[2:] if a.isdigit()), 0)))},
    'money': 41, 'neg': -7, 'big': 123456789, 'top': 268435455, 'over': 268435456, 'most': 2000000000, 'huge': 5e12,
    'frac': 1.5, 'tenth': 0.1, 'zero': 0, 'alive': True, 'dead': False, 'who': 'bob', 'nothing': None,
    'hero': {'hp': 77, 'mana': 2.25, 'bag': {'gold': 88, 'keys': 3}, 'flying': True},
    'list': [11, 22, 33.5, {'ammo': 44}], 'ticks': 0, 'frames': 0.5, 'money2': 0,
}
if 'small' in sys.argv:  # fewer variables than the player's own settings movie has
    VALUES = {k: VALUES[k] for k in ('money', 'ticks', 'frames', 'money2')}
init = b''.join(var(k, v) for k, v in VALUES.items())
# A global, and a movie clip with numbers of its own.
init += push('_global') + GET + push('gscore', 66) + SETMEMBER
def clip(name, parent):
    return push({'outer': 1, 'inner': 1, 'foe': 2}[name], name, 2) + get(parent) + push('createEmptyMovieClip') + act(0x52) + act(0x17)
init += clip('outer', '_root') + clip('inner', '_root.outer') + clip('foe', '_root.outer')
init += get('_root.outer') + push('lives', 9) + SETMEMBER
init += get('_root.outer.inner') + push('ammo', 31) + SETMEMBER
init += get('_root.outer.inner') + push('load', 12.5) + SETMEMBER
init += get('_root.outer.foe') + push('hp', 500) + SETMEMBER
# A text field showing `shown`: the player keeps such a variable in a box of its own.
init += push('shown', 300) + SET
init += push(20, 200, 10, 10, 5, 'label', 6) + get('_root') + push('createTextField') + act(0x52) + act(0x17)
init += get('_root.label') + push('variable', 'shown') + SETMEMBER
# Two names of one fraction, and a local of a function.
init += push('first', 7.25) + SET + push('second') + get('first') + SET
step = push('ticks') + get('ticks') + push(1) + ADD + SET
step += push('frames') + get('frames') + push(0.25) + ADD + SET
step += push('money2') + get('money') + push(2) + MUL + SET
step += get('hero') + push('seen') + get('hero.hp') + push(1) + ADD + SETMEMBER
step += get('_root.outer') + push('steps') + get('ticks') + SETMEMBER
step += push('shown2') + get('shown') + push(1) + ADD + SET

def tag(t, b=b''): return struct.pack('<HI', t << 6 | 63, len(b)) + b
body = tag(69, struct.pack('<I', 0)) + tag(9, b'\x20\x40\x60')
body += tag(12, init + b'\0') + tag(1)
body += tag(12, step + b'\0') + tag(1)
body += tag(12, step + act(0x81, struct.pack('<H', 1)) + act(0x06) + b'\0') + tag(1) + tag(0)
rect = int('01111' + ''.join(format(x, '015b') for x in (0, 6400, 0, 4800)) + '0' * 7, 2).to_bytes(9, 'big')
head = rect + struct.pack('<HH', 12 << 8, 3)
open(sys.argv[1], 'wb').write(b'FWS\x08' + struct.pack('<I', 8 + len(head) + len(body)) + head + body)
