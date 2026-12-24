"""Resolve the usual conflicts after `git merge --no-commit` of a branch with a new program.

usage: merge_program.py PROGRAM [ours FILE ...]

Both sides stay, except in the files after `ours`. The program is added to the lists
of the Makefile, the Pi image and the tests. Look at `git diff HEAD` afterwards."""
import pathlib, re, subprocess, sys
name = sys.argv[1]; ours = set(sys.argv[3:])
def read(p): return pathlib.Path(p).read_bytes().decode("utf-8").replace("\r\n", "\n")
def write(p, t):
    p = pathlib.Path(p); crlf = b"\r\n" in p.read_bytes()
    p.write_bytes((t.replace("\n", "\r\n") if crlf else t).encode("utf-8"))
def merge(path):
    def one(m):
        a, b = m.group(1), m.group(2)
        if path in ours: return a
        if a.startswith("copystuff:"):
            extra = [w for w in b.split() if w not in a.split()]
            return a.replace(" load_image", " " + " ".join(extra) + " load_image", 1)
        if a.strip().startswith("for name in") or "mrustc; do" in a: return a  # the program is added below
        return a + b
    write(path, re.sub(r"<<<<<<< [^\n]*\n(.*?)=======\n(.*?)>>>>>>> [^\n]*\n", one, read(path), flags=re.S))
out = subprocess.run(["git", "diff", "--name-only", "-z", "--diff-filter=U"], capture_output=True, check=True).stdout.decode()
for f in filter(None, out.split("\0")): merge(f); print("resolved", f)
up = name.upper()
def sub(p, a, b):
    t = read(p)
    if b in t: return
    assert t.count(a) == 1, (p, a, t.count(a)); write(p, t.replace(a, b))
sub("Makefile", f"cd $({up}_DIR) && cargo build --release\n", f"cd $({up}_DIR) && cargo build --release --locked\n")
t = read("kernel/arm/rust/build.py"); m = re.search(r'for name in \((".*?")\):', t); names = sorted(set(re.findall(r'"(\w+)"', m.group(1))) | {name})
write("kernel/arm/rust/build.py", t.replace(m.group(1), ", ".join(f'"{n}"' for n in names)))
t = read("kernel/arm/rust/src/system.rs"); lines = re.findall(r'            program!\("(\w+)"\),\n', t); allnames = sorted(set(lines) | {name})
block = re.search(r'(?:            program!\("\w+"\),\n)+', t); assert block.group(0).count("\n") == len(lines)
write("kernel/arm/rust/src/system.rs", t.replace(block.group(0), "".join(f'            program!("{n}"),\n' for n in allnames)))
t = read("tools/run_tests.sh")
if not re.search(rf"demo [^\n]*\b{name}\b[^\n]*mrustc; do", t):
    assert t.count(" mrustc; do") == 1; write("tools/run_tests.sh", t.replace(" mrustc; do", f" {name} mrustc; do"))