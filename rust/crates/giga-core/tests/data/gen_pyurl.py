# Writes pyurl.json: urllib.parse.urlsplit/urljoin/quote/quote_plus/parse_qs on fixed and mutated
# inputs, with CPython's answers (pins giga_core::pyurl beyond the golden files).
# Run: python3 -I gen_pyurl.py pyurl.json
import json, random, sys
from urllib.parse import urlsplit, urljoin, quote, quote_plus, parse_qs
random.seed(11)
urls = ["https://Firm.Example:8443/a/b?q=1#frag", "//[::1]:8787", "//user:pw@Host.com", "mailto:x@y.z",
        "firm.example/jobs", "HTTP://X.COM/", "https://şirket.com.tr/", "//[fe80::1%25eTh0]:80/x",
        "http://[v1.fe]/", "http://[1.2.3.4]/", "http://[::1/", "http://::1]/", "https://a.b/c/d;p?q#f",
        " \t https://x.y/\n z", "javascript:alert(1)", "file:///etc/passwd", "http://℀.com/", "http://a℀b/",
        "https://www.kariyer.net/is-ilani/x-1234567", "../x", "?q", "#f", "", "//", "1http://x", "a+b.c-d:x",
        "https://x.test/a/../b/./c", "http://[::1]x/", "http://u@[::1]:9/", "HtTpS://User@Ex.COM:99/p"]
bases = ["https://firm.example/careers/", "https://firm.example/careers#/jobs", "https://www.kariyer.net",
         "https://a/b/c/d;p?q", "http://a/b/c/", "file:///tmp/x", "mailto:x@y", "", "https://a.b/x?y#z"]
rels = ["/jobs/1", "jobs/1", "../x", "../../../../g", "./", ".", "..", "g/..", "https://other.example/y", "",
        "#/jobs/2", "?page=2", "//cdn.example/z", "g;x?y#s", "//", "ftp://x/y", "mailto:z", "a//b/../c",
        "http:g", "https:g", "/./g", "g?y/./x", "http://[::1"]
alpha = "/:?#@[]%.+-_~ &=aZ9üİ\t"
def mutate(s):
    s = list(s)
    for _ in range(random.randint(1, 3)):
        i = random.randrange(len(s) + 1)
        r = random.random()
        if r < 0.4 and s: s[min(i, len(s) - 1)] = random.choice(alpha)
        elif r < 0.75: s.insert(i, random.choice(alpha))
        elif s: del s[min(i, len(s) - 1)]
    return "".join(s)
for _ in range(400):
    urls.append(mutate(random.choice(urls) or "x"))
def err(f):
    try:
        return {"ok": f()}
    except ValueError as e:
        return {"error": str(e)}
out = {"urlsplit": [], "urljoin": [], "quote": [], "parse_qs": []}
for u in dict.fromkeys(urls):
    def split(u=u):
        p = urlsplit(u)
        return [p.scheme, p.netloc, p.path, p.query, p.fragment, p.hostname, p.username]
    out["urlsplit"].append([u, err(split)])
for b in bases:
    for r in rels + random.sample(urls, 20):
        out["urljoin"].append([b, r, err(lambda: urljoin(b, r))])
texts = ["Siber Güvenlik", "a/b c&d=e", "C++ ~_.-", "İstanbul, Türkiye", "", " ", "%", "\x00\x7f", "😀/x"]
for t in texts + [mutate("ab cd/ef") for _ in range(30)]:
    out["quote"].append([t, quote(t), quote_plus(t)])
qs = ["status=new&limit=5", "status=&limit=", "a=1&a=2", "path=%2Ftmp%2Fx+y.pdf", "token=abc%ZZ", "x", "=1",
      "q=%C3%96zge%C3%A7mi%C5%9F", "a=%C3", "a=%C3ü%BC", "a=%e2%82%ac&b=%E2%82", "&&a=b&&", "a==b", "a=b=c",
      "a=%2", "a=%%41", "ü=ç+%20", ";a=b", "a=b;c=d"]
for q in qs + [mutate(random.choice(qs)) for _ in range(60)]:
    out["parse_qs"].append([q, parse_qs(q)])
json.dump(out, open(sys.argv[1], "w"), ensure_ascii=False, indent=0)
print({k: len(v) for k, v in out.items()})
