# Writes fromisoformat.json: datetime.fromisoformat on fixed and mutated strings (CPython 3.14).
# Run: python3 -I gen_fromisoformat.py fromisoformat.json
import json, random, sys
from datetime import datetime
random.seed(7)
base = ["2026-12-30","20261230","2026-W52-3","2026W523","2026-W53","2020-W53-7","2026W52","2026-02-29","2024-02-29","9999-12-31","0001-01-01"]
times = ["T10","T10:00","T1000","T10:00:00","T100000","T10:00:00.5","T10:00:00,123456789","T24:00","T24:01","T23:59:59.999999"," 10:00","Ş10:00","x10:00"]
tzs = ["","Z","+03:00","-0300","+03","+25:00","-24:00","+00:00:00.000001","+03:00:00,5","+03:99","Z+","+","-0"," Z"]
cases = set()
for b in base:
    cases.add(b)
    for t in times:
        for z in tzs:
            cases.add(b+t+z)
alpha = "0123456789-:TW.,Z+ x"
for _ in range(3000):
    s = random.choice(list(cases)) if random.random()<0.6 else "".join(random.choice(alpha) for _ in range(random.randint(5,22)))
    s = list(s)
    for _ in range(random.randint(0,3)):
        op = random.random()
        i = random.randrange(len(s)+1)
        if op < 0.4 and s: s[min(i,len(s)-1)] = random.choice(alpha)
        elif op < 0.7: s.insert(i, random.choice(alpha))
        elif s: del s[min(i,len(s)-1)]
    cases.add("".join(s))
out = []
for s in sorted(cases):
    try:
        datetime.fromisoformat(s); r = None
    except ValueError as e:
        r = str(e)
    out.append([s, r])
json.dump(out, open(sys.argv[1], "w"), ensure_ascii=False, indent=0)
print(len(out), sum(1 for c in out if c[1] is None))
